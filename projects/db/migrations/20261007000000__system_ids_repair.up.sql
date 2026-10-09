-- Every stored system id must be one `utils::id::Id` accepts, in its canonical
-- form, or no verb can name it. A non-canonical id is rewritten to the system's
-- UUID together with every reference to it; one whose UUID cannot be recovered
-- is dropped, logged, and given a delete marker so peers do not gossip it back.
--
-- A peer's UUID is recovered only from mTLS-backed state: the id's own spelling,
-- or the one valid mesh_peers id pinned to the same peer key. Never from mDNS
-- discovery (unauthenticated) or a hostname, either of which could graft the
-- old row's trust onto a different system. A key carried by several ids (a
-- cloned template) names none of them.
--
-- One transaction, so an interrupted run leaves nothing half-done; idempotent,
-- so a run that committed but was not recorded is safe to repeat. Rows are
-- copied under the new id and the old ones deleted, never updated in place,
-- so the mesh_peers foreign keys hold at every step.
--
-- `system_id_aliases` (old -> recovered id, NULL when none) is kept: mounts
-- repair and replication merges resolve legacy ids through it.

BEGIN;

CREATE TABLE IF NOT EXISTS system_id_aliases (old TEXT PRIMARY KEY, new TEXT);

DROP TABLE IF EXISTS temp.peer_id_map;
CREATE TEMP TABLE peer_id_map (old TEXT PRIMARY KEY, new TEXT);

INSERT OR IGNORE INTO peer_id_map (old)
    SELECT peer_id FROM mesh_peers
     WHERE peer_id IS NOT NULL AND orca_id(peer_id) IS NOT peer_id
    UNION SELECT peer_id FROM mesh_trust
     WHERE peer_id IS NOT NULL AND orca_id(peer_id) IS NOT peer_id
    UNION SELECT peer_id FROM mesh_peer_addresses
     WHERE peer_id IS NOT NULL AND orca_id(peer_id) IS NOT peer_id
    UNION SELECT key_val FROM replication_ops
     WHERE entity = 'mesh_peers' AND orca_id(key_val) IS NOT key_val;

UPDATE peer_id_map SET new = orca_id_recover(old);

UPDATE peer_id_map SET new = (
    SELECT min(orca_id_recover(o.peer_id))
      FROM mesh_peers s JOIN mesh_peers o ON o.pubkey_fp = s.pubkey_fp
     WHERE s.peer_id = peer_id_map.old AND s.pubkey_fp <> ''
       AND orca_id_recover(o.peer_id) IS NOT NULL
    HAVING count(DISTINCT orca_id_recover(o.peer_id)) = 1)
 WHERE new IS NULL;

-- A row with no id at all, by the same peer-key rule.
DROP TABLE IF EXISTS temp.null_peer_map;
CREATE TEMP TABLE null_peer_map AS
    SELECT p.rowid AS rid, (
        SELECT min(orca_id_recover(o.peer_id)) FROM mesh_peers o
         WHERE o.pubkey_fp = p.pubkey_fp AND orca_id_recover(o.peer_id) IS NOT NULL
        HAVING count(DISTINCT orca_id_recover(o.peer_id)) = 1) AS new
      FROM mesh_peers p
     WHERE p.peer_id IS NULL AND p.pubkey_fp <> '';

-- mesh_peers. Where the recovered id already has a row, that row is the live
-- identity and wins; among several legacy rows the most recently seen wins.
SELECT count(orca_log_id_repair('mesh_peers', 'peer_id', m.old, m.new))
  FROM mesh_peers p JOIN peer_id_map m ON p.peer_id = m.old;
SELECT count(orca_log_id_repair('mesh_peers', 'peer_id', NULL, n.new))
  FROM mesh_peers p LEFT JOIN null_peer_map n ON n.rid = p.rowid
 WHERE p.peer_id IS NULL;

