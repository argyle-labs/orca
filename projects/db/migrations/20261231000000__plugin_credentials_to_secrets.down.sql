DELETE FROM settings WHERE key IN (
    SELECT 'secrets.' || name FROM secrets WHERE description = 'copied from plugin_credentials'
);
DELETE FROM secrets WHERE description = 'copied from plugin_credentials';
