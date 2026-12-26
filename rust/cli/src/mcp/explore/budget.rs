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
    /// The most that an answer may take for what a query names.
    pub most: usize,
    pub files: usize,
    pub per_file: usize,
    /// Symbols at most this many lines apart are shown together.
    pub gap: u32,
    /// Symbols named in a file's heading.
    pub names: usize,
    /// The list of other files and closing advice.
    pub extras: bool,
}

impl Budget {
    /// `room` is the longest answer that the client passes on whole.
    pub fn new(files: usize, room: usize) -> Self {
        let tier = |total, shown, per_file, gap, names| Self {
            total: room.min(total),
            most: room.min(total * 3 / 2),
            files: shown,
            per_file,
            gap,
            names,
            extras: files >= 500,
        };
        match files {
            0..=149 => tier(13_000, 4, 3_800, 7, 5),
            150..=499 => tier(18_000, 5, 3_800, 8, 6),
            500..=4_999 => tier(24_000, 8, 6_500, 12, 10),
            _ => tier(24_000, 8, 7_000, 15, 15),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grows_with_the_project() {
        let tier = |files| {
            let b = Budget::new(files, 25_000);
            (b.total, b.files, b.per_file, b.gap, b.names, b.extras)
        };
        assert_eq!(tier(149), (13_000, 4, 3_800, 7, 5, false));
        assert_eq!(tier(150), (18_000, 5, 3_800, 8, 6, false));
        assert_eq!(tier(500), (24_000, 8, 6_500, 12, 10, true));
        assert_eq!(tier(5_000), (24_000, 8, 7_000, 15, 15, true));
        let small = Budget::new(5_000, 13_000);
        assert_eq!((small.total, small.most), (13_000, 13_000));
        assert_eq!(Budget::new(10, 25_000).most, 19_500);
    }
}
