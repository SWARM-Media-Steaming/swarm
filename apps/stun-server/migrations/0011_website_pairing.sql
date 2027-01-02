-- Approving a device from the account website. Idempotent: the rendezvous
-- startup schema runs it too. Codes and tokens are never stored here.
--
-- Changed only by the server itself, never by an account session.
ALTER TABLE media_servers ADD COLUMN IF NOT EXISTS website_approval BOOLEAN NOT NULL DEFAULT TRUE;
ALTER TABLE oauth_states ADD COLUMN IF NOT EXISTS reauthenticate BOOLEAN NOT NULL DEFAULT FALSE;
CREATE TABLE IF NOT EXISTS website_pairing_guesses (
    user_id TEXT PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE,
    window_start BIGINT NOT NULL,
    attempts INTEGER NOT NULL
);
-- A code someone looked up, waiting for Approve. Tied to the browser session.
-- A NULL server_id means a service code, usable on any owned server.
CREATE TABLE IF NOT EXISTS website_pairing_previews (
    id_hash TEXT PRIMARY KEY,
    session_hash TEXT NOT NULL REFERENCES sessions(token_hash) ON DELETE CASCADE,
    activation_id TEXT NOT NULL,
    server_id TEXT REFERENCES media_servers(id) ON DELETE CASCADE,
    device_name TEXT NOT NULL,
    platform TEXT NOT NULL,
    expires_at BIGINT NOT NULL
);
CREATE INDEX IF NOT EXISTS website_preview_expiry ON website_pairing_previews(expires_at);
-- Who approved which device and when. For a code from a home server
-- (local_pairing) device_id is that server's opaque key for the device, as in
-- lan_clients, and is empty until the server has confirmed.
CREATE TABLE IF NOT EXISTS website_approvals (
    id TEXT PRIMARY KEY,
    server_id TEXT NOT NULL REFERENCES media_servers(id) ON DELETE CASCADE,
    approved_by TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    approved_at BIGINT NOT NULL,
    device_id TEXT NOT NULL,
    local_pairing BOOLEAN NOT NULL,
    device_name TEXT NOT NULL,
    platform TEXT NOT NULL,
    removed_at BIGINT
);
CREATE INDEX IF NOT EXISTS website_approvals_server ON website_approvals(server_id);
