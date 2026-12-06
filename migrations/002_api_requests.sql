CREATE TABLE api_requests (
    id INTEGER PRIMARY KEY,
    timestamp_ms INTEGER NOT NULL,
    method TEXT NOT NULL,
    path TEXT NOT NULL,
    status_code INTEGER NOT NULL CHECK (status_code BETWEEN 100 AND 599)
) STRICT;
