// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! The changes of an edit in a large project, without reading all of it. The rows are
//! those of the full way in `changes`, or there are none. This knows Lean, where imports
//! tell which files an edit can reach. The links of all others come from the baseline.
//! Edits of files in other languages are left to `others`.
use super::{
    decode::{Batch, Job},
    *,
};
use crate::{edge_text, node_text};
use freecg_contracts::{log, Edge};
use freecg_extraction::{
    parallel,
    resolve::lean::part::{face, marks, words, Brief, Changed, Project as Lean, Reach, Seen},
};
use std::collections::HashMap;

/// A project of fewer files keeps them all in memory, which makes an edit as fast.
pub(super) const LARGE: usize = 4096;
/// A larger one that is mostly Lean gives them back after an edit that needed them all.
pub(super) const HUGE: usize = 32768;
/// Files to parse at once for their briefs alone.
const BATCH: usize = 4096;

/// What stays in memory of a large project.
pub(super) struct Known {
    lean: Lean,
    /// Lean files that could not be read. Nothing finds them by an import.
    lost: BTreeSet<String>,
    /// Unresolved references of the baseline by file, and all of them.
    open: HashMap<String, usize>,
    pub unlinked: usize,
}

pub(super) type Rows = (Vec<Change>, usize, usize);

/// Why an edit needs all files.
pub(super) fn needs_all<T>(why: &'static str) -> Result<Option<T>> {
    log::note("all files are needed", &[]);
    log::note(why, &[]);
    Ok(None)
}

pub(super) fn is_lean(project: &Project, path: &str) -> bool {
    project.language(path) == Some("lean")
}

type Briefs = Vec<(Arc<str>, Arc<Brief>)>;

impl Checkout {
    /// Take the short way in projects of at least so many files, for tests.
    #[doc(hidden)]
    pub fn with_large(mut self, files: usize) -> Self {
        self.large = files;
        self
    }

    /// Whether edits of this project seldom need all files.
    pub(super) fn briefly(&self) -> Result<bool> {
        let known = self.briefed.lock().map_err(storage)?;
        Ok(matches!(*known, Some(Some(_))))
    }

    /// Briefs of Lean files, and the files that have none. Those that the cache lacks come
    /// from the parsed files.
    fn briefs(
        &self,
        files: &[(String, String)],
        cancel: &AtomicBool,
    ) -> Result<(Briefs, BTreeSet<String>)> {
        let mut db = cache_db(&self.root, &self.git)?;
        let key = &self.git.key.extraction;
        let keys = parallel::map(files, |(path, digest)| extract_key(key, path, digest));
        let mut out: Briefs = Vec::with_capacity(files.len());
        let mut missing = Vec::new();
        let mut lost = BTreeSet::new();
        {
            let mut stmt = db
                .prepare("SELECT data FROM briefs WHERE k=?")
                .map_err(storage)?;
            for (file, key) in files.iter().zip(keys) {
                let data: Option<Vec<u8>> = stmt
                    .query_row([&key], |r| r.get(0))
                    .optional()
                    .map_err(storage)?;
                match data.and_then(|data| Brief::decode(&data)) {
                    Some(brief) => out.push((Arc::from(file.0.as_str()), Arc::new(brief))),
                    None => missing.push((file.clone(), key)),
                }
            }
        }
        for batch in missing.chunks(BATCH) {
            check(cancel)?;
            let list: Vec<_> = batch.iter().map(|(file, _)| file.clone()).collect();
            let docs = self.decoded(&list, cancel)?.0;
            let tx = db.transaction().map_err(storage)?;
            for ((path, doc), (_, key)) in docs.iter().zip(batch) {
                let Some(brief) = Brief::of(doc.value()) else {
                    lost.insert(path.clone());
                    continue;
                };
                store_brief(&tx, key, &brief, &words(doc))?;
                out.push((Arc::from(path.as_str()), Arc::new(brief)));
            }
            tx.commit().map_err(storage)?;
        }
        if !missing.is_empty() {
            out.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        }
        Ok((out, lost))
    }

