-- Offline SQLite snapshots. Keep existing approvals private by default.
ALTER TABLE devices ADD COLUMN is_demo INTEGER NOT NULL DEFAULT 0 CHECK (is_demo IN (0, 1));
ALTER TABLE swarm_devices ADD COLUMN is_demo INTEGER NOT NULL DEFAULT 0 CHECK (is_demo IN (0, 1));
CREATE INDEX idx_swarm_devices_demo ON swarm_devices(swarm_id) WHERE is_demo;
CREATE INDEX idx_devices_demo_seen ON devices(last_seen_at) WHERE is_demo;

-- Older rendezvous snapshots predate the population history.
CREATE TABLE IF NOT EXISTS daily_population (
    day INTEGER PRIMARY KEY,
    accounts INTEGER NOT NULL,
    servers INTEGER NOT NULL,
    devices INTEGER NOT NULL
);
ALTER TABLE daily_population ADD COLUMN demo_devices INTEGER NOT NULL DEFAULT 0;
