-- orca:tolerate-missing-table
INSERT INTO secrets (name, backend, ref_path, created_at, updated_at)
SELECT plugin_id || '.credentials.' || key, 'inline', '', updated_at, updated_at
FROM plugin_credentials WHERE true
ON CONFLICT(name) DO NOTHING;
INSERT INTO settings (key, value, updated_at)
SELECT 'secrets.' || plugin_id || '.credentials.' || key, value, updated_at
FROM plugin_credentials WHERE true
ON CONFLICT(key) DO NOTHING;
INSERT INTO settings (key, value, updated_at)
SELECT 'secrets.' || plugin_id || '.credentials.' || key || '#synced', synced_at, updated_at
FROM plugin_credentials WHERE synced_at IS NOT NULL
ON CONFLICT(key) DO NOTHING;
DROP TABLE plugin_credentials;
