-- Public demo swarm. A TV can join the demo swarm with one request (no pairing
-- code, no account). Demo devices and their demo memberships are marked so the
-- admin dashboard and telemetry count them apart from real devices, and so the
-- cleanup sweep can expire only the demo membership. Idempotent: the rendezvous
-- startup schema runs it too.
ALTER TABLE devices ADD COLUMN IF NOT EXISTS is_demo BOOLEAN NOT NULL DEFAULT FALSE;
ALTER TABLE swarm_devices ADD COLUMN IF NOT EXISTS is_demo BOOLEAN NOT NULL DEFAULT FALSE;
CREATE INDEX IF NOT EXISTS idx_swarm_devices_demo
    ON swarm_devices(swarm_id) WHERE is_demo;
CREATE INDEX IF NOT EXISTS idx_devices_demo_seen
    ON devices(last_seen_at) WHERE is_demo;
ALTER TABLE daily_population ADD COLUMN IF NOT EXISTS demo_devices BIGINT NOT NULL DEFAULT 0;
-- Real remote clients only: demo TVs are counted separately.
CREATE OR REPLACE VIEW registered_remote_clients AS
    SELECT d.platform, d.app_version, d.last_seen_at FROM devices d
    WHERE d.revoked_at IS NULL AND NOT d.is_demo AND d.device_type IN ('client', 'both')
      AND EXISTS (SELECT 1 FROM media_servers m JOIN swarm_devices sd ON sd.swarm_id = m.swarm_id
                  JOIN managed_swarm_owners o ON o.swarm_id = m.swarm_id
                  WHERE sd.device_id = d.id AND d.id <> o.owner_device_id);
