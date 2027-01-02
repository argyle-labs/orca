PRAGMA defer_foreign_keys = ON;

DELETE FROM users
 WHERE NOT orca_is_id(id)
   AND EXISTS (
       SELECT 1 FROM users AS keeper
        WHERE orca_is_id(keeper.id)
          AND keeper.username_lower = users.username_lower
   );

CREATE TEMP TABLE IF NOT EXISTS user_rekey (old TEXT PRIMARY KEY, new TEXT NOT NULL);
DELETE FROM user_rekey;
INSERT INTO user_rekey (old, new)
    SELECT id, orca_derived_id('users', id) FROM users
     WHERE NOT orca_is_id(id)
       AND NOT EXISTS (SELECT 1 FROM users AS taken WHERE taken.id = orca_derived_id('users', users.id));

UPDATE accounts SET owner_user_id = r.new FROM user_rekey r WHERE owner_user_id = r.old;
UPDATE api_tokens SET user_id = r.new FROM user_rekey r WHERE user_id = r.old;
UPDATE approval_requests SET requester_user_id = r.new FROM user_rekey r WHERE requester_user_id = r.old;
UPDATE dismissable_notifications SET user_id = r.new FROM user_rekey r WHERE user_id = r.old;
UPDATE invite_redemptions SET user_id = r.new FROM user_rekey r WHERE user_id = r.old;
UPDATE invites SET created_by = r.new FROM user_rekey r WHERE created_by = r.old;
UPDATE login_approvals SET user_id = r.new FROM user_rekey r WHERE user_id = r.old;
UPDATE profile_shares SET user_id = r.new FROM user_rekey r WHERE user_id = r.old;
UPDATE profiles SET owner_user_id = r.new FROM user_rekey r WHERE owner_user_id = r.old;
UPDATE schedule_owners SET user_id = r.new FROM user_rekey r WHERE user_id = r.old;
UPDATE secret_user_grants SET user_id = r.new FROM user_rekey r WHERE user_id = r.old;
UPDATE sessions SET user_id = r.new FROM user_rekey r WHERE user_id = r.old;
UPDATE user_active_profile SET user_id = r.new FROM user_rekey r WHERE user_id = r.old;
UPDATE user_passkeys SET user_id = r.new FROM user_rekey r WHERE user_id = r.old;
UPDATE user_recovery_codes SET user_id = r.new FROM user_rekey r WHERE user_id = r.old;
UPDATE user_totp_steps SET user_id = r.new FROM user_rekey r WHERE user_id = r.old;
UPDATE user_two_factor SET user_id = r.new FROM user_rekey r WHERE user_id = r.old;
UPDATE webauthn_ceremonies SET user_id = r.new FROM user_rekey r WHERE user_id = r.old;
UPDATE settings SET key = 'secrets.auth.totp.' || r.new || substr(key, length('secrets.auth.totp.' || r.old) + 1)
  FROM user_rekey r WHERE key = 'secrets.auth.totp.' || r.old OR key LIKE 'secrets.auth.totp.' || r.old || '#%';
UPDATE settings SET key = 'secrets.auth.totp_pending.' || r.new || substr(key, length('secrets.auth.totp_pending.' || r.old) + 1)
  FROM user_rekey r WHERE key = 'secrets.auth.totp_pending.' || r.old OR key LIKE 'secrets.auth.totp_pending.' || r.old || '#%';
UPDATE users SET id = r.new FROM user_rekey r WHERE users.id = r.old;

DROP TABLE user_rekey;
