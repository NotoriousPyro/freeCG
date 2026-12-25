// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! The edges of files from one edit to the next. Those of a file stay if its content,
//! its own links and the edges that other files give it are the same. An edit that does
//! not change how many nodes a file has leaves the numbers of all nodes.
use super::{file_of, merge, Label, Number, Numbering, Routed, Row, Rows, Sealed};
use freecg_contracts::Result;
use freecg_extraction::{
    files::{Doc, FastMap, FastSet},
    parallel,
    resolve::Part,
};
use std::sync::Arc;

/// An edge from another file, with the place of the part that has it.
#[derive(Clone, PartialEq)]
struct Given {
    from: usize,
    row: Row,
    label: Label,
}

/// The edges that a file gives to others, each with their file.
type Gives = Vec<(usize, Given)>;

/// Extracted edges come before resolved ones.
type Both<T> = [T; 2];

struct Known {
    doc: Arc<Doc>,
    part: Part,
    gives: Arc<Both<Gives>>,
    given: Both<Vec<Given>>,
    edges: Arc<Sealed>,
    /// Whether all its links have both ends. Another edit can add an end.
    whole: bool,
}

/// What is known of the last view.
pub(crate) struct Before {
    starts: Vec<Number>,
    repeated: Vec<(usize, usize)>,
    files: Vec<Known>,
}

fn gives(from: usize, rest: Vec<(usize, Row, Label)>) -> Gives {
    let given = |(file, row, label)| (file, Given { from, row, label });
    rest.into_iter().map(given).collect()
}

/// The edges by file. `parts` starts with one part for each file, and `routed` has the
/// edges of those that are empty because their links are gone.
pub(super) fn edges(
    own: &Numbering<'_>,
    mut parts: Vec<Part>,
    mut routed: FastMap<usize, Result<Routed>>,
    before: Option<Before>,
) -> Result<(Vec<Arc<Sealed>>, Before)> {
    let count = own.files.len();
    let more = parts.split_off(count.min(parts.len()));
    let before = before.filter(|b| b.starts == own.starts && b.repeated == own.repeated);
    // A node with a repeated id has its content from another file.
    let repeated = own.repeated.iter().flat_map(|(a, b)| [*a, *b]);
    let odd: FastSet<usize> = repeated
        .map(|number| file_of(&own.starts, number as Number))
        .chain(routed.keys().copied())
        .collect();
    let doc = |file: usize| own.files.shared(own.files.at(file).0).expect("a file");
    let files: Vec<usize> = (0..count).collect();
    let edited = parallel::map(&files, |file| {
        let known = before.as_ref().map(|before| &before.files[*file]);
        known.is_none_or(|known| !Arc::ptr_eq(&known.doc, doc(*file)))
    });

    let spans: Vec<_> = (files.iter().filter(|file| edited[**file]))
        .map(|file| own.range(*file))
        .collect();
    // Nodes of an edited file can have other numbers than before.
    let moved = |number: Number| {
        let next = spans.partition_point(|span| span.end <= number);
        spans.get(next).is_some_and(|span| span.contains(&number))
    };

    let work = parts.iter().enumerate();
    let work: Vec<_> = work.map(|(i, part)| (part, routed.remove(&i))).collect();
    let read = |file: usize, part: &Part, known: Option<Result<Routed>>| -> Result<_> {
        let (extracted, one) = own.extracted(file)?;
        let (resolved, two) = known.unwrap_or_else(|| own.route(file, part))?;
        let whole = resolved.rows.len() + two.len() == part.len();
        let gives = [gives(file, one), gives(file, two)];
        Ok(([extracted, resolved], Arc::new(gives), whole))
    };
    let found = parallel::map_owned(work, |file, (part, routed)| -> Result<_> {
        let same = |known: &&Known| {
            let mut given = known.gives.iter().flatten().map(|(_, edge)| &edge.row);
            !edited[file]
                && !odd.contains(&file)
                && known.whole
                && Arc::ptr_eq(&known.part, part)
                && !known.edges.rows.iter().any(|row| moved(row.target))
                && !given.any(|row| moved(row.source) || moved(row.target))
        };
        let known = before.as_ref().map(|before| &before.files[file]);
        if let Some(known) = known.filter(same) {
            return Ok((None, known.gives.clone(), true));
        }
        let (rows, gives, whole) = read(file, part, routed)?;
        Ok((Some(rows), gives, whole))
    });
    let found = found.into_iter().collect::<Result<Vec<_>>>()?;
    let more: Vec<_> = more.iter().zip(count..).collect();
    let more = parallel::map(&more, |(part, i)| Ok(gives(*i, own.route(*i, part)?.1)));
    let more = more.into_iter().collect::<Result<Vec<_>>>()?;

    let mut given: Vec<Both<Vec<Given>>> = Vec::new();
    given.resize_with(count, Default::default);
    for turn in [0, 1] {
        let all = found.iter().flat_map(|(_, gives, _)| &gives[turn]);
        for (file, edge) in all {
            given[*file][turn].push(edge.clone());
        }
    }
    for (file, edge) in more.into_iter().flatten() {
        given[file][1].push(edge);
    }

    let work: Vec<_> = (found.into_iter().zip(given)).zip(parts).collect();
    let files = parallel::map_owned(work, |file, (((rows, gives, whole), given), part)| {
        let changed = |edge: &Given| moved(edge.row.target);
        let same = |known: &&Known| known.given == given && !given.iter().flatten().any(changed);
        let known = before.as_ref().map(|before| &before.files[file]);
        let known = known.filter(|_| rows.is_none()).filter(same);
        let edges = match (known, rows) {
            (Some(known), _) => known.edges.clone(),
            (None, rows) => {
                let rows = rows.map_or_else(|| Ok(read(file, &part, None)?.0), Ok)?;
                let mut all = Vec::new();
                for (rows, given) in rows.into_iter().zip(&given) {
                    let one = |edge: &Given| Rows::from((edge.row, edge.label.clone()));
                    let first = given.partition_point(|edge| edge.from < file);
                    all.extend(given[..first].iter().map(one));
                    all.push(rows);
                    all.extend(given[first..].iter().map(one));
                }
                Arc::new(Sealed::from(merge(all)))
            }
        };
        Ok(Known {
            doc: doc(file).clone(),
            part,
            gives,
            given,
            edges,
            whole,
        })
    });
    let files = files.into_iter().collect::<Result<Vec<_>>>()?;
    let edges = files.iter().map(|known| known.edges.clone()).collect();
    let next = Before {
        starts: own.starts.clone(),
        repeated: own.repeated.clone(),
        files,
    };
    Ok((edges, next))
}
