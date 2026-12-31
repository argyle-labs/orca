INSERT INTO model_secrets (model, secret) SELECT m.id, 'model.' || m.id || '.api_key' FROM models m JOIN settings s ON s.key = 'secrets.model.' || m.id || '.api_key' ON CONFLICT DO NOTHING;
