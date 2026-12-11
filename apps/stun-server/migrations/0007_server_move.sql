-- Same-account check for moving a media server to another computer. Each
-- computer records which account it is signed in to for one move session; the
-- service compares them. Idempotent: the rendezvous startup schema runs it too.
CREATE TABLE IF NOT EXISTS server_move_proofs (
    session_hash TEXT NOT NULL,
    role TEXT NOT NULL CHECK (role IN ('source','destination')),
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    expires_at BIGINT NOT NULL,
    PRIMARY KEY (session_hash, role)
);
CREATE INDEX IF NOT EXISTS idx_server_move_proofs_expiry ON server_move_proofs(expires_at);
CREATE INDEX IF NOT EXISTS idx_server_move_proofs_user ON server_move_proofs(user_id);
