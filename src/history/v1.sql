CREATE TABLE downloads
(
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    url           TEXT     NOT NULL,
    url_id        TEXT     NOT NULL UNIQUE,
    title         TEXT,
    status        TEXT     NOT NULL,
    progress      INTEGER  DEFAULT 0,
    file_path     TEXT,
    error_message TEXT,
    start_time    DATETIME NOT NULL,
    end_time      DATETIME,
    file_size     INTEGER  DEFAULT 0,
    created_at    DATETIME DEFAULT CURRENT_TIMESTAMP
);
CREATE INDEX idx_downloads_status ON downloads (status);
CREATE INDEX idx_downloads_start_time ON downloads (start_time);
CREATE INDEX idx_downloads_url_id ON downloads (url_id);
CREATE TABLE schema_version
(
    version    INTEGER PRIMARY KEY,
    applied_at DATETIME DEFAULT CURRENT_TIMESTAMP
);
INSERT INTO schema_version (version)
VALUES (1);
