CREATE TABLE IF NOT EXISTS users (
    id TEXT PRIMARY KEY,
    email TEXT NOT NULL UNIQUE,
    password_hash TEXT NOT NULL,
    email_verified_at BIGINT,
    created_at BIGINT NOT NULL
);
CREATE TABLE IF NOT EXISTS sessions (
    token_hash TEXT PRIMARY KEY,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    created_at BIGINT NOT NULL,
    last_seen_at BIGINT NOT NULL,
    expires_at BIGINT NOT NULL
);
CREATE TABLE IF NOT EXISTS email_tokens (
    token_hash TEXT PRIMARY KEY,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    purpose TEXT NOT NULL CHECK (purpose IN ('verify','reset')),
    expires_at BIGINT NOT NULL
);
CREATE TABLE IF NOT EXISTS swarms (
    id TEXT PRIMARY KEY,
    owner_user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    created_at BIGINT NOT NULL
);
CREATE TABLE IF NOT EXISTS devices (
    id TEXT PRIMARY KEY,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    device_type TEXT NOT NULL CHECK (device_type IN ('client','server','both')),
    machine_id TEXT NOT NULL,
    cert_fingerprint TEXT NOT NULL,
    platform TEXT NOT NULL,
    app_version TEXT NOT NULL,
    access_token_hash TEXT NOT NULL,
    revoked_at BIGINT,
    last_seen_at BIGINT,
    created_at BIGINT NOT NULL,
    UNIQUE(user_id, machine_id)
);
CREATE TABLE IF NOT EXISTS device_metadata (
    device_id TEXT NOT NULL REFERENCES devices(id) ON DELETE CASCADE,
    key TEXT NOT NULL,
    value TEXT NOT NULL,
    PRIMARY KEY (device_id, key)
);
CREATE TABLE IF NOT EXISTS swarm_devices (
    swarm_id TEXT NOT NULL REFERENCES swarms(id) ON DELETE CASCADE,
    device_id TEXT NOT NULL REFERENCES devices(id) ON DELETE CASCADE,
    joined_at BIGINT NOT NULL,
    PRIMARY KEY (swarm_id, device_id)
);
CREATE TABLE IF NOT EXISTS join_codes (
    id TEXT PRIMARY KEY,
    swarm_id TEXT NOT NULL REFERENCES swarms(id) ON DELETE CASCADE,
    created_by TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    code_hash TEXT NOT NULL,
    device_type_hint TEXT CHECK (
        device_type_hint IS NULL OR device_type_hint IN ('client','server','both')
    ),
    expires_at BIGINT NOT NULL,
    redeemed_by_device TEXT REFERENCES devices(id) ON DELETE CASCADE,
    created_at BIGINT NOT NULL
);
CREATE TABLE IF NOT EXISTS managed_swarm_owners (
    swarm_id TEXT PRIMARY KEY REFERENCES swarms(id) ON DELETE CASCADE,
    owner_device_id TEXT NOT NULL UNIQUE REFERENCES devices(id) ON DELETE CASCADE,
    claim_token_hash TEXT NOT NULL UNIQUE,
    lease_expires_at BIGINT NOT NULL,
    created_at BIGINT NOT NULL,
    updated_at BIGINT NOT NULL
);
CREATE TABLE IF NOT EXISTS device_activations (
    id TEXT PRIMARY KEY,
    code_hash TEXT NOT NULL,
    poll_token_hash TEXT NOT NULL UNIQUE,
    access_token_hash TEXT NOT NULL UNIQUE,
    requesting_device_id TEXT REFERENCES devices(id) ON DELETE CASCADE,
    device_name TEXT NOT NULL,
    device_type TEXT NOT NULL CHECK (device_type IN ('client','server','both')),
    machine_id TEXT NOT NULL,
    cert_fingerprint TEXT NOT NULL,
    platform TEXT NOT NULL,
    app_version TEXT NOT NULL,
    metadata_json TEXT NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('pending','approved')),
    approved_swarm_id TEXT REFERENCES swarms(id) ON DELETE CASCADE,
    completed_device_id TEXT REFERENCES devices(id) ON DELETE CASCADE,
    expires_at BIGINT NOT NULL,
    created_at BIGINT NOT NULL,
    approved_at BIGINT,
    CHECK ((status = 'pending' AND approved_swarm_id IS NULL AND completed_device_id IS NULL AND approved_at IS NULL)
        OR (status = 'approved' AND approved_swarm_id IS NOT NULL AND completed_device_id IS NOT NULL AND approved_at IS NOT NULL))
);


CREATE INDEX IF NOT EXISTS idx_sessions_expiry
    ON sessions(expires_at);
CREATE INDEX IF NOT EXISTS idx_sessions_user
    ON sessions(user_id);
CREATE INDEX IF NOT EXISTS idx_email_tokens_user_purpose
    ON email_tokens(user_id, purpose);
CREATE INDEX IF NOT EXISTS idx_swarms_owner_created
    ON swarms(owner_user_id, created_at);
CREATE UNIQUE INDEX IF NOT EXISTS idx_devices_access_token
    ON devices(access_token_hash);
CREATE INDEX IF NOT EXISTS idx_devices_active_user_created
    ON devices(user_id, created_at) WHERE revoked_at IS NULL;
CREATE INDEX IF NOT EXISTS idx_swarm_devices_device
    ON swarm_devices(device_id, swarm_id);
CREATE UNIQUE INDEX IF NOT EXISTS idx_join_codes_unredeemed_code
    ON join_codes(code_hash) WHERE redeemed_by_device IS NULL;
CREATE INDEX IF NOT EXISTS idx_join_codes_expiry
    ON join_codes(expires_at);
CREATE INDEX IF NOT EXISTS idx_join_codes_swarm
    ON join_codes(swarm_id);
CREATE INDEX IF NOT EXISTS idx_join_codes_creator
    ON join_codes(created_by);
CREATE INDEX IF NOT EXISTS idx_join_codes_redeemed_device
    ON join_codes(redeemed_by_device) WHERE redeemed_by_device IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_managed_swarm_owners_lease
    ON managed_swarm_owners(lease_expires_at);
CREATE UNIQUE INDEX IF NOT EXISTS idx_device_activations_pending_code
    ON device_activations(code_hash) WHERE status = 'pending';
CREATE INDEX IF NOT EXISTS idx_device_activations_expiry
    ON device_activations(expires_at);
CREATE INDEX IF NOT EXISTS idx_device_activations_swarm
    ON device_activations(approved_swarm_id) WHERE approved_swarm_id IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_device_activations_device
    ON device_activations(completed_device_id) WHERE completed_device_id IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_device_activations_requester
    ON device_activations(requesting_device_id) WHERE requesting_device_id IS NOT NULL;