INSERT OR IGNORE INTO mesh_peers
    (peer_id, peer_hostname, peer_port, pubkey_fp, ca_cert_pem, first_seen_at, last_seen_at, departed_at)
    SELECT m.new, p.peer_hostname, p.peer_port, p.pubkey_fp, p.ca_cert_pem,
           p.first_seen_at, p.last_seen_at, p.departed_at
      FROM mesh_peers p JOIN peer_id_map m ON p.peer_id = m.old
     WHERE m.new IS NOT NULL
    UNION ALL
    SELECT n.new, p.peer_hostname, p.peer_port, p.pubkey_fp, p.ca_cert_pem,
           p.first_seen_at, p.last_seen_at, p.departed_at
      FROM mesh_peers p JOIN null_peer_map n ON n.rid = p.rowid
     WHERE n.new IS NOT NULL
     ORDER BY 7 DESC;

-- Children follow their parent; a child whose parent did not survive goes.
SELECT count(orca_log_id_repair('mesh_trust', 'peer_id', m.old,
        CASE WHEN m.new IN (SELECT peer_id FROM mesh_peers) THEN m.new END))
  FROM mesh_trust t JOIN peer_id_map m ON t.peer_id = m.old;

INSERT OR IGNORE INTO mesh_trust (peer_id, local_secure, peer_secure, set_at)
    SELECT m.new, t.local_secure, t.peer_secure, t.set_at
      FROM mesh_trust t JOIN peer_id_map m ON t.peer_id = m.old
     WHERE m.new IN (SELECT peer_id FROM mesh_peers)
     ORDER BY t.set_at DESC;

SELECT count(orca_log_id_repair('mesh_peer_addresses', 'peer_id', m.old,
        CASE WHEN m.new IN (SELECT peer_id FROM mesh_peers) THEN m.new END))
  FROM mesh_peer_addresses a JOIN peer_id_map m ON a.peer_id = m.old;

-- In place, since a copy would collide on the row's unique `uuidv7`; the new
-- parent already exists, so the foreign key holds.
UPDATE OR IGNORE mesh_peer_addresses
   SET peer_id = (SELECT new FROM peer_id_map WHERE old = mesh_peer_addresses.peer_id)
 WHERE peer_id IN (SELECT old FROM peer_id_map
                    WHERE new IN (SELECT peer_id FROM mesh_peers));

-- Forget-tombstones follow the recovered id; where both ids carry one, the
-- recovered id's own op stands. An unrecoverable key's op is left alone: it is
-- the delete marker of a row already purged.
SELECT count(orca_log_id_repair('replication_ops', 'key_val', m.old, m.new))
  FROM replication_ops r JOIN peer_id_map m ON r.key_val = m.old
 WHERE r.entity = 'mesh_peers';

UPDATE OR IGNORE replication_ops
   SET key_val = (SELECT new FROM peer_id_map WHERE old = replication_ops.key_val)
 WHERE entity = 'mesh_peers'
   AND key_val IN (SELECT old FROM peer_id_map WHERE new IS NOT NULL);

DELETE FROM replication_ops
 WHERE entity = 'mesh_peers'
   AND key_val IN (SELECT old FROM peer_id_map WHERE new IS NOT NULL);

INSERT INTO replication_ops (op_id, entity, key_col, key_val, op, origin, stamp_ms)
    SELECT uuidv7(), 'mesh_peers', 'peer_id', p.peer_id, 'delete', '',
           CAST(strftime('%s', 'now') AS INTEGER) * 1000
      FROM mesh_peers p JOIN peer_id_map m ON p.peer_id = m.old
     WHERE m.new IS NULL AND trim(p.peer_id) <> ''
    ON CONFLICT (entity, key_val) DO UPDATE SET
        op_id = excluded.op_id, key_col = excluded.key_col,
        op = excluded.op, stamp_ms = excluded.stamp_ms;

