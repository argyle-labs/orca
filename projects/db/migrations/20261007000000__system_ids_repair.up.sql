-- Every stored system id must be one `utils::id::Id` accepts, in its canonical
-- form, or no verb can name it. A non-canonical id is rewritten to the system's
-- UUID together with every reference to it; one whose UUID cannot be recovered
-- is dropped. Recovery never goes by hostname: a hostname is not an identity,
-- and merging on one could grant a stranger the old row's trust.
--
-- Rows are copied under the new id and the old ones deleted, never updated in
-- place, so the mesh_peers foreign keys hold at every step.
--
-- `legacy_system_id_map` outlives this migration: 20261007000001 reads it and
-- 20261007000002 drops it.

CREATE TABLE legacy_system_id_map (old TEXT PRIMARY KEY, new TEXT);

INSERT OR IGNORE INTO legacy_system_id_map (old)
    SELECT peer_id FROM mesh_peers
     WHERE peer_id IS NOT NULL AND orca_id(peer_id) IS NOT peer_id
    UNION SELECT peer_id FROM mesh_trust
     WHERE peer_id IS NOT NULL AND orca_id(peer_id) IS NOT peer_id
    UNION SELECT peer_id FROM mesh_peer_addresses
     WHERE peer_id IS NOT NULL AND orca_id(peer_id) IS NOT peer_id
    UNION SELECT peer_id FROM mesh_discovery
     WHERE peer_id IS NOT NULL AND orca_id(peer_id) IS NOT peer_id
    UNION SELECT inviter_peer_id FROM mesh_pending_offers
     WHERE inviter_peer_id IS NOT NULL AND orca_id(inviter_peer_id) IS NOT inviter_peer_id
    UNION SELECT key_val FROM replication_ops
     WHERE entity = 'mesh_peers' AND orca_id(key_val) IS NOT key_val;

-- Recovery, first source wins: the id itself (case, whitespace); the same
-- peer key under a valid id in mesh_peers, then in the discovery roster.
UPDATE legacy_system_id_map SET new = orca_id(old);

UPDATE legacy_system_id_map SET new = (
    SELECT orca_id(other.peer_id)
      FROM mesh_peers self JOIN mesh_peers other ON other.pubkey_fp = self.pubkey_fp
     WHERE self.peer_id = legacy_system_id_map.old
       AND self.pubkey_fp <> '' AND orca_id(other.peer_id) IS NOT NULL
     ORDER BY other.last_seen_at DESC LIMIT 1)
 WHERE new IS NULL;

UPDATE legacy_system_id_map SET new = (
    SELECT orca_id(d.peer_id)
      FROM mesh_peers p JOIN mesh_discovery d ON d.pubkey_fp = p.pubkey_fp
     WHERE p.peer_id = legacy_system_id_map.old
       AND p.pubkey_fp <> '' AND orca_id(d.peer_id) IS NOT NULL
     ORDER BY d.last_seen_at DESC LIMIT 1)
 WHERE new IS NULL;

UPDATE legacy_system_id_map SET new = (
    SELECT orca_id(p.peer_id)
      FROM mesh_discovery d JOIN mesh_peers p ON p.pubkey_fp = d.pubkey_fp
     WHERE d.peer_id = legacy_system_id_map.old AND orca_id(p.peer_id) IS NOT NULL
     ORDER BY p.last_seen_at DESC LIMIT 1)
 WHERE new IS NULL;

UPDATE legacy_system_id_map SET new = (
    SELECT orca_id(p.peer_id)
      FROM mesh_pending_offers o JOIN mesh_peers p ON p.pubkey_fp = o.peer_pubkey_fp
     WHERE o.inviter_peer_id = legacy_system_id_map.old AND orca_id(p.peer_id) IS NOT NULL
     ORDER BY p.last_seen_at DESC LIMIT 1)
 WHERE new IS NULL;

-- mesh_peers. Where the recovered id already has a row, that row is the live
-- identity and wins; among several legacy rows the most recently seen wins.
SELECT count(orca_log_id_repair('mesh_peers', 'peer_id', m.old, m.new))
  FROM mesh_peers p JOIN legacy_system_id_map m ON p.peer_id = m.old;

INSERT OR IGNORE INTO mesh_peers
    (peer_id, peer_hostname, peer_port, pubkey_fp, ca_cert_pem, first_seen_at, last_seen_at, departed_at)
    SELECT m.new, p.peer_hostname, p.peer_port, p.pubkey_fp, p.ca_cert_pem,
           p.first_seen_at, p.last_seen_at, p.departed_at
      FROM mesh_peers p JOIN legacy_system_id_map m ON p.peer_id = m.old
     WHERE m.new IS NOT NULL
     ORDER BY p.last_seen_at DESC;

