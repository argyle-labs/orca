UPDATE secret_grants
SET holder = (SELECT id FROM plugins WHERE plugins.uuidv7 = secret_grants.holder)
WHERE holder IN (SELECT uuidv7 FROM plugins WHERE uuidv7 IS NOT NULL);