DELETE FROM mesh_trust          WHERE peer_id IN (SELECT old FROM peer_id_map);
DELETE FROM mesh_peer_addresses WHERE peer_id IN (SELECT old FROM peer_id_map);
DELETE FROM mesh_peers          WHERE peer_id IN (SELECT old FROM peer_id_map);
DELETE FROM mesh_peers          WHERE peer_id IS NULL;

-- Discovery rows are keyed by their peer key and carry no trust, so an id
-- that stays unknown is cleared rather than dropping what was discovered.
DROP TABLE IF EXISTS temp.discovery_map;
CREATE TEMP TABLE discovery_map AS
    SELECT d.pubkey_fp AS fp, d.peer_id AS old, coalesce(
        (SELECT new FROM peer_id_map WHERE old = d.peer_id),
        orca_id_recover(d.peer_id),
        (SELECT min(p.peer_id) FROM mesh_peers p
          WHERE p.pubkey_fp = d.pubkey_fp AND d.pubkey_fp <> ''
         HAVING count(DISTINCT p.peer_id) = 1)) AS new
      FROM mesh_discovery d
     WHERE d.peer_id IS NOT NULL AND orca_id(d.peer_id) IS NOT d.peer_id;

SELECT count(orca_log_id_repair('mesh_discovery', 'peer_id', old, new)) FROM discovery_map;

UPDATE mesh_discovery
   SET peer_id = (SELECT new FROM discovery_map WHERE fp = mesh_discovery.pubkey_fp)
 WHERE pubkey_fp IN (SELECT fp FROM discovery_map);

-- An inbound offer's peer key is the inviter's; an outbound one's is not.
DROP TABLE IF EXISTS temp.offer_map;
CREATE TEMP TABLE offer_map AS
    SELECT o.offer_id, o.inviter_peer_id AS old, coalesce(
        (SELECT new FROM peer_id_map WHERE old = o.inviter_peer_id),
        orca_id_recover(o.inviter_peer_id),
        (SELECT min(p.peer_id) FROM mesh_peers p
          WHERE o.direction = 'in' AND o.peer_pubkey_fp <> ''
            AND p.pubkey_fp = o.peer_pubkey_fp
         HAVING count(DISTINCT p.peer_id) = 1)) AS new
      FROM mesh_pending_offers o
     WHERE o.inviter_peer_id IS NOT NULL
       AND orca_id(o.inviter_peer_id) IS NOT o.inviter_peer_id;

SELECT count(orca_log_id_repair('mesh_pending_offers', 'inviter_peer_id', old, new))
  FROM offer_map;

DELETE FROM mesh_pending_offers
 WHERE offer_id IN (SELECT offer_id FROM offer_map WHERE new IS NULL);

UPDATE mesh_pending_offers
   SET inviter_peer_id = (SELECT new FROM offer_map WHERE offer_id = mesh_pending_offers.offer_id)
 WHERE offer_id IN (SELECT offer_id FROM offer_map);

-- Config rows owned by a repaired peer id follow it, so ownership reconcile
-- does not drop them as replicas of a system the roster no longer carries.
-- A row that would collide with one already under the new id stays as is.
SELECT count(orca_log_id_repair('config_rows', 'host_owner', m.old, m.new))
  FROM config_rows c JOIN peer_id_map m ON c.host_owner = m.old
 WHERE m.new IS NOT NULL
   AND NOT EXISTS (SELECT 1 FROM config_rows k
                    WHERE k.noun = c.noun AND k.name = c.name AND k.host_owner = m.new);

UPDATE OR IGNORE config_rows
   SET host_owner = (SELECT new FROM peer_id_map WHERE old = config_rows.host_owner)
 WHERE host_owner IN (SELECT old FROM peer_id_map WHERE new IS NOT NULL);

INSERT OR REPLACE INTO system_id_aliases (old, new) SELECT old, new FROM peer_id_map;

DROP TABLE temp.peer_id_map;
DROP TABLE temp.null_peer_map;
DROP TABLE temp.discovery_map;
DROP TABLE temp.offer_map;

COMMIT;
