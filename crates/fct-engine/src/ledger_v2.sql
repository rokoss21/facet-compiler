-- Upgrade v1 in the same transaction as the version check. Existing rows
-- retain the original one-shot semantics, including pending claims.
ALTER TABLE attempts ADD COLUMN service TEXT;
ALTER TABLE attempts ADD COLUMN keyed INTEGER NOT NULL DEFAULT 0 CHECK (keyed IN (0,1));
ALTER TABLE attempts ADD COLUMN max_calls INTEGER NOT NULL DEFAULT 1 CHECK (max_calls >= 1);
ALTER TABLE attempts ADD COLUMN call_no INTEGER NOT NULL DEFAULT 1 CHECK (call_no BETWEEN 1 AND max_calls);
DROP INDEX claims;
CREATE UNIQUE INDEX claims ON attempts(operation_id)
    WHERE state IN ('reserved','dispatching','unknown','succeeded')
       OR (state='reconciled' AND outcome='succeeded');
CREATE INDEX history ON attempts(operation_id, id);
PRAGMA user_version = 2;
