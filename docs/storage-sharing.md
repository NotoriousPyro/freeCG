# How much space can versions of a graph share?

A published version is a complete SQLite file today. This study measures what 20 versions could share, on plain files and without a database.

**Short answer:** Sharing pages or chunks of the SQLite file is not worth it. Compressing whole files saves a factor of 3 to 4 with almost no work. Splitting the content by source file saves a factor of 30 to 100, but a server then has to build the index again before it can answer.

## Result

20 commits in a row (first parent) of freeCG (1,440 files, 28,566 symbols, 125,888 links) and of typeorm (3,677 files, 33,914 symbols, 126,193 links). Sizes in MB (10^6 bytes), times in ms. "One more" is the median commit, with the largest in brackets.

| Way to store | freeCG: 20 versions | One more | Pieces | Write | Read whole | typeorm: 20 versions | One more | Pieces | Write | Read whole |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Full files, as today | 472.0 | 23.9 (25.1) | 20 | 25 | 19 | 582.4 | 29.1 (29.2) | 20 | 22 | 20 |
| Full files, zstd | 169.9 | 8.6 (9.1) | 20 | 71 | 38 | 153.0 | 7.7 (7.7) | 20 | 66 | 40 |
| SQLite pages, 4 KiB | 138.1 | 8.4 (10.0) | 77,080 | 111 | 80 | 63.8 | 0.87 (9.9) | 41,978 | 40 | 66 |
| Content-defined chunks, 8 KiB | 140.1 | 8.6 (9.8) | 30,297 | 616 | 72 | 70.5 | 1.24 (9.0) | 16,693 | 550 | 56 |
| Content-defined chunks, 32 KiB | 138.7 | 8.4 (9.5) | 8,092 | 632 | 60 | 75.1 | 2.26 (8.5) | 4,664 | 661 | 51 |
| Content-defined chunks, 128 KiB | 139.2 | 8.4 (9.4) | 2,163 | 579 | 48 | 80.4 | 4.15 (8.2) | 1,342 | 612 | 48 |
| By source file | 15.5 | 0.60 (1.84) | 2,843 | 451 | 33 + 635 | 6.1 | 0.02 (0.05) | 3,775 | 421 | 39 + 599 |
| By source file, stable links | 7.9 | 0.19 (0.67) | 1,813 | 1,102 | 42 + index | 5.7 | 0.02 (0.05) | 3,772 | 1,021 | 46 + index |

- Every way has 20 files on disk. A piece is never a file. Each version appends one pack: its new pieces, each compressed alone, and the list of all pieces that it uses. The sizes include the lists.
- Without zstd, the pieces alone are 316 MB (pages), 337, 349 and 364 MB (chunks), 82 MB (by source file) and 44 MB (stable links) for freeCG. For typeorm: 172, 218, 255, 287, 27 and 30 MB.
- "Read whole" for source files has two parts: reading the pieces, and writing a complete index from them (rows, lookup indexes, search index). The first version of the format was rebuilt for both projects, and its symbols, links, references, files and a search gave the same rows as the original. The "stable links" version was only measured for size, not rebuilt.
- The prototype is Python. Of the write time by source file, 427 and 399 ms are spent on reading the rows out of the finished SQLite file, which a publisher in Rust has in memory. Finding chunks takes about 500 to 600 ms for the same reason. Compare the sizes, and take these times as upper limits.
- The typeorm commits are small. Some change no indexed file at all.

Two commits far apart, each indexed from nothing, total for both:

| | Full | zstd | Pages | Chunks 8 / 32 / 128 KiB | By source file | Stable links |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| freeCG, 50 commits | 36.2 | 13.0 | 15.5 | 15.0 / 14.3 / 13.9 | 6.5 | 5.7 |
| typeorm, 500 commits | 53.5 | 14.5 | 18.8 | 17.2 / 16.2 / 15.6 | 10.5 | 9.8 |

Pages and chunks are worse than plain zstd here. typeorm moved its sources to other folders in between, so nothing is shared, and the gain by source file comes only from leaving out what can be computed.

## What belongs to no source file

Every symbol, reference and link belongs to one source file, a link to the file of its source. What remains can all be computed again, except for the commit and the version of the extractor. MB in one index:

| | Search index | Incoming links | Other lookup indexes | Rows |
| --- | ---: | ---: | ---: | ---: |
| freeCG | 3.5 | 2.4 | 3.3 | 15.5 |
| typeorm | 3.4 | 2.3 | 5.9 | 17.0 |

## Why equal content differs

1. **Row numbers.** Symbols are numbered through all files, and links, references and the indexes use these numbers. One new symbol moves all that follow. Labels and names are numbered in the same way. In the median freeCG commit 98% of the links are the same, but only 19% of their rows.
2. **The line in a symbol's ID.** A symbol that moves to another line gets a new ID: all 214 that moved in the last freeCG commit did. Links in other files name that ID, so their pieces change too. In the median commit 15 source files changed, and 64 other pieces with them.
3. **Order.** The links of a symbol are mostly in the order of the target IDs, so a new ID also changes their order.
4. **Timestamps** are not a problem. They are 0, except for one in `schema_versions`. It is the only difference between two indexes of the same commit, one built step by step and one from nothing.

"Stable links" avoids 2 and 3. A link names a symbol in another file by path, kind, qualified name and a counter, and links are in the order of the source text. That halves the size for freeCG.

## Freeing space

Deleting a version removes its list. A piece is free when no other list uses it, but its bytes stay in the pack. When enough of a pack is free, copy the pieces still in use to a new pack, write the lists again with the new places, switch to them in one step, and delete the old pack once no reader has it open. Only one publisher at a time may do this.

Measured for deleting the older 10 versions: by source file, 5.4 of the 9.7 MB in those packs become free for freeCG, and 0.1 of 5.8 MB for typeorm, as nearly all of it is still in use. Copying the rest took 11 and 13 ms, without writing the lists again.

## Recommendation

1. Do not share pages or chunks of the SQLite file. The row numbers spoil it, and a commit of normal size costs as much as a compressed copy.
2. If space matters soon, compress the versions that are not visible. It is a small change, and opening one again costs about 40 ms.
3. If long histories or many branches become a goal, store pieces by source file in packs, with stable links. Each server then keeps a complete SQLite file of the versions that it serves, and needs about 0.6 s in this prototype to build one of this size. Test that answers stay the same first, because the order of links changes.

Until one of these goals is real, full files are fine: they are the simplest, and the publisher keeps 10 versions by default, about 240 to 290 MB for projects of this size.

## Commands

Windows 11, local disk, one process, idle priority, zstd level 3. Files were in the cache of the system. Write times include a flush to disk and are the median of 19 versions, read times of the last 7. The index files come from `freecg-ingest` built from main on 2026-12-23, with `FREECG_KEEP=0`. The scripts are prototypes and not in this repository.

```sh
python prep.py files freecg       # 20 commits in a row, also for typeorm
python far.py                     # the two commits far apart
python sharing.py freecg cold     # also: typeorm cold, freecg far, typeorm far
python stable.py freecg cold      # the same four, for stable links
python causes.py                  # why equal content differs
```
