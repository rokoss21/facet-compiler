-- No backfill: a preexisting claim carries no evidence of provider input.
ALTER TABLE attempts ADD COLUMN result_hash TEXT;
CREATE TABLE captures (
    run TEXT NOT NULL,
    turn INTEGER NOT NULL,
    call TEXT NOT NULL,
    attempt INTEGER UNIQUE REFERENCES attempts(id),
    metadata TEXT NOT NULL,
    guard TEXT NOT NULL,
    PRIMARY KEY(run,turn,call)
) STRICT;
PRAGMA user_version = 3;
