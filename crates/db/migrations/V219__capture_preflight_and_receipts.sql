-- V218 issued a prompt to a worker. That is not proof of collection.
-- Earlier grants have no verified preparation and must never be replayed.
ALTER TABLE review_development_capture ADD COLUMN preparation_digest TEXT
 CHECK (preparation_digest IS NULL OR
        (length(preparation_digest)=64 AND preparation_digest NOT GLOB '*[^0-9a-f]*'));
CREATE TRIGGER review_capture_prepared BEFORE INSERT ON review_development_capture
WHEN NEW.preparation_digest IS NULL
BEGIN SELECT RAISE(ABORT,'FORGE_CAPTURE_STALE'); END;
CREATE TRIGGER review_capture_preparation_frozen BEFORE UPDATE ON review_development_capture
WHEN NEW.preparation_digest IS NOT OLD.preparation_digest OR OLD.preparation_digest IS NULL
BEGIN SELECT RAISE(ABORT,'FORGE_CAPTURE_STALE'); END;

-- A blocked local check has no issuance. An issued attempt without a receipt
-- is uncertain forever, including on process recovery or transport failure.
CREATE TABLE review_capture_receipt (
    decision_id TEXT PRIMARY KEY NOT NULL REFERENCES review_development_capture(decision_id),
    execution_id TEXT UNIQUE NOT NULL REFERENCES execution(id),
    state TEXT NOT NULL CHECK(state IN ('access_missing','fixture_missing','both_missing',
        'unavailable','changed','collected','uncertain','declined')),
    evidence_json TEXT CHECK(evidence_json IS NULL OR
      (json_valid(evidence_json) AND json_type(evidence_json)='object'
       AND length(CAST(evidence_json AS BLOB)) BETWEEN 3 AND 16384)),
    created_at TEXT NOT NULL,
    CHECK ((state='collected')=(evidence_json IS NOT NULL))
);
CREATE TRIGGER review_capture_receipt_guard BEFORE INSERT ON review_capture_receipt
WHEN NOT EXISTS (
   SELECT 1 FROM review_development_capture g
   WHERE g.decision_id=NEW.decision_id AND g.preparation_digest IS NOT NULL AND (
     (g.execution_id=NEW.execution_id AND NEW.state IN ('collected','uncertain','declined'))
     OR (g.execution_id IS NULL AND NEW.state IN
         ('access_missing','fixture_missing','both_missing','unavailable','changed')
         AND EXISTS (SELECT 1 FROM review_capture_start s
           WHERE s.decision_id=g.decision_id AND s.execution_id=NEW.execution_id))))
BEGIN SELECT RAISE(ABORT,'FORGE_CAPTURE_STALE'); END;
CREATE TRIGGER review_capture_receipt_frozen BEFORE UPDATE ON review_capture_receipt
BEGIN SELECT RAISE(ABORT,'FORGE_CAPTURE_STALE'); END;
CREATE TRIGGER review_capture_receipt_preserve BEFORE DELETE ON review_capture_receipt
WHEN NOT EXISTS (SELECT 1 FROM review_development_capture c JOIN task t ON t.id=c.task_id
  JOIN project_deletion_guard p ON p.project_id=t.project_id WHERE c.decision_id=OLD.decision_id)
BEGIN SELECT RAISE(ABORT,'review_capture_receipt is preserved outside Project teardown'); END;
CREATE TRIGGER review_capture_no_reissue BEFORE UPDATE ON review_development_capture
WHEN EXISTS (SELECT 1 FROM review_capture_receipt WHERE decision_id=OLD.decision_id)
BEGIN SELECT RAISE(ABORT,'FORGE_CAPTURE_STALE'); END;
