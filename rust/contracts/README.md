# v1 graph boundary

The workspace under rust preserves the extraction kernel's existing lock,
cdylib profile and build paths. The extraction crate links the kernel by path. The
TypeScript runtime remains authoritative.

IDs are opaque UTF-8 strings local to an immutable repository and generation.
Lines start at one, columns at zero in upstream language units. Preserve
repeated batch slots, absent nodes (None), empty adjacency for absent IDs
and duplicate edges. Order per kind, opposite ID (both UTF-16 order), numeric
line and column (missing first), metadata and provenance. Backend text scores feed shared symbol ranking. Rank search by
descending finite score then ID. Reject unknown format versions. A snapshot
requires all IDs including isolated nodes. Validate integrity and scope before
opening. Missing, stale, corrupt or failed acceleration falls back to direct
pinned reads. Propagate cancellation. WrongView, Conflict, Unsupported,
Corrupt and Storage signal authoritative failures. Cache loss is a miss.

## GraphStore mapping

Required in 03

* getNodeById, getNodesByIds -> Reader.nodes
* getIncomingEdges, getOutgoingEdges, getEdgesForNodes -> Reader.edges
* findEdgesBetweenNodes -> outgoing batch filtered to supplied endpoints

Full parity before cutover requires these additional operations. Retain
the TypeScript implementation until each extension passes differential tests.

* getNodesByFile, getNodesByKind, getNodesByName, getNodesByNamePrefix,
  getNodesByLowerName, getNodesByQualifiedNameExact -> filtered node catalog
* searchNodes -> Search.search. findNodesByExactName, findNodesByNameSubstring
  -> catalog matching with original kind and limit filters
* getFileByPath, getAllFiles, getAllFilePaths, getNodeNamesByFiles -> file catalog
* getDependentFilePaths, getDependencyFilePaths -> incoming/outgoing imports by file
* getStats, getNodeAndEdgeCount, getUnresolvedReferencesCount, getLastIndexedAt
  -> generation statistics computed on import
* getMetadata -> generation descriptor. setMetadata -> stage before Store.publish
* getDominantFile, getTopRouteFile, getRoutingManifest -> aggregate file and
  route catalog with upstream ranking
* getSegmentNameCounts, getSegmentCoOccurrence, getNamesForSegment,
  getDistinctNodeNames -> vocabulary derived from node names

## Additional context and MCP calls

getRemoteGraphOps is optional. beginRequest, prefetchClosure, prefetchFiles
and source prefetch are hints with no-op fallbacks. searchNodesMulti and
findNodesByNameSubstringMulti loop over individual searches. gqlNeighborhoodIds
and gqlNeighborhoodIdsMulti use bounded adjacency expansion. gqlImplementerCounts
counts incoming implementation edges. getFilesContainingLowerNames groups
lower-name catalog matches. getNodesByIdsBatched and getEdgesForNodesBatched
use Reader batches directly. getCallers, getCallees, getImpactRadius,
getTypeHierarchy, getChildren, getEntryPoints and resolveImportsToDefinitions
are consumer algorithms over those reads. Source access, watcher status, journal
mode, pending counts and repository discovery are host capabilities. Report
unavailable features explicitly and never infer source permission from graph access.

Run cargo test --offline --locked --manifest-path rust/Cargo.toml.
tests/v1.tsv contains generation, source, target and optional line for calls.
tests/read.rs runs a shared consumer over scan and indexed readers.
