-- One authoritative ledger per tenant scope. Keep accepted nonces across
-- cancellation, reconciliation and recovery. Never store the human signature.
CREATE TABLE approvals (
    nonce BLOB PRIMARY KEY CHECK (length(nonce) = 16)
) STRICT, WITHOUT ROWID;
PRAGMA user_version = 5;
