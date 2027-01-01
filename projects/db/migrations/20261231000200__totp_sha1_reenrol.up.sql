DELETE FROM settings
WHERE key LIKE 'secrets.auth.totp.%'
   OR key LIKE 'secrets.auth.totp!_pending.%' ESCAPE '!'
   OR key LIKE 'auth.totp!_last!_step.%' ESCAPE '!';
UPDATE user_two_factor SET enrolled = 0;