-- A row with no id at all is recoverable only through its peer key.
SELECT count(orca_log_id_repair('mesh_peers', 'peer_id', NULL, (
    SELECT orca_id(d.peer_id) FROM mesh_discovery d
     WHERE d.pubkey_fp = p.pubkey_fp AND orca_id(d.peer_id) IS NOT NULL
     ORDER BY d.last_seen_at DESC LIMIT 1)))
  FROM mesh_peers p WHERE p.peer_id IS NULL;

INSERT OR IGNORE INTO mesh_peers
    (peer_id, peer_hostname, peer_port, pubkey_fp, ca_cert_pem, first_seen_at, last_seen_at, departed_at)
    SELECT (SELECT orca_id(d.peer_id) FROM mesh_discovery d
             WHERE d.pubkey_fp = p.pubkey_fp AND orca_id(d.peer_id) IS NOT NULL
             ORDER BY d.last_seen_at DESC LIMIT 1) AS recovered,
           p.peer_hostname, p.peer_port, p.pubkey_fp, p.ca_cert_pem,
           p.first_seen_at, p.last_seen_at, p.departed_at
      FROM mesh_peers p
     WHERE p.peer_id IS NULL AND recovered IS NOT NULL
     ORDER BY p.last_seen_at DESC;

-- Children follow their parent; a child whose parent did not survive goes.
SELECT count(orca_log_id_repair('mesh_trust', 'peer_id', m.old,
        CASE WHEN m.new IN (SELECT peer_id FROM mesh_peers) THEN m.new END))
  FROM mesh_trust t JOIN legacy_system_id_map m ON t.peer_id = m.old;

INSERT OR IGNORE INTO mesh_trust (peer_id, local_secure, peer_secure, set_at)
    SELECT m.new, t.local_secure, t.peer_secure, t.set_at
      FROM mesh_trust t JOIN legacy_system_id_map m ON t.peer_id = m.old
     WHERE m.new IN (SELECT peer_id FROM mesh_peers)
     ORDER BY t.set_at DESC;

SELECT count(orca_log_id_repair('mesh_peer_addresses', 'peer_id', m.old,
        CASE WHEN m.new IN (SELECT peer_id FROM mesh_peers) THEN m.new END))
  FROM mesh_peer_addresses a JOIN legacy_system_id_map m ON a.peer_id = m.old;

-- In place, since a copy would collide on the row's unique `uuidv7`; the new
-- parent already exists, so the foreign key holds.
UPDATE OR IGNORE mesh_peer_addresses
   SET peer_id = (SELECT new FROM legacy_system_id_map WHERE old = mesh_peer_addresses.peer_id)
 WHERE peer_id IN (SELECT old FROM legacy_system_id_map
                    WHERE new IN (SELECT peer_id FROM mesh_peers));

DELETE FROM mesh_trust          WHERE peer_id IN (SELECT old FROM legacy_system_id_map);
DELETE FROM mesh_peer_addresses WHERE peer_id IN (SELECT old FROM legacy_system_id_map);
DELETE FROM mesh_peers          WHERE peer_id IN (SELECT old FROM legacy_system_id_map);
DELETE FROM mesh_peers          WHERE peer_id IS NULL;

-- The discovery row is keyed by its peer key, so an unrecoverable id is
-- cleared to "not yet known" rather than dropping what was discovered.
SELECT count(orca_log_id_repair('mesh_discovery', 'peer_id', m.old, m.new))
  FROM mesh_discovery d JOIN legacy_system_id_map m ON d.peer_id = m.old;

UPDATE mesh_discovery
   SET peer_id = (SELECT new FROM legacy_system_id_map WHERE old = mesh_discovery.peer_id)
 WHERE peer_id IN (SELECT old FROM legacy_system_id_map);

SELECT count(orca_log_id_repair('mesh_pending_offers', 'inviter_peer_id', m.old, m.new))
  FROM mesh_pending_offers o JOIN legacy_system_id_map m ON o.inviter_peer_id = m.old;

DELETE FROM mesh_pending_offers
 WHERE inviter_peer_id IN (SELECT old FROM legacy_system_id_map WHERE new IS NULL);

UPDATE mesh_pending_offers
   SET inviter_peer_id = (SELECT new FROM legacy_system_id_map WHERE old = mesh_pending_offers.inviter_peer_id)
 WHERE inviter_peer_id IN (SELECT old FROM legacy_system_id_map);

-- Forget-tombstones: where both the legacy and the recovered id carry one, the
-- recovered id's own op stands.
SELECT count(orca_log_id_repair('replication_ops', 'key_val', m.old, m.new))
  FROM replication_ops r JOIN legacy_system_id_map m ON r.key_val = m.old
 WHERE r.entity = 'mesh_peers';

UPDATE OR IGNORE replication_ops
   SET key_val = (SELECT new FROM legacy_system_id_map WHERE old = replication_ops.key_val)
 WHERE entity = 'mesh_peers'
   AND key_val IN (SELECT old FROM legacy_system_id_map WHERE new IS NOT NULL);

DELETE FROM replication_ops
 WHERE entity = 'mesh_peers' AND key_val IN (SELECT old FROM legacy_system_id_map);
