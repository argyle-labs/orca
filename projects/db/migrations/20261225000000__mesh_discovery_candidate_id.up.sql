ALTER TABLE mesh_discovery ADD COLUMN candidate_id TEXT;
UPDATE mesh_discovery SET candidate_id = uuidv7() WHERE candidate_id IS NULL;
CREATE UNIQUE INDEX IF NOT EXISTS idx_mesh_discovery_candidate_id ON mesh_discovery(candidate_id);
DELETE FROM claim_identity WHERE provider = 'mesh' AND provider_instance = 'local' AND kind = 'candidate';
