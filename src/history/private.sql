CREATE TABLE engine_jobs (
    row_id INTEGER PRIMARY KEY REFERENCES downloads(id) ON DELETE CASCADE,
    receipt TEXT NOT NULL,
    generation INTEGER NOT NULL,
    public_attempt INTEGER NOT NULL,
    revision INTEGER NOT NULL
);
CREATE TABLE engine_clock (singleton INTEGER PRIMARY KEY CHECK(singleton=1), value INTEGER NOT NULL);
INSERT INTO engine_clock VALUES(1,1);
CREATE TABLE bridge_config (singleton INTEGER PRIMARY KEY CHECK(singleton=1), extension_id TEXT NOT NULL);
CREATE TABLE bridge_marks (row_id INTEGER PRIMARY KEY REFERENCES downloads(id) ON DELETE CASCADE);
