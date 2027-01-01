use super::*;
use db::table::Table;

const A: &str = "019f0000-0000-7000-8000-00000000000a";
const B: &str = "019f0000-0000-7000-8000-00000000000b";
const C: &str = "019f0000-0000-7000-8000-00000000000c";

fn in_db(f: fn()) {
    let dir = tempfile::tempdir().unwrap();
    db::with_thread_db_path(&dir.path().join("orca.db"), || {
        drop(db::open_default().unwrap());
        f();
    });
}

fn peer(id: &str, addr: &str, fp: Option<&str>) {
    upsert_peer(
        PeerEndpoint {
            peer_id: id,
            hostname: id,
            addr,
            port: 12002,
        },
        fp,
        "",
    )
    .unwrap();
}

fn discovered(fp: &str, hostname: &str, state: &str) {
    upsert_discovery(DiscoveredPeer {
        pubkey_fp: fp,
        peer_id: None,
        hostname,
        addr: "10.0.0.9",
        port: 12002,
        state,
        can_invite: false,
    })
    .unwrap();
}

fn offer<'a>(id: &'a str, direction: &'a str, fp: &'a str, ttl_secs: i64) -> NewPendingOffer<'a> {
    NewPendingOffer {
        offer_id: id,
        direction,
        peer_pubkey_fp: fp,
        peer_hostname: "h",
        peer_addr: "10.0.0.5",
        peer_port: 1,
        code_hash: "",
        mesh_ca_cert_pem: None,
        inviter_peer_id: None,
        mesh_id: None,
        ttl_secs,
        code_plain: None,
        candidate_addrs: &[],
    }
}

#[test]
fn schema_lock_matches_the_declared_tables() {
    db::schema::check_drift(include_str!("../../../../schema.lock")).unwrap();
}

#[test]
fn a_peer_is_refused_unless_its_id_is_a_uuidv7() {
    in_db(|| {
        assert!(
            upsert_peer(
                PeerEndpoint {
                    peer_id: "not-an-id",
                    hostname: "h",
                    addr: "",
                    port: 1,
                },
                None,
                "",
            )
            .is_err()
        );
    });
}

#[test]
fn an_upsert_keeps_the_pinned_key_and_clears_departure() {
    in_db(|| {
        peer(A, "10.0.0.1", Some("fp"));
        mark_peer_departed(A).unwrap();
        assert!(is_peer_departed(A).unwrap());
        peer(A, "10.0.0.1", None);
        assert!(!is_peer_departed(A).unwrap());
        assert_eq!(peer_pubkey_fp_raw(A).unwrap(), Some(Some("fp".into())));
        let listed = list_peers().unwrap();
        assert_eq!(listed[0].peer_addr, "10.0.0.1");
    });
}

#[test]
fn peer_addresses_upsert_by_kind_and_value() {
    in_db(|| {
        peer(A, "", None);
        upsert_peer_address(A, "lan_v4", "192.0.2.6", "autodetect").unwrap();
        upsert_peer_address(A, "tailscale_v4", "100.64.0.1", "autodetect").unwrap();
        upsert_peer_address(A, "lan_v4", "192.0.2.6", "manual").unwrap();
        let routes = peer_addresses(A).unwrap();
        assert_eq!(routes.len(), 2);
        let lan = routes.find_kind("lan_v4").unwrap();
        assert_eq!(lan.source.as_deref(), Some("manual"));
        assert_eq!(roster_addresses().unwrap().len(), 2);
    });
}

#[test]
fn converge_folds_a_duplicate_onto_the_freshest_row_only_for_the_same_key() {
    in_db(|| {
        peer(A, "10.0.0.1", Some("fp"));
        peer(B, "10.0.0.1", Some("fp"));
        peer(C, "10.0.0.1", Some("other"));
        assert_eq!(converge_peer_identity(A, "10.0.0.1").unwrap(), 1);
        let left: Vec<String> = list_peers()
            .unwrap()
            .into_iter()
            .map(|p| p.peer_id)
            .collect();
        assert_eq!(left.len(), 2);
        assert!(left.iter().any(|id| id == C));
        assert_eq!(converge_peer_identity(C, "10.0.0.1").unwrap(), 0);
    });
}

