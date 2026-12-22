BEGIN;
CREATE TABLE publication_receipts (
    repository TEXT NOT NULL,
    generation BIGINT NOT NULL,
    receipt TEXT NOT NULL,
    PRIMARY KEY (repository, generation),
    FOREIGN KEY (repository, generation) REFERENCES generations(repository, generation)
);
CREATE TRIGGER guard_publication_receipts BEFORE INSERT OR UPDATE OR DELETE ON publication_receipts
    FOR EACH ROW EXECUTE FUNCTION freecg_guard_generation();
INSERT INTO schema_migrations(version, applied_at, description)
VALUES (2, freecg_now_ms(), 'Durable incremental publication receipts');
COMMIT;
