CREATE TABLE mesh_trust_version (
    id      INTEGER PRIMARY KEY CHECK (id = 1),
    version INTEGER NOT NULL
);
INSERT INTO mesh_trust_version (id, version) VALUES (1, 0);
CREATE TRIGGER mesh_trust_registry_insert AFTER INSERT ON mesh_secure_registry BEGIN
    UPDATE mesh_trust_version SET version = version + 1 WHERE id = 1;
END;
CREATE TRIGGER mesh_trust_registry_delete AFTER DELETE ON mesh_secure_registry BEGIN
    UPDATE mesh_trust_version SET version = version + 1 WHERE id = 1;
END;
CREATE TRIGGER mesh_trust_registry_update AFTER UPDATE ON mesh_secure_registry BEGIN
    UPDATE mesh_trust_version SET version = version + 1 WHERE id = 1;
END;
CREATE TRIGGER mesh_trust_policy_insert AFTER INSERT ON mesh_policy BEGIN
    UPDATE mesh_trust_version SET version = version + 1 WHERE id = 1;
END;
CREATE TRIGGER mesh_trust_policy_delete AFTER DELETE ON mesh_policy BEGIN
    UPDATE mesh_trust_version SET version = version + 1 WHERE id = 1;
END;
CREATE TRIGGER mesh_trust_policy_update AFTER UPDATE ON mesh_policy BEGIN
    UPDATE mesh_trust_version SET version = version + 1 WHERE id = 1;
END;
CREATE TRIGGER mesh_trust_self_insert AFTER INSERT ON mesh_self BEGIN
    UPDATE mesh_trust_version SET version = version + 1 WHERE id = 1;
END;
CREATE TRIGGER mesh_trust_self_delete AFTER DELETE ON mesh_self BEGIN
    UPDATE mesh_trust_version SET version = version + 1 WHERE id = 1;
END;
CREATE TRIGGER mesh_trust_self_update AFTER UPDATE ON mesh_self
    WHEN old.secure IS NOT new.secure
      OR old.mesh_id IS NOT new.mesh_id
      OR old.ca_previous_expires_at IS NOT new.ca_previous_expires_at
BEGIN
    UPDATE mesh_trust_version SET version = version + 1 WHERE id = 1;
END;
CREATE TRIGGER mesh_trust_peers_insert AFTER INSERT ON mesh_peers BEGIN
    UPDATE mesh_trust_version SET version = version + 1 WHERE id = 1;
END;
CREATE TRIGGER mesh_trust_peers_delete AFTER DELETE ON mesh_peers BEGIN
    UPDATE mesh_trust_version SET version = version + 1 WHERE id = 1;
END;
CREATE TRIGGER mesh_trust_peers_update AFTER UPDATE ON mesh_peers
    WHEN old.pubkey_fp IS NOT new.pubkey_fp
      OR old.ca_cert_pem IS NOT new.ca_cert_pem
      OR old.departed_at IS NOT new.departed_at
      OR old.identity_pinned_at IS NOT new.identity_pinned_at
      OR old.bound_envelopes IS NOT new.bound_envelopes
BEGIN
    UPDATE mesh_trust_version SET version = version + 1 WHERE id = 1;
END;