    fn known(&self, cancel: &AtomicBool) -> Result<Option<Known>> {
        let files: Vec<_> = (self.inventory.iter())
            .filter(|(path, _)| is_lean(&self.project, path))
            .map(|(path, digest)| (path.clone(), digest.clone()))
            .collect();
        // The others are linked in the full way.
        if files.len() * 2 < self.inventory.len() {
            return Ok(None);
        }
        let (briefs, lost) = self.briefs(&files, cancel)?;
        let open = open_sites(&self.base)?;
        Ok(Some(Known {
            lean: Lean::new(briefs),
            lost,
            unlinked: open.values().sum(),
            open,
        }))
    }

    /// The parsed files of the baseline at these paths. `None` if one is lost.
    pub(super) fn before(&self, paths: &[String], cancel: &AtomicBool) -> Result<Option<Batch>> {
        let db = cache_db(&self.root, &self.git)?;
        let mut jobs = Vec::new();
        for path in paths {
            let mut job = Job::known(&self.git.key.extraction, path, &self.inventory[path]);
            job.find(&db)?;
            if !job.is_stored() {
                return Ok(None);
            }
            jobs.push(job);
        }
        let read = |_: &str| Err(Error::Corrupt);
        match self.run(jobs, &read, cancel) {
            Ok((docs, _)) => Ok(Some(docs)),
            Err(Error::Cancelled) => Err(Error::Cancelled),
            Err(_) => Ok(None),
        }
    }

    /// As `changes`, or `None` if only that can tell.
    pub(super) fn part(
        &self,
        view: &View,
        files: &Inventory,
        changed: &BTreeSet<String>,
        cancel: &AtomicBool,
    ) -> Result<Option<Rows>> {
        if files.len() < self.large
            || self.pin.is_none()
            || !matches!(self.extractor, Extractor::Recovering)
        {
            return Ok(None);
        }
        let mut known = self.briefed.lock().map_err(storage)?;
        if known.is_none() {
            phase("view: read briefs");
            *known = Some(self.known(cancel)?);
        }
        let Some(Some(known)) = known.as_ref() else {
            return needs_all("the project is not mostly Lean");
        };
        phase("view: plan");
        let (covered, links) = self.base.compiler_partition(changed, cancel)?;
        if !covered.is_empty() || !links.is_empty() {
            return needs_all("compiler links are involved");
        }
        let (lean, others): (BTreeSet<_>, BTreeSet<_>) =
            (changed.iter().cloned()).partition(|path| is_lean(&self.project, path));
        let came = |path: &&String| files.contains_key(*path) != self.inventory.contains_key(*path);
        let came: BTreeSet<String> = lean.iter().filter(came).cloned().collect();
        if others.is_empty() && came.is_empty() {
            return self.lean_part(view, files, &lean, known, cancel);
        }
        let Some(others) = self.others(view, files, &others, &came, known, cancel)? else {
            return Ok(None);
        };
        if lean.is_empty() {
            return Ok(Some(others));
        }
        let Some(lean) = self.lean_part(view, files, &lean, known, cancel)? else {
            return Ok(None);
        };
        let unlinked = (others.1 + lean.1).checked_sub(known.unlinked);
        // Each has the links of a node as if there was no other edit.
        let Some(rows) = self.both(lean.0, others.0, cancel)? else {
            return needs_all("two edits change the links of one node");
        };
        let unlinked = unlinked.ok_or(Error::Corrupt)?;
        Ok(Some((rows, unlinked, others.2 + lean.2)))
    }

