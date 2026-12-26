INSERT OR IGNORE INTO claim_identity (provider, provider_instance, kind, native_id, uuid, minted_at)
SELECT 'mesh', 'local', 'candidate', pubkey_fp, candidate_id, candidate_minted_at
FROM mesh_discovery;
DROP INDEX IF EXISTS idx_mesh_discovery_candidate_id;
ALTER TABLE mesh_discovery DROP COLUMN candidate_minted_at;
ALTER TABLE mesh_discovery DROP COLUMN candidate_id;
