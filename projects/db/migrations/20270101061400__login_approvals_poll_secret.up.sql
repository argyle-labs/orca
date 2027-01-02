-- orca:tolerate-existing
ALTER TABLE login_approvals ADD COLUMN poll_secret_hash TEXT NOT NULL DEFAULT '';
UPDATE login_approvals SET session_id = NULL;
