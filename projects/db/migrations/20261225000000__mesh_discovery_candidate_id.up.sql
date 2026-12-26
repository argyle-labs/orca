CREATE TABLE mesh_discovery_rebuilt (
    pubkey_fp     TEXT PRIMARY KEY,
    candidate_id  TEXT NOT NULL,
    candidate_minted_at INTEGER NOT NULL DEFAULT (CAST(strftime('%s', 'now') AS INTEGER)),
    peer_id       TEXT,
    hostname      TEXT NOT NULL,
    addr          TEXT NOT NULL,
    port          INTEGER NOT NULL,
    state         TEXT NOT NULL,
    can_invite    INTEGER NOT NULL DEFAULT 0,
    first_seen_at INTEGER NOT NULL,
    last_seen_at  INTEGER NOT NULL
);
INSERT INTO mesh_discovery_rebuilt
    (pubkey_fp, candidate_id, candidate_minted_at, peer_id, hostname, addr, port, state, can_invite, first_seen_at, last_seen_at)
SELECT pubkey_fp,
       COALESCE(
           (SELECT uuid FROM claim_identity
             WHERE provider = 'mesh' AND provider_instance = 'local' AND kind = 'candidate'
               AND native_id = mesh_discovery.pubkey_fp),
           uuidv7()),
       COALESCE(
           (SELECT minted_at FROM claim_identity
             WHERE provider = 'mesh' AND provider_instance = 'local' AND kind = 'candidate'
               AND native_id = mesh_discovery.pubkey_fp),
           CAST(strftime('%s', 'now') AS INTEGER)),
       peer_id, hostname, addr, port, state, can_invite, first_seen_at, last_seen_at
FROM mesh_discovery;
DROP TABLE mesh_discovery;
ALTER TABLE mesh_discovery_rebuilt RENAME TO mesh_discovery;
CREATE UNIQUE INDEX idx_mesh_discovery_candidate_id ON mesh_discovery(candidate_id);
DELETE FROM claim_identity WHERE provider = 'mesh' AND provider_instance = 'local' AND kind = 'candidate';
