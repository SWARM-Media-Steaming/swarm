-- Linking a sign-in provider from the account page finishes only while the
-- browser session that started it is still signed in. Idempotent: the
-- rendezvous startup schema runs it too.
ALTER TABLE oauth_states ADD COLUMN IF NOT EXISTS link_session_hash TEXT;
