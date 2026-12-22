// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Output limits by project size, from getExploreOutputBudget.

pub struct Budget {
    /// Total output, in UTF-16 units like every other length here.
    pub total: usize,
    pub files: usize,
    pub per_file: usize,
    /// Symbols at most this many lines apart are shown together.
    pub gap: u32,
    /// Symbols named in a file's heading.
    pub names: usize,
    pub relations: usize,
    /// Relationships, the list of other files and closing advice.
    pub extras: bool,
}

impl Budget {
    pub fn new(files: usize) -> Self {
        let tier = |total, shown, per_file, gap, names, relations| Self {
            total,
            files: shown,
            per_file,
            gap,
            names,
            relations,
            extras: files >= 500,
        };
        match files {
            0..=149 => tier(13_000, 4, 3_800, 7, 5, 4),
            150..=499 => tier(18_000, 5, 3_800, 8, 6, 6),
            500..=4_999 => tier(24_000, 8, 6_500, 12, 10, 10),
            _ => tier(24_000, 8, 7_000, 15, 15, 15),
        }
    }
}

/// Calls that should answer one question.
pub fn calls(files: usize) -> usize {
    match files {
        0..=499 => 1,
        500..=4_999 => 2,
        5_000..=14_999 => 3,
        15_000..=24_999 => 4,
        _ => 5,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grows_with_the_project() {
        let tier = |files| {
            let b = Budget::new(files);
            (
                b.total,
                b.files,
                b.per_file,
                b.gap,
                b.names,
                b.relations,
                b.extras,
            )
        };
        assert_eq!(tier(149), (13_000, 4, 3_800, 7, 5, 4, false));
        assert_eq!(tier(150), (18_000, 5, 3_800, 8, 6, 6, false));
        assert_eq!(tier(500), (24_000, 8, 6_500, 12, 10, 10, true));
        assert_eq!(tier(5_000), (24_000, 8, 7_000, 15, 15, 15, true));
        assert_eq!(
            [499, 500, 5_000, 15_000, 25_000].map(calls),
            [1, 2, 3, 4, 5]
        );
    }
}
