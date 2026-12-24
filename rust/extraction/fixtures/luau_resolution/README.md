# Luau require resolution

At commit [81d52de](https://github.com/getfreecg/freeCG/tree/81d52de1b65946a29bb6f006cddd33e96178d35c), the last one with the reference, run python baseline/luau.py after building the reference and the two
extraction examples. Results are in baseline/luau.json.

The initial snapshot imports math.luau and resolves m.double. The dynamic
concatenated require remains unresolved. Adding math/init.luau preserves
the direct import but makes the receiver call ambiguous. Both incremental
and fresh reference builds leave that call unresolved.

The first Rust run lost the import as well. The resolver now separates
suffix preference for imports from receiver ambiguity. The replay compares
symbol IDs, call and import targets, positions, metadata and pending sites.
Ties within a single suffix still defer in Rust.