    /// As `part` for changed files of Lean alone.
    fn lean_part(
        &self,
        view: &View,
        files: &Inventory,
        changed: &BTreeSet<String>,
        known: &Known,
        cancel: &AtomicBool,
    ) -> Result<Option<Rows>> {
        if changed.iter().any(|path| known.lost.contains(path)) {
            return needs_all("a changed file could not be read");
        }
        let split = |side: &Inventory| -> Vec<(String, String)> {
            let own = changed.iter().filter_map(|path| side.get_key_value(path));
            own.map(|(path, digest)| (path.clone(), digest.clone()))
                .collect()
        };
        let fresh = split(files);
        let gone: Vec<_> = split(&self.inventory).into_iter().map(|f| f.0).collect();
        let Some(before) = self.before(&gone, cancel)? else {
            return needs_all("the old version of a file is not stored");
        };
        let (after, parsed) = self.decoded(&fresh, cancel)?;
        let before: BTreeMap<_, _> = before.into_iter().collect();
        let after: BTreeMap<_, _> = after.into_iter().collect();

        // Edited files that look the same from outside only gave their nodes other IDs.
        let mut renamed: HashMap<&str, &str> = HashMap::new();
        let mut seen: BTreeMap<Arc<str>, Seen> = BTreeMap::new();
        let mut words = Some(Changed::default());
        let mut names: BTreeSet<&str> = BTreeSet::new();
        for path in changed {
            let sides = (before.get(path), after.get(path));
            if let (Some(old), Some(new)) = sides {
                let (old, new) = (old.value(), new.value());
                let hidden = face(old) == face(new);
                let same = if hidden {
                    Some((0..nodes(old).count()).map(|at| (at, at)).collect())
                } else {
                    let mut more = Changed::default();
                    let same = more.compare(old, new);
                    words = words.filter(|_| same.is_some());
                    if let Some(words) = &mut words {
                        words.join(more);
                    }
                    let edit = Seen {
                        whole: same.is_none(),
                        marks: marks(old) != marks(new),
                    };
                    seen.insert(path.as_str().into(), edit);
                    same
                };
                let mut back = HashMap::new();
                for (a, b) in same.into_iter().flatten() {
                    let ids = node_id(old, a).zip(node_id(new, b));
                    let (old, new) = ids.ok_or(Error::Corrupt)?;
                    let known = *renamed.entry(old).or_insert(new);
                    if known != new || *back.entry(new).or_insert(old) != old {
                        return needs_all("an edit repeats an ID");
                    }
                }
                if hidden {
                    continue;
                }
            } else {
                // Its importers find another file than before.
                words = None;
                let edit = Seen {
                    whole: true,
                    marks: true,
                };
                seen.insert(path.as_str().into(), edit);
            }
            let own = |file: Option<&'_ Arc<Doc>>| -> BTreeMap<String, usize> {
                let mut count = BTreeMap::new();
                for node in file.into_iter().flat_map(|file| nodes(file.value())) {
                    let name = node["name"].as_str().unwrap_or_default();
                    *count.entry(name.to_owned()).or_default() += 1;
                }
                count
            };
            let (old, new) = (own(sides.0), own(sides.1));
            let both = [sides.0, sides.1].into_iter().flatten();
            for node in both.flat_map(|file| nodes(file.value())) {
                let name = node["name"].as_str().unwrap_or_default();
                if old.get(name) != new.get(name) {
                    names.insert(name);
                }
            }
        }
        // Other languages do not see the names of Lean, and `others` looks for files that they
        // name. A Lean file without facts can have any of the names.
        let paths = changed
            .iter()
            .filter(|path| files.contains_key(*path) != self.inventory.contains_key(*path));
        let paths: BTreeSet<&str> = paths.filter_map(|path| path.rsplit('/').next()).collect();
        if !(known.lost.is_empty() || paths.is_empty() && names.is_empty()) {
            let others: Vec<_> = (files.iter())
                .filter(|(path, _)| known.lost.contains(*path))
                .map(|(path, digest)| (path.clone(), digest.clone()))
                .collect();
            for batch in others.chunks(BATCH) {
                let docs = self.decoded(batch, cancel)?.0;
                let named = parallel::map(&docs, |(_, doc)| {
                    doc.names_file(&paths) || doc.names_any(&names)
                });
                if named.contains(&true) {
                    return needs_all("another file names one that came or went");
                }
            }
        }

