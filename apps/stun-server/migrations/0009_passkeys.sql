-- Passkey (WebAuthn) sign-in. Idempotent: the rendezvous startup schema runs
-- it too. Only public credential data is stored; the private key never leaves
-- the person's device or passkey provider.
--
-- The user handle is what a passkey carries to say whose it is. It is random
-- and opaque, never the email, and is created with the account's first passkey.
ALTER TABLE users ADD COLUMN IF NOT EXISTS passkey_user_handle TEXT UNIQUE;

CREATE TABLE IF NOT EXISTS passkeys (
    id TEXT PRIMARY KEY,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    credential_id TEXT NOT NULL UNIQUE,
    credential TEXT NOT NULL,
    name TEXT NOT NULL,
    sign_count BIGINT NOT NULL DEFAULT 0,
    created_at BIGINT NOT NULL,
    last_used_at BIGINT
);
CREATE INDEX IF NOT EXISTS idx_passkeys_user ON passkeys(user_id, created_at);

-- One row per ceremony in progress: five minutes, single use (deleted as it
-- is read). A creation challenge belongs to the signed-in user; a sign-in
-- challenge belongs to the browser holding the matching HttpOnly cookie.
CREATE TABLE IF NOT EXISTS passkey_challenges (
    id_hash TEXT PRIMARY KEY,
    purpose TEXT NOT NULL CHECK (purpose IN ('register','login')),
    user_id TEXT REFERENCES users(id) ON DELETE CASCADE,
    browser_hash TEXT,
    state TEXT NOT NULL,
    expires_at BIGINT NOT NULL,
    CHECK ((purpose = 'register' AND user_id IS NOT NULL)
        OR (purpose = 'login' AND browser_hash IS NOT NULL))
);
CREATE INDEX IF NOT EXISTS idx_passkey_challenges_expiry ON passkey_challenges(expires_at);
CREATE INDEX IF NOT EXISTS idx_passkey_challenges_user
    ON passkey_challenges(user_id) WHERE user_id IS NOT NULL;
