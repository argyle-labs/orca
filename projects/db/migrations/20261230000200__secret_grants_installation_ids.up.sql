UPDATE secret_grants
SET holder = (SELECT uuidv7 FROM plugins WHERE plugins.id = secret_grants.holder)
WHERE holder IN (SELECT id FROM plugins WHERE uuidv7 IS NOT NULL);
