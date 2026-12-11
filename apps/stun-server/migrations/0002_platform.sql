CREATE TABLE IF NOT EXISTS media_servers (
    id TEXT PRIMARY KEY,
    swarm_id TEXT NOT NULL UNIQUE REFERENCES managed_swarm_owners(swarm_id) ON DELETE CASCADE,
    owner_user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    name TEXT NOT NULL CHECK (length(name) BETWEEN 1 AND 64),
    credential_hash TEXT NOT NULL UNIQUE CHECK (length(credential_hash) = 64),
    platform TEXT NOT NULL,
    app_version TEXT NOT NULL,
    registered_at BIGINT NOT NULL,
    heartbeat_at BIGINT
);
CREATE INDEX IF NOT EXISTS media_servers_owner ON media_servers(owner_user_id, registered_at);

CREATE TABLE IF NOT EXISTS server_enrollments (
    swarm_id TEXT PRIMARY KEY REFERENCES managed_swarm_owners(swarm_id) ON DELETE CASCADE,
    link_hash TEXT NOT NULL UNIQUE CHECK (length(link_hash) = 64),
    credential_hash TEXT NOT NULL CHECK (length(credential_hash) = 64),
    expires_at BIGINT NOT NULL
);
CREATE INDEX IF NOT EXISTS server_enrollments_expiry ON server_enrollments(expires_at);

CREATE TABLE IF NOT EXISTS user_preferences (
    user_id TEXT PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE,
    analytics BIGINT NOT NULL DEFAULT 0 CHECK (analytics IN (0, 1))
);

CREATE TABLE IF NOT EXISTS connection_events (
    server_id TEXT NOT NULL REFERENCES media_servers(id) ON DELETE CASCADE,
    event_id TEXT NOT NULL CHECK (length(event_id) = 32),
    occurred_at BIGINT NOT NULL,
    transport TEXT NOT NULL CHECK (transport IN ('quic', 'http')),
    duration_seconds BIGINT NOT NULL CHECK (duration_seconds BETWEEN 0 AND 86400),
    PRIMARY KEY (server_id, event_id)
);
CREATE INDEX IF NOT EXISTS connection_events_retention ON connection_events(occurred_at);
CREATE INDEX IF NOT EXISTS connection_events_server_time ON connection_events(server_id, occurred_at);

CREATE TABLE IF NOT EXISTS daily_metrics (
    day BIGINT NOT NULL,
    transport TEXT NOT NULL CHECK (transport IN ('quic', 'http')),
    connections BIGINT NOT NULL,
    duration_seconds BIGINT NOT NULL,
    PRIMARY KEY (day, transport)
);

CREATE TABLE IF NOT EXISTS platform_admin_audit (
    id TEXT PRIMARY KEY,
    created_at BIGINT NOT NULL,
    action TEXT NOT NULL CHECK (action = 'view_metrics')
);
CREATE INDEX IF NOT EXISTS platform_admin_audit_retention ON platform_admin_audit(created_at);

CREATE TABLE IF NOT EXISTS platform_admin_sessions (
    token_hash TEXT PRIMARY KEY,
    credentials_version TEXT NOT NULL,
    expires_at BIGINT NOT NULL
);
CREATE TABLE IF NOT EXISTS platform_admin_steps (
    step BIGINT PRIMARY KEY
);
CREATE TABLE IF NOT EXISTS platform_maintenance (
    id BIGINT PRIMARY KEY CHECK (id = 1),
    last_run BIGINT NOT NULL
);
INSERT INTO platform_maintenance (id, last_run) VALUES (1, 0) ON CONFLICT (id) DO NOTHING;

CREATE TABLE IF NOT EXISTS managed_server_registration_policy (
    swarm_id TEXT PRIMARY KEY REFERENCES managed_swarm_owners(swarm_id) ON DELETE CASCADE
);