#[test]
fn dedup_collapses_only_rows_sharing_address_and_key() {
    in_db(|| {
        peer(A, "10.0.0.1", Some("fp"));
        peer(B, "10.0.0.1", Some("fp"));
        peer(C, "10.0.0.2", Some("fp"));
        assert_eq!(dedup_same_identity_rows().unwrap(), 1);
        assert_eq!(list_peers().unwrap().len(), 2);
    });
}

#[test]
fn forgetting_a_peer_purges_its_rows_and_tombstones_it() {
    in_db(|| {
        peer(A, "10.0.0.1", None);
        upsert_discovery(DiscoveredPeer {
            pubkey_fp: "pk",
            peer_id: Some(A),
            hostname: "h",
            addr: "10.0.0.1",
            port: 1,
            state: "mesh:x",
            can_invite: false,
        })
        .unwrap();
        assert!(is_active_member(A).unwrap());
        assert_eq!(forget_peer(A).unwrap(), 2);
        assert!(!peer_exists(A).unwrap());
        assert!(is_peer_forgotten(A).unwrap());
        clear_forget_tombstone(A).unwrap();
        assert!(!is_peer_forgotten(A).unwrap());
    });
}

#[test]
fn pins_stick_until_unpinned() {
    in_db(|| {
        peer(A, "10.0.0.1", Some("fp"));
        assert!(!is_peer_identity_pinned(A).unwrap());
        pin_peer_identity(A).unwrap();
        assert!(is_peer_identity_pinned(A).unwrap());
        assert!(unpin_peer_identity(A).unwrap());
        assert!(!unpin_peer_identity(A).unwrap());
        assert_eq!(pinned_pubkey_fp(A).unwrap().as_deref(), Some("fp"));
        mark_peer_departed(A).unwrap();
        assert_eq!(pinned_pubkey_fp(A).unwrap(), None);
        assert!(unmark_peer_departed(A).unwrap());
        assert!(!unmark_peer_departed(A).unwrap());
    });
}

#[test]
fn undialable_ports_are_repaired() {
    in_db(|| {
        upsert_peer(
            PeerEndpoint {
                peer_id: A,
                hostname: "a",
                addr: "",
                port: 50_000,
            },
            None,
            "",
        )
        .unwrap();
        peer(B, "", None);
        assert_eq!(repair_undialable_peer_ports(12002).unwrap(), 1);
        assert_eq!(dialable_port(0, 7), 7);
        assert_eq!(dialable_port(EPHEMERAL_PORT_FLOOR, 7), 7);
    });
}

#[test]
fn discovery_keeps_one_row_per_hostname_and_its_candidate_id() {
    in_db(|| {
        discovered("old", "h", "unclaimed");
        discovered("new", "h", "unclaimed");
        let rows = list_discovery().unwrap();
        assert_eq!(rows.len(), 1);
        let candidate = rows[0].candidate_id.clone();
        discovered("new", "h", "mesh:x");
        assert_eq!(list_discovery().unwrap()[0].candidate_id, candidate);
        assert!(list_unclaimed_discovery().unwrap().is_empty());
        evict_stale_self("h", "other").unwrap();
        assert!(list_discovery().unwrap().is_empty());
    });
}

#[test]
fn a_changed_advert_is_unverified_again() {
    in_db(|| {
        discovered("pk", "h", "mesh:m1");
        let advert = DiscoveredAdvert {
            mesh_id: Some("m1"),
            mesh_fp: Some("fp1"),
            state: Some("mesh:m1"),
            ..DiscoveredAdvert::default()
        };
        set_discovery_advert("pk", advert).unwrap();
        mark_discovery_verified("pk").unwrap();
        set_discovery_advert("pk", advert).unwrap();
        assert!(discovery_verified("pk").unwrap());
        set_discovery_advert("pk", DiscoveredAdvert::default()).unwrap();
        assert!(!discovery_verified("pk").unwrap());
        assert_eq!(list_neighbour_rows().unwrap()[0].mesh_id, None);
    });
}

