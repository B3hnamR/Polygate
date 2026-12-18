CREATE TABLE IF NOT EXISTS models (id TEXT PRIMARY KEY,
    data TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS requests (id TEXT PRIMARY KEY,
    time INTEGER,
    model TEXT,
    provider TEXT,
    protocol TEXT,
    route TEXT,
    status INTEGER,
    ms INTEGER,
    input INTEGER,
    output INTEGER,
    error TEXT,
    keyId TEXT);
CREATE INDEX IF NOT EXISTS requests_time ON requests(time);
