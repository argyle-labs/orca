-- A mesh peer is addressed by its UUID id. A row whose id is anything else
-- (a hostname, a `peer.`-prefixed or truncated id) cannot be named by any verb,
-- so it can neither be probed nor forgotten; drop it. "UUID" matches what
-- `utils::id::Id` accepts: hyphenated in any case, or lowercase bare 32-hex.
CREATE TEMP TABLE legacy_mesh_peer_ids AS
    SELECT peer_id FROM mesh_peers
     WHERE NOT (
        lower(peer_id) GLOB '[0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f]-[0-9a-f][0-9a-f][0-9a-f][0-9a-f]-[0-9a-f][0-9a-f][0-9a-f][0-9a-f]-[0-9a-f][0-9a-f][0-9a-f][0-9a-f]-[0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f]'
        OR peer_id GLOB '[0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f]'
     );

-- Children explicitly: ON DELETE CASCADE only fires with foreign_keys on.
DELETE FROM mesh_trust          WHERE peer_id IN (SELECT peer_id FROM legacy_mesh_peer_ids);
DELETE FROM mesh_peer_addresses WHERE peer_id IN (SELECT peer_id FROM legacy_mesh_peer_ids);
DELETE FROM mesh_peers          WHERE peer_id IN (SELECT peer_id FROM legacy_mesh_peer_ids);

DROP TABLE legacy_mesh_peer_ids;