        let mut briefs = Vec::new();
        for path in changed {
            let brief = match after.get(path) {
                Some(doc) => match Brief::of(doc.value()) {
                    Some(brief) => Some(Arc::new(brief)),
                    None => return needs_all("a changed file has no facts"),
                },
                None => None,
            };
            briefs.push((path.as_str().into(), brief));
        }
        let lean = known.lean.with(briefs);
        let Some(reach) = lean.reach(&known.lean, &seen) else {
            return needs_all("the reach of the edit is unknown");
        };
        let (mut only, names) = self.narrow(&lean, &reach, files, words, cancel)?;
        // Files whose declarations can all have got another meaning.
        let blurred = |at: &usize| reach.all[*at] || names.is_none() && reach.some[*at];
        let blurred: Vec<_> = (0..only.len()).filter(blurred).collect();
        for at in changed.iter().filter_map(|path| lean.position(path)) {
            only[at] = true;
        }
        let mut plan = lean.plan(only);
        phase("view: read part");
        let mut read = Files::new();
        loop {
            // Then the full way does not take much longer.
            if plan.read.len() * 2 > files.len() && files.len() >= LARGE {
                return needs_all("the edit reaches over half of the project");
            }
            let missing: Vec<_> = (plan.read.iter())
                .filter(|path| !read.contains_key(path))
                .filter_map(|path| files.get_key_value(&**path))
                .map(|(path, digest)| (path.clone(), digest.clone()))
                .collect();
            let docs = self.decoded(&missing, cancel)?.0;
            read.change(docs.into_iter().map(|(path, doc)| (path, Some(doc))));
            let Some(part) = lean.part(&read, &plan.only) else {
                return needs_all("the part is unclear");
            };
            let only = part.only.clone();
            let (graph, asked) = NativeGraph::part(view.clone(), &read, part)?;
            let Some(asked) = asked else {
                return needs_all("the part asks for too much");
            };
            // Nobody has to import what these names mean.
            let whole = seen.iter().filter(|(_, edit)| edit.whole);
            let mut were = whole.filter_map(|(path, _)| known.lean.position(path));
            if names.as_ref().is_some_and(|names| names.declares(&asked))
                || were.any(|at| known.lean.declares(at, &asked))
                || blurred.iter().any(|at| lean.declares(*at, &asked))
            {
                return needs_all("a name got another meaning");
            }
            if lean.declaring(&asked, &mut plan.read) {
                continue;
            }
            phase("view: compare");
            let paths = plan.only.iter().map(|path| &**path);
            let paths: BTreeSet<&str> = paths.chain(gone.iter().map(String::as_str)).collect();
            let rows = self.differences(&graph, &only, &paths, &renamed, cancel)?;
            let open = graph.unresolved.values().flatten();
            let open = open.filter(|site| site["referenceName"].as_str() != Some(RUN_TIME_NAME));
            let old: usize = paths.iter().filter_map(|path| known.open.get(*path)).sum();
            let unlinked = (known.unlinked + open.count()).checked_sub(old);
            let unlinked = unlinked.ok_or(Error::Corrupt)?;
            let Some(rows) = rows else {
                return needs_all("the links depend on other passes");
            };
            return Ok(Some((rows, unlinked, parsed)));
        }
    }

    /// Which files that see an edit can find something else than before. Then the names that
    /// got another meaning, or `None` if all in these files can.
    fn narrow(
        &self,
        lean: &Lean,
        reach: &Reach,
        files: &Inventory,
        words: Option<Changed>,
        cancel: &AtomicBool,
    ) -> Result<(Vec<bool>, Option<Changed>)> {
        let both = |(all, some): (&bool, &bool)| *all || *some;
        let every = || (reach.all.iter().zip(&reach.some).map(both).collect(), None);
        let Some(mut words) = words else {
            return Ok(every());
        };
        if words.is_empty() {
            return Ok((reach.all.clone(), Some(words)));
        }
        phase("view: read words");
        let key = &self.git.key.extraction;
        let mut found = reach.all.clone();
        let mut open: Vec<usize> = (0..found.len()).filter(|at| reach.some[*at]).collect();
        let most = open.len() / 4 + 64;
        let mut docs = Vec::new();
        loop {
            check(cancel)?;
            // Each part has its own connection.
            let parts: Vec<_> = open.chunks(open.len().div_ceil(64).max(256)).collect();
            let has = parallel::map(&parts, |part| -> Result<Vec<usize>> {
                let db = cache_db(&self.root, &self.git)?;
                let mut stmt = db
                    .prepare("SELECT words FROM briefs WHERE k=?")
                    .map_err(storage)?;
                let mut out = Vec::new();
                for at in *part {
                    let path = &*lean.files[*at].0;
                    let digest = files.get(path).ok_or(Error::Corrupt)?;
                    let table: Option<Vec<u8>> = stmt
                        .query_row([extract_key(key, path, digest)], |r| r.get(0))
                        .optional()
                        .map_err(storage)?;
                    if table.is_none_or(|table| words.is_in(&table)) {
                        out.push(*at);
                    }
                }
                Ok(out)
            });
            let has = has.into_iter().collect::<Result<Vec<_>>>()?.concat();
            if docs.len() + has.len() > most {
                return Ok(every());
            }
            let list: Vec<_> = (has.iter())
                .filter_map(|at| files.get_key_value(&*lean.files[*at].0))
                .map(|(path, digest)| (path.clone(), digest.clone()))
                .collect();
            docs.extend(self.decoded(&list, cancel)?.0);
            for at in has {
                found[at] = true;
            }
            open.retain(|at| !found[*at]);
            // A file can name what a later one gave another meaning.
            let before = words.len();
            loop {
                let before = words.len();
                for (_, doc) in &docs {
                    if words.follow(doc.value()).is_none() {
                        return Ok(every());
                    }
                }
                if words.len() == before {
                    break;
                }
            }
            if words.len() == before {
                return Ok((found, Some(words)));
            }
        }
    }

    /// The rows for the files at `only` in a graph. The baseline has all their nodes and
    /// links at `paths`, some under older IDs. `None` if other passes made some links.
    fn differences(
        &self,
        graph: &NativeGraph<'_>,
        only: &[usize],
        paths: &BTreeSet<&str>,
        renamed: &HashMap<&str, &str>,
        cancel: &AtomicBool,
    ) -> Result<Option<Vec<Change>>> {
        let old: Vec<Id> = self.base.query(|db| {
            let mut stmt = db.prepare("SELECT id FROM nodes WHERE file_path=?")?;
            let mut all = Vec::new();
            for path in paths {
                for id in stmt.query_map([path], |r| r.get(0))? {
                    all.push(id?);
                }
            }
            Ok(all)
        })?;
        let new = graph.ids_of(only);
        let own: BTreeSet<&Id> = old.iter().collect();
        let base = |ids: &[Id], direction| -> Result<BTreeMap<Id, Vec<Edge>>> {
            let lists = self.base.edges(ids, direction, cancel)?;
            Ok(ids.iter().cloned().zip(lists).collect())
        };
        let mut out: Vec<Change> = Vec::new();
        let mut emit = |id: &Id, slot: usize, known: Option<&Vec<Edge>>, mut now: Vec<Edge>| {
            [Direction::Incoming, Direction::Outgoing][slot - 1].sort(&mut now);
            if known.map_or(&[][..], Vec::as_slice) != now {
                out.push((id.clone(), slot, edge_text(now)?));
            }
            Ok::<_, Error>(())
        };

        let gave = base(&old, Direction::Outgoing)?;
        let got = base(&old, Direction::Incoming)?;
        let made = |e: &Edge| e.provenance.as_deref() == Some("heuristic");
        if gave.values().chain(got.values()).flatten().any(made) {
            return Ok(None);
        }
        let gives = graph.edges(&new, Direction::Outgoing, cancel)?;
        let ends = gave.values().chain(&gives).flatten();
        let mut targets: BTreeSet<Id> = ends.map(|e| e.target.clone()).collect();
        targets.extend(new.iter().cloned());
        targets.extend(old.iter().cloned());

        // Links from other files to edited ones only follow the new IDs.
        let rename = |edge: &mut Edge| {
            if let Some(new) = renamed.get(edge.target.as_str()) {
                (*new).clone_into(&mut edge.target);
            }
        };
        let outside = got.values().flatten().filter(|e| !own.contains(&e.source));
        let moved = outside.clone().filter(|e| {
            let new = renamed.get(e.target.as_str());
            new.is_some_and(|new| *new != e.target)
        });
        let moved: BTreeSet<&Id> = moved.map(|e| &e.source).collect();
        let moved: Vec<Id> = moved.into_iter().cloned().collect();
        for (id, known) in base(&moved, Direction::Outgoing)? {
            let mut now = known.clone();
            now.iter_mut().for_each(rename);
            emit(&id, 2, Some(&known), now)?;
        }

        let alive: BTreeSet<&Id> = new.iter().collect();
        let mut incoming: BTreeMap<&Id, Vec<Edge>> = BTreeMap::new();
        for edge in gives.iter().flatten() {
            incoming.entry(&edge.target).or_default().push(edge.clone());
        }
        // Of a file that is not edited, or whose edit shows outside, the links from other
        // files are the same or gone.
        let targets: Vec<Id> = targets.into_iter().collect();
        let known = base(&targets, Direction::Incoming)?;
        let mut kept: BTreeMap<Id, Vec<Edge>> = BTreeMap::new();
        for edge in known.values().flatten() {
            if !own.contains(&edge.source) {
                let mut edge = edge.clone();
                rename(&mut edge);
                kept.entry(edge.target.clone()).or_default().push(edge);
            }
        }
        for (id, edges) in &kept {
            if !own.contains(id) || alive.contains(id) {
                continue;
            }
            // It names a node that is gone, so it is not from the resolution of Lean. `others`
            // takes it out if it is from another language.
            let from: Vec<Id> = edges.iter().map(|edge| edge.source.clone()).collect();
            let from = self.base.nodes(&from, cancel)?;
            let lean = |node: &Option<freecg_contracts::Node>| match node {
                Some(node) => is_lean(&self.project, &node.file),
                None => true,
            };
            if from.iter().any(lean) {
                return Ok(None);
            }
        }
        for id in &targets {
            if own.contains(id) && !alive.contains(id) {
                continue;
            }
            let mut now = kept.remove(id).unwrap_or_default();
            now.extend(incoming.remove(id).unwrap_or_default());
            emit(id, 1, known.get(id), now)?;
        }
        for (id, now) in new.iter().zip(gives) {
            let elsewhere =
                (!own.contains(id)).then(|| base(std::slice::from_ref(id), Direction::Outgoing));
            // An ID holds its path, so no other file can have had it.
            if elsewhere
                .transpose()?
                .is_some_and(|e| e.values().any(|e| !e.is_empty()))
            {
                return Ok(None);
            }
            emit(id, 2, gave.get(id), now)?;
        }

        let before = self.base.nodes(&new, cancel)?;
        for ((id, before), now) in new.iter().zip(before).zip(graph.nodes(&new, cancel)?) {
            if before != now {
                out.push((id.clone(), 0, node_text(now)?));
            }
        }
        for id in old.iter().filter(|id| !alive.contains(id)) {
            out.push((id.clone(), 0, node_text(None)?));
            for (slot, lists) in [(1, &got), (2, &gave)] {
                if lists.get(id).is_some_and(|list| !list.is_empty()) {
                    out.push((id.clone(), slot, "[]".into()));
                }
            }
        }
        out.sort_unstable();
        out.dedup();
        Ok(Some(out))
    }
}

fn node_id(file: &Facts, at: usize) -> Option<&str> {
    file["nodes"][at]["id"].as_str()
}

fn nodes(file: &Facts) -> impl Iterator<Item = &Facts> {
    file["nodes"].as_array().into_iter().flatten()
}

pub(super) fn store_brief(db: &Connection, key: &str, brief: &Brief, words: &[u8]) -> Result<()> {
    db.prepare_cached("INSERT OR REPLACE INTO briefs VALUES(?,?,?)")
        .and_then(|mut stmt| stmt.execute(params![key, brief.encode(), words]))
        .map_err(storage)?;
    Ok(())
}

/// Unresolved references of the baseline by file.
fn open_sites(base: &SqliteReader) -> Result<HashMap<String, usize>> {
    base.query(|db| {
        let mut stmt = db.prepare(
            "SELECT f.path,o.n FROM (SELECT file,count(*) AS n FROM refs
                WHERE name NOT IN (SELECT number FROM names WHERE name=?) GROUP BY file) o
             JOIN files f ON f.rowid=o.file",
        )?;
        let rows = stmt.query_map([RUN_TIME_NAME], |r| Ok((r.get(0)?, r.get(1)?)))?;
        rows.collect()
    })
}
