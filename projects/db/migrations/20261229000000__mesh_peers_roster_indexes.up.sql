CREATE INDEX IF NOT EXISTS idx_mesh_peers_bound_envelopes ON mesh_peers(bound_envelopes, departed_at);
CREATE INDEX IF NOT EXISTS idx_mesh_peers_last_seen ON mesh_peers(last_seen_at DESC, peer_id);
