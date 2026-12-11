-- Accounts, administration, sign-in providers, desktop sign-in, and
-- media-server LAN reports. Idempotent: the rendezvous startup schema runs it too.
ALTER TABLE users ADD COLUMN IF NOT EXISTS is_admin BOOLEAN NOT NULL DEFAULT FALSE;
ALTER TABLE users ADD COLUMN IF NOT EXISTS disabled_at BIGINT;
ALTER TABLE users ADD COLUMN IF NOT EXISTS last_login_at BIGINT;
ALTER TABLE users ADD COLUMN IF NOT EXISTS login_count BIGINT NOT NULL DEFAULT 0;
ALTER TABLE users ADD COLUMN IF NOT EXISTS has_password BOOLEAN NOT NULL DEFAULT TRUE;
ALTER TABLE users ADD COLUMN IF NOT EXISTS is_managed BOOLEAN NOT NULL DEFAULT FALSE;
UPDATE users SET is_managed = TRUE, has_password = FALSE
    WHERE is_managed = FALSE AND email LIKE 'managed+%@internal.invalid';

ALTER TABLE swarms ADD COLUMN IF NOT EXISTS account_user_id TEXT
    REFERENCES users(id) ON DELETE SET NULL;
CREATE INDEX IF NOT EXISTS idx_swarms_account_user
    ON swarms(account_user_id) WHERE account_user_id IS NOT NULL;

CREATE TABLE IF NOT EXISTS login_events (
    id BIGSERIAL PRIMARY KEY,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    at BIGINT NOT NULL,
    method TEXT NOT NULL,
    success BOOLEAN NOT NULL,
    ip TEXT NOT NULL,
    user_agent TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_login_events_user_at ON login_events(user_id, at DESC);
CREATE INDEX IF NOT EXISTS idx_login_events_at ON login_events(at DESC);

CREATE TABLE IF NOT EXISTS oauth_providers (
    provider TEXT PRIMARY KEY CHECK (provider IN ('google','microsoft','github')),
    enabled BOOLEAN NOT NULL DEFAULT FALSE,
    client_id TEXT NOT NULL DEFAULT '',
    client_secret_enc TEXT,
    tenant TEXT NOT NULL DEFAULT 'common',
    updated_at BIGINT NOT NULL
);
CREATE TABLE IF NOT EXISTS oauth_identities (
    provider TEXT NOT NULL,
    subject TEXT NOT NULL,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    email TEXT NOT NULL,
    created_at BIGINT NOT NULL,
    last_used_at BIGINT NOT NULL,
    PRIMARY KEY (provider, subject)
);
CREATE INDEX IF NOT EXISTS idx_oauth_identities_user ON oauth_identities(user_id);
CREATE TABLE IF NOT EXISTS oauth_states (
    state_hash TEXT PRIMARY KEY,
    provider TEXT NOT NULL,
    pkce_verifier TEXT NOT NULL,
    link_user_id TEXT REFERENCES users(id) ON DELETE CASCADE,
    return_hash TEXT NOT NULL DEFAULT '',
    expires_at BIGINT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_oauth_states_expiry ON oauth_states(expires_at);

CREATE TABLE IF NOT EXISTS desktop_auth_flows (
    id TEXT PRIMARY KEY,
    challenge TEXT NOT NULL,
    user_code TEXT NOT NULL,
    device_name TEXT NOT NULL,
    machine_id TEXT NOT NULL,
    platform TEXT NOT NULL,
    app_version TEXT NOT NULL,
    approved_user_id TEXT REFERENCES users(id) ON DELETE CASCADE,
    expires_at BIGINT NOT NULL,
    created_at BIGINT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_desktop_auth_flows_expiry ON desktop_auth_flows(expires_at);
CREATE TABLE IF NOT EXISTS desktop_sessions (
    token_hash TEXT PRIMARY KEY,
    id TEXT NOT NULL UNIQUE,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    device_name TEXT NOT NULL,
    machine_id TEXT NOT NULL,
    platform TEXT NOT NULL,
    app_version TEXT NOT NULL,
    created_at BIGINT NOT NULL,
    last_verified_at BIGINT NOT NULL,
    last_ip TEXT NOT NULL DEFAULT ''
);
CREATE INDEX IF NOT EXISTS idx_desktop_sessions_user ON desktop_sessions(user_id);

CREATE TABLE IF NOT EXISTS lan_clients (
    server_device_id TEXT NOT NULL REFERENCES devices(id) ON DELETE CASCADE,
    client_key TEXT NOT NULL,
    name TEXT NOT NULL,
    transport TEXT NOT NULL,
    platform TEXT NOT NULL,
    paired_at BIGINT NOT NULL,
    last_seen_at BIGINT,
    reported_at BIGINT NOT NULL,
    PRIMARY KEY (server_device_id, client_key)
);
