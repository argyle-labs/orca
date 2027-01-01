INSERT INTO secrets (name, backend, ref_path, description, id)
SELECT plugin_id || '.' || key, 'inline', '', 'copied from plugin_credentials', uuidv7()
FROM plugin_credentials WHERE true
ON CONFLICT(name) DO NOTHING;
INSERT INTO settings (key, value)
SELECT 'secrets.' || c.plugin_id || '.' || c.key, c.value
FROM plugin_credentials c
JOIN secrets s ON s.name = c.plugin_id || '.' || c.key
WHERE s.description = 'copied from plugin_credentials'
ON CONFLICT(key) DO NOTHING;
