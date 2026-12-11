CREATE TABLE IF NOT EXISTS server_connection_counts (
    server_id TEXT PRIMARY KEY REFERENCES media_servers(id) ON DELETE CASCADE,
    sampled_at BIGINT NOT NULL,
    active_quic BIGINT NOT NULL CHECK (active_quic BETWEEN 0 AND 65535)
);
CREATE INDEX IF NOT EXISTS server_connection_counts_age ON server_connection_counts(sampled_at);
