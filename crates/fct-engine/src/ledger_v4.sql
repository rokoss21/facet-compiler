-- Persist the cap, not SQLite's per-connection max_page_count setting.
ALTER TABLE config ADD COLUMN limit_bytes INTEGER NOT NULL DEFAULT 67108864
    CHECK (limit_bytes BETWEEN 131072 AND 1099511627776);
PRAGMA user_version = 4;
