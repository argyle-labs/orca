-- orca:tolerate-missing-table
--
-- `mounts.host` names the owning system by id. `mounts` is a schema fragment
-- that may not exist yet; then the first statement fails with `no such table`
-- before anything runs, and there is nothing to repair.
--
-- Recovery, first source wins: the id itself (case, whitespace); the peer-id
-- rewrite 20261007000000 recorded; a hostname that exactly one system in the
-- roster carries. A placement carries no trust, so a unique hostname is enough
-- here. A placement whose host stays unknown can never be materialized (each
-- host converges only rows naming its own id) and is dropped.

CREATE TEMP TABLE mounts_host_map AS
    SELECT DISTINCT host AS old, CAST(NULL AS TEXT) AS new FROM mounts
     WHERE orca_id(host) IS NOT host;

UPDATE mounts_host_map SET new = orca_id(old);

UPDATE mounts_host_map SET new = (
    SELECT l.new FROM legacy_system_id_map l WHERE l.old = mounts_host_map.old)
 WHERE new IS NULL;

UPDATE mounts_host_map SET new = (
    SELECT max(orca_id(p.peer_id)) FROM mesh_peers p
     WHERE p.departed_at IS NULL AND lower(p.peer_hostname) = lower(trim(mounts_host_map.old))
       AND orca_id(p.peer_id) IS NOT NULL
    HAVING count(DISTINCT orca_id(p.peer_id)) = 1)
 WHERE new IS NULL;

SELECT count(orca_log_id_repair('mounts', 'host', m.old, m.new))
  FROM mounts t JOIN mounts_host_map m ON t.host = m.old;

-- A rewrite that collides with an existing `(host, name)` is a duplicate of a
-- placement already under the right id, so it goes with the unrecoverable.
UPDATE OR IGNORE mounts
   SET host = (SELECT new FROM mounts_host_map WHERE old = mounts.host)
 WHERE host IN (SELECT old FROM mounts_host_map WHERE new IS NOT NULL);

DELETE FROM mounts WHERE host IN (SELECT old FROM mounts_host_map);

DROP TABLE mounts_host_map;
