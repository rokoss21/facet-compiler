CREATE TABLE config (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    scope TEXT NOT NULL,
    budget INTEGER NOT NULL CHECK (budget >= 0)
) STRICT;

CREATE TABLE attempts (
    id INTEGER PRIMARY KEY,
    operation_id TEXT NOT NULL,
    proposal_hash TEXT NOT NULL,
    charge INTEGER NOT NULL CHECK (charge >= 0),
    state TEXT NOT NULL CHECK (state IN (
        'denied', 'cancelled', 'reserved', 'dispatching', 'succeeded',
        'failed_confirmed', 'unknown', 'reconciled'
    )),
    denial TEXT CHECK (denial IN ('F454', 'F455')),
    receipt_hash TEXT,
    outcome TEXT CHECK (outcome IN ('succeeded', 'failed_confirmed')),
    CHECK ((state = 'denied') = (denial IS NOT NULL)),
    CHECK ((state = 'reconciled') = (receipt_hash IS NOT NULL)),
    CHECK ((state = 'reconciled') = (outcome IS NOT NULL))
) STRICT;

CREATE UNIQUE INDEX claims ON attempts(operation_id)
    WHERE state NOT IN ('cancelled', 'denied');

CREATE TABLE events (
    seq INTEGER PRIMARY KEY,
    attempt_id INTEGER NOT NULL REFERENCES attempts(id),
    state TEXT NOT NULL
) STRICT;

-- The initial prefix commits with the claim. No incomplete attempt can dispatch.
CREATE TRIGGER record_attempt AFTER INSERT ON attempts BEGIN
    INSERT INTO events(attempt_id, state) VALUES (NEW.id, 'proposed');
    INSERT INTO events(attempt_id, state) SELECT NEW.id, 'authorized' WHERE NEW.state != 'denied';
    INSERT INTO events(attempt_id, state) VALUES (NEW.id, NEW.state);
END;

CREATE TRIGGER record_change AFTER UPDATE OF state ON attempts BEGIN
    INSERT INTO events(attempt_id, state) VALUES (NEW.id, NEW.state);
END;

CREATE VIEW balance AS
    SELECT budget - coalesce((
        SELECT sum(charge) FROM attempts
        WHERE state IN ('reserved', 'dispatching', 'succeeded', 'unknown')
           OR (state = 'reconciled' AND outcome = 'succeeded')
    ), 0) AS available FROM config WHERE id = 1;

PRAGMA user_version = 1;