#[test]
fn a_foreign_mesh_is_one_record_per_id_and_fingerprint() {
    in_db(|| {
        let seen = |fp, name, verified| SeenForeignMesh {
            mesh_id: "m1",
            mesh_fp: fp,
            mesh_name: name,
            verified,
        };
        upsert_foreign_mesh(seen("fp1", Some("home"), true)).unwrap();
        upsert_foreign_mesh(seen("fp1", Some("spoofed"), false)).unwrap();
        upsert_foreign_mesh(seen("fp2", None, false)).unwrap();
        let rows = list_foreign_meshes().unwrap();
        assert_eq!(rows.len(), 2);
        let first = rows.iter().find(|r| r.mesh_fp == "fp1").unwrap();
        assert_eq!(first.mesh_name.as_deref(), Some("home"));
        assert!(first.verified);
    });
}

#[test]
fn offers_are_found_by_code_direction_and_expiry() {
    in_db(|| {
        let code_hash = hash_code("code");
        insert_pending_offer(NewPendingOffer {
            code_hash: &code_hash,
            ..offer("in-1", "in", "fp", 300)
        })
        .unwrap();
        insert_pending_offer(NewPendingOffer {
            code_hash: &code_hash,
            ..offer("in-old", "out", "fp", -10)
        })
        .unwrap();
        insert_pending_offer(offer("out-1", "out", "fp", 300)).unwrap();
        assert_eq!(
            find_pending_offer_by_code("code")
                .unwrap()
                .unwrap()
                .offer_id,
            "in-1"
        );
        assert!(
            find_outbound_offer_by_code_and_fp("code", "fp")
                .unwrap()
                .is_none()
        );
        assert_eq!(list_pending_offers("out").unwrap().len(), 1);
        assert!(has_open_outbound_offer("fp").unwrap());
        assert_eq!(delete_outbound_offers_by_fp("fp").unwrap(), 2);
        assert!(!has_open_outbound_offer("fp").unwrap());
        delete_pending_offer("in-1").unwrap();
        assert!(
            find_pending_offer_by_code_any_expiry("code")
                .unwrap()
                .is_none()
        );
    });
}

#[test]
fn a_join_token_is_single_use_and_bounds_the_join_window() {
    in_db(|| {
        assert_eq!(join_window_closes_at().unwrap(), None);
        let expires = insert_join_token("tok", 300).unwrap();
        assert_eq!(join_window_closes_at().unwrap(), Some(expires));
        assert!(!consume_join_token("forged").unwrap());
        assert!(consume_join_token("tok").unwrap());
        assert!(!consume_join_token("tok").unwrap());
        insert_join_token("late", -1).unwrap();
        assert!(!consume_join_token("late").unwrap());
    });
}

fn nonce(sender: &str, expires_at: i64, now: i64) -> anyhow::Result<bool> {
    record_mesh_nonce(
        MeshNonce {
            method: MESH_EXEC_NONCE_METHOD,
            sender,
            nonce: &utils::id::new(),
            expires_at,
        },
        now,
    )
}

#[test]
fn a_mesh_nonce_is_single_use_within_its_window() {
    in_db(|| {
        let id = utils::id::new();
        let record = MeshNonce {
            method: MESH_PROMOTE_NONCE_METHOD,
            sender: A,
            nonce: &id,
            expires_at: 1_000,
        };
        assert!(record_mesh_nonce(record, 900).unwrap());
        assert!(!record_mesh_nonce(record, 900).unwrap());
        assert!(consumed_promotion_from(A, &id).unwrap());
        assert!(!consumed_promotion_from(B, &id).unwrap());
        assert!(nonce(A, 100_000, 0).is_err());
        assert!(
            record_mesh_nonce(
                MeshNonce {
                    nonce: "not-a-uuid",
                    ..record
                },
                900
            )
            .is_err()
        );
    });
}

