CREATE TABLE IF NOT EXISTS connection_reports (
    server_id TEXT NOT NULL REFERENCES media_servers(id) ON DELETE CASCADE,
    report_id TEXT NOT NULL CHECK (length(report_id) = 32),
    day BIGINT NOT NULL,
    direct BIGINT NOT NULL CHECK (direct >= 0),
    relayed BIGINT NOT NULL CHECK (relayed >= 0),
    handshake_failures BIGINT NOT NULL CHECK (handshake_failures >= 0),
    punch_failures BIGINT NOT NULL CHECK (punch_failures >= 0),
    stream_errors BIGINT NOT NULL CHECK (stream_errors >= 0),
    bytes BIGINT NOT NULL CHECK (bytes >= 0),
    PRIMARY KEY (server_id, report_id)
);
CREATE INDEX IF NOT EXISTS connection_reports_day ON connection_reports(day);
CREATE TABLE IF NOT EXISTS daily_connection_reports (
    day BIGINT PRIMARY KEY,
    direct BIGINT NOT NULL,
    relayed BIGINT NOT NULL,
    handshake_failures BIGINT NOT NULL,
    punch_failures BIGINT NOT NULL,
    stream_errors BIGINT NOT NULL,
    bytes BIGINT NOT NULL
);
CREATE TABLE IF NOT EXISTS daily_peak_connections (
    day BIGINT PRIMARY KEY,
    peak BIGINT NOT NULL
);
CREATE TABLE IF NOT EXISTS daily_population (
    day BIGINT PRIMARY KEY,
    accounts BIGINT NOT NULL,
    servers BIGINT NOT NULL,
    devices BIGINT NOT NULL
);
CREATE OR REPLACE VIEW registered_remote_clients AS
    SELECT d.platform, d.app_version, d.last_seen_at FROM devices d
    WHERE d.revoked_at IS NULL AND d.device_type IN ('client', 'both')
      AND EXISTS (SELECT 1 FROM media_servers m JOIN swarm_devices sd ON sd.swarm_id = m.swarm_id
                  JOIN managed_swarm_owners o ON o.swarm_id = m.swarm_id
                  WHERE sd.device_id = d.id AND d.id <> o.owner_device_id);
