-- Service-owned publisher role for the two local migrations.
GRANT USAGE ON SCHEMA public TO freecg_writer;
GRANT SELECT, INSERT ON repositories, publication_receipts, files, nodes, edges,
    unresolved_refs, name_segment_vocab, project_metadata, scip_defs, scip_ext_refs TO freecg_writer;
GRANT SELECT, INSERT, UPDATE ON publications, generations TO freecg_writer;
GRANT USAGE ON ALL SEQUENCES IN SCHEMA public TO freecg_writer;