#[test]
fn expired_nonces_are_pruned_after_the_skew_margin() {
    in_db(|| {
        assert!(nonce(A, 1_000, 900).unwrap());
        assert!(nonce(A, 2_000, 1_000 + MESH_NONCE_PRUNE_MARGIN_SECS + 1).unwrap());
        let left = Table::<SeenNonceRecord>::all().unwrap();
        assert_eq!(left.len(), 1);
        let all = Table::<NonceCountRecord>::get("all").unwrap().unwrap();
        assert_eq!(all.n, 1);
    });
}

fn grant(nonce: &str, issued_at: i64) -> NewPromotionGrant<'_> {
    NewPromotionGrant {
        issuer: A,
        nonce,
        issued_at,
        expires_at: issued_at + 600,
    }
}

#[test]
fn promotion_is_refused_within_a_grant_lifetime_of_demotion() {
    in_db(|| {
        set_secure(false).unwrap();
        let now = utils::time::now_secs_since_epoch();
        assert!(consume_promotion_grant(grant(&utils::id::new(), now - 10), now).is_err());
        assert!(!get_secure().unwrap());
        let later = now + 700;
        let id = utils::id::new();
        consume_promotion_grant(grant(&id, later), later).unwrap();
        assert!(get_secure().unwrap());
        assert!(consume_promotion_grant(grant(&id, later), later).is_err());
    });
}

#[test]
fn mesh_self_keeps_each_field_across_writes() {
    in_db(|| {
        set_mesh_id("m1").unwrap();
        set_secure(true).unwrap();
        set_ca_previous_expires_at(Some(5)).unwrap();
        assert_eq!(get_mesh_id().unwrap().as_deref(), Some("m1"));
        assert!(get_secure().unwrap());
        assert_eq!(get_ca_previous_expires_at().unwrap(), Some(5));
        wipe_mesh_membership().unwrap();
        assert_eq!(get_mesh_id().unwrap(), None);
    });
}

#[test]
fn bound_envelope_support_is_sticky_and_listed() {
    in_db(|| {
        peer(A, "", None);
        peer(B, "", None);
        mark_bound_envelopes(A).unwrap();
        assert!(advertises_bound_envelopes(A).unwrap());
        assert_eq!(
            members_without_bound_envelopes().unwrap(),
            vec![B.to_owned()]
        );
    });
}

#[test]
fn every_roster_write_advances_the_roster_generation() {
    in_db(|| {
        let before = roster_generation();
        peer(A, "", None);
        assert!(roster_generation() > before);
    });
}

#[test]
fn revocations_are_pruned_after_the_leaf_would_have_expired() {
    in_db(|| {
        let entry = |id: &str, expires_at| RevocationEntry {
            id: id.to_owned(),
            serial: Some("0a".to_owned()),
            subject: None,
            identity_fp: None,
            issued_before: 1,
            expires_at,
            signer_id: "holder".to_owned(),
            ca_fp: "fp".to_owned(),
            revoked_at: "2026-12-31T00:00:00Z".to_owned(),
            signature: "sig".to_owned(),
        };
        insert_revocation(&entry("old", 100)).unwrap();
        insert_revocation(&entry("live", 300)).unwrap();
        assert!(insert_revocation(&entry("live", 900)).is_err());
        assert_eq!(prune_revocations(200).unwrap(), 1);
        assert_eq!(revocation_entries().unwrap(), vec![entry("live", 300)]);
    });
}

#[test]
fn legacy_ids_are_listed_per_table() {
    in_db(|| {
        assert!(list_legacy_id_rows().unwrap().is_empty());
    });
}

#[test]
fn a_wipe_that_fails_part_way_deletes_nothing() {
    in_db(|| {
        peer(A, "", None);
        discovered("pk", "h", "unclaimed");
        set_secure(true).unwrap();
        db::open_default()
            .unwrap()
            .execute_batch(
                "CREATE TRIGGER refuse_discovery_delete BEFORE DELETE ON mesh_discovery
                 BEGIN SELECT RAISE(ABORT, 'refused'); END",
            )
            .unwrap();
        assert!(wipe_mesh_membership().is_err());
        assert!(peer_exists(A).unwrap());
        assert_eq!(list_discovery().unwrap().len(), 1);
        assert!(get_secure().unwrap());
    });
}
