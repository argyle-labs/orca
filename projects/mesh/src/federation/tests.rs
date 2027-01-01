use contract::resource::{ChangeOp, Method};

use super::fill;
use super::invite::Issued;
use super::link::{FEDERATED_ROLE, FederatedIdentity, Link, LinkState, TrustAnchor};
use super::registry::FederationRegistry;
use super::scope::{DEFAULT_SCOPES, GrantScope, parse_scopes};
use super::scope::{Grantable, HomeVerb};
use super::unified::RemoteCache;

fn key(seed: u8) -> pki::BootstrapKey {
    pki::BootstrapKey::from_bytes(&[seed; 32])
}

fn anchor(mesh: &str, seed: u8) -> TrustAnchor {
    TrustAnchor {
        mesh_id: mesh.to_owned(),
        mesh_name: None,
        ca_fp: format!("ca-{mesh}"),
        routes: vec![format!("{mesh}.example:7443")],
        signer_fp: pki::bootstrap_pubkey_fingerprint(&key(seed).verifying_key()),
    }
}

fn pair() -> (Link, Link) {
    let ours = Link::new("link-1".to_owned(), "a".to_owned(), anchor("b", 2));
    let theirs = Link::new("link-1".to_owned(), "b".to_owned(), anchor("a", 1));
    (ours, theirs)
}

fn linked() -> Link {
    let (mut ours, mut theirs) = pair();
    ours.approve(DEFAULT_SCOPES.to_vec(), &key(1)).unwrap();
    theirs.approve(DEFAULT_SCOPES.to_vec(), &key(2)).unwrap();
    ours.accept_inbound(theirs.outbound.clone().unwrap())
        .unwrap();
    ours
}

fn friend() -> FederatedIdentity {
    FederatedIdentity {
        mesh_id: "b".to_owned(),
        user_id: "u1".to_owned(),
    }
}

fn code(err: &anyhow::Error) -> String {
    err.downcast_ref::<contract::OrcaError>()
        .and_then(|e| e.code.clone())
        .map(|c| c.to_string())
        .unwrap_or_default()
}

#[test]
fn a_link_needs_both_sides_to_approve() {
    let (mut ours, mut theirs) = pair();
    assert_eq!(ours.state(), LinkState::AwaitingLocal);
    ours.approve(DEFAULT_SCOPES.to_vec(), &key(1)).unwrap();
    assert_eq!(ours.state(), LinkState::AwaitingRemote);
    assert!(
        ours.authorize(&friend(), "workloads", Method::List)
            .is_err()
    );
    theirs.approve(DEFAULT_SCOPES.to_vec(), &key(2)).unwrap();
    ours.accept_inbound(theirs.outbound.clone().unwrap())
        .unwrap();
    assert_eq!(ours.state(), LinkState::Active);
    assert!(ours.authorize(&friend(), "workloads", Method::List).is_ok());
}

#[test]
fn a_grant_signed_by_another_key_is_refused() {
    let (mut ours, mut theirs) = pair();
    theirs.approve(DEFAULT_SCOPES.to_vec(), &key(9)).unwrap();
    assert!(ours.accept_inbound(theirs.outbound.unwrap()).is_err());
}

#[test]
fn a_revoked_link_fails_immediately() {
    let mut link = linked();
    link.revoke();
    let err = link
        .authorize(&friend(), "workloads", Method::List)
        .unwrap_err();
    assert_eq!(code(&err), "federation.revoked");
    let registry = FederationRegistry::from_links(vec![link]);
    assert!(registry.admitted().is_empty());
}

#[test]
fn an_ungranted_resource_or_verb_is_refused() {
    let link = linked();
    let err = link
        .authorize(&friend(), "shares", Method::List)
        .unwrap_err();
    assert_eq!(code(&err), "federation.not_granted");
    let err = link
        .authorize(&friend(), "workloads", Method::Delete)
        .unwrap_err();
    assert_eq!(code(&err), "federation.not_granted");
}

#[test]
fn sign_in_credentials_and_secrets_can_never_be_granted() {
    for spec in [
        "read:sign_in",
        "read:credentials",
        "read:secrets",
        "call:tier",
        "call:repair",
    ] {
        assert!(GrantScope::parse(spec).is_err(), "{spec}");
        assert!(parse_scopes([spec]).is_err(), "{spec}");
    }
    let err = linked()
        .authorize(&friend(), "secrets", Method::Get)
        .unwrap_err();
    assert_eq!(code(&err), "federation.ungrantable");
}

#[test]
fn the_federated_identity_is_never_admin() {
    let mut link = linked();
    let all = parse_scopes([
        "read:workloads",
        "call:workloads",
        "use:shares",
        "call:systems",
    ])
    .unwrap();
    link.approve(all, &key(1)).unwrap();
    let caller = link
        .authorize(&friend(), "workloads", Method::Patch)
        .unwrap();
    assert_eq!(caller.role, FEDERATED_ROLE);
    assert_eq!(caller.user_id, "mesh:b/user:u1");
    assert!(!caller.satisfies("admin"));
    assert!(!caller.satisfies("super-admin"));
}

#[test]
fn a_caller_from_another_mesh_cannot_ride_the_link() {
    let other = FederatedIdentity {
        mesh_id: "c".to_owned(),
        user_id: "u1".to_owned(),
    };
    let err = linked()
        .authorize(&other, "workloads", Method::List)
        .unwrap_err();
    assert_eq!(code(&err), "federation.wrong_mesh");
}

#[test]
fn the_remote_ca_is_trusted_for_its_own_link_only() {
    let mut other = Link::new("link-2".to_owned(), "a".to_owned(), anchor("c", 3));
    other.approve(DEFAULT_SCOPES.to_vec(), &key(1)).unwrap();
    let registry = FederationRegistry::from_links(vec![linked(), other]);
    assert!(registry.admits("link-1", "ca-b"));
    assert!(!registry.admits("link-2", "ca-b"));
    assert!(!registry.admits("link-2", "ca-c"));
    assert_eq!(registry.admitted().len(), 1);
}

#[test]
fn an_invite_is_one_time_and_short_lived() {
    let mut issued = Issued::default();
    let invite = issued.issue(anchor("a", 1), "ca-b".to_owned(), 100);
    let sealed = super::invite::seal(&invite, &key(1)).unwrap();
    assert_eq!(super::invite::open(&sealed, 101).unwrap(), invite);
    assert!(super::invite::open(&sealed, invite.expires_at).is_err());
    issued.redeem(&invite.nonce, "ca-b", 101).unwrap();
    assert!(issued.redeem(&invite.nonce, "ca-b", 102).is_err());
    let late = issued.issue(anchor("a", 1), "ca-b".to_owned(), 100);
    assert_eq!(issued.prune(late.expires_at), [late.nonce]);
}

#[test]
fn a_handshake_from_any_other_ca_is_refused() {
    let mut issued = Issued::default();
    let invite = issued.issue(anchor("a", 1), "ca-b".to_owned(), 100);
    let err = issued.redeem(&invite.nonce, "ca-c", 101).unwrap_err();
    assert_eq!(code(&err), "federation.wrong_anchor");
    issued.redeem(&invite.nonce, "ca-b", 102).unwrap();
}

#[test]
fn a_revoked_invite_cannot_be_redeemed() {
    let mut issued = Issued::default();
    let invite = issued.issue(anchor("a", 1), "ca-b".to_owned(), 100);
    assert!(issued.revoke(&invite.nonce));
    let err = issued.redeem(&invite.nonce, "ca-b", 101).unwrap_err();
    assert_eq!(code(&err), "federation.invite_used");
}

fn change(
    resource: Grantable,
    id: &str,
    op: ChangeOp,
    value: Option<utils::json::ReplicaJson>,
) -> super::unified::FederatedChange {
    super::unified::FederatedChange {
        resource,
        id: id.to_owned(),
        op,
        value,
    }
}

fn cached(cache: &RemoteCache, mesh: &str) -> Vec<String> {
    cache
        .values(Grantable::Workloads, mesh)
        .iter()
        .map(|v| {
            format!(
                "{}@{}",
                v["id"].as_str().unwrap_or_default(),
                v["mesh"].as_str().unwrap_or_default()
            )
        })
        .collect()
}

#[test]
fn the_remote_cache_keeps_each_mesh_apart() {
    let mut cache = RemoteCache::default();
    let row = |id: &str| Some(serde_json::json!({ "id": id }));
    cache.apply(
        "b",
        change(Grantable::Workloads, "w2", ChangeOp::Upsert, row("w2")),
    );
    cache.apply(
        "b",
        change(Grantable::Workloads, "w4", ChangeOp::Upsert, row("w4")),
    );
    cache.apply(
        "c",
        change(Grantable::Workloads, "w3", ChangeOp::Upsert, row("w3")),
    );
    assert_eq!(cached(&cache, "b"), ["w2@b", "w4@b"]);
    assert_eq!(cached(&cache, "c"), ["w3@c"]);
    cache.apply(
        "b",
        change(Grantable::Workloads, "w2", ChangeOp::Delete, None),
    );
    assert_eq!(cached(&cache, "b"), ["w4@b"]);
    cache.forget("b");
    assert!(cached(&cache, "b").is_empty());
    assert_eq!(cached(&cache, "c"), ["w3@c"]);
    cache.apply(
        "c",
        change(Grantable::Workloads, "", ChangeOp::Resync, None),
    );
    assert!(cached(&cache, "c").is_empty());
}

#[test]
fn watches_are_renewed_only_for_granted_reads_on_active_links() {
    let mut link = linked();
    assert_eq!(
        fill::wanted(std::slice::from_ref(&link)).len(),
        DEFAULT_SCOPES.len()
    );
    link.revoke();
    assert!(fill::wanted(&[link]).is_empty());
    assert!(fill::wanted(&[pair().0]).is_empty());
}

#[test]
fn a_home_write_is_refused_without_a_call_grant() {
    let err = super::wire::admit_call(&linked(), "u1", Grantable::Workloads, HomeVerb::Patch)
        .unwrap_err();
    assert_eq!(code(&err), "federation.not_granted");
}

#[test]
fn a_home_write_runs_as_the_federated_identity_when_granted() {
    let mut link = linked();
    let scopes = parse_scopes(["read:workloads", "call:workloads"]).unwrap();
    link.approve(scopes, &key(1)).unwrap();
    let caller =
        super::wire::admit_call(&link, "u1", Grantable::Workloads, HomeVerb::Patch).unwrap();
    assert_eq!(caller.user_id, "mesh:b/user:u1");
    assert_eq!(caller.role, FEDERATED_ROLE);
    assert!(caller.can_mutate);
    link.revoke();
    assert!(super::wire::admit_call(&link, "u1", Grantable::Workloads, HomeVerb::Patch).is_err());
}

#[test]
fn a_resource_without_watch_cannot_be_granted_for_reading() {
    let err = super::scope::ensure_watchable(&parse_scopes(["read:backups"]).unwrap()).unwrap_err();
    assert_eq!(
        err.code.map(|c| c.to_string()).as_deref(),
        Some("federation.unwatched")
    );
    assert!(
        super::scope::ensure_watchable(&parse_scopes(["read:systems", "call:backups"]).unwrap())
            .is_ok()
    );
}

#[test]
fn a_call_grant_on_one_resource_never_reaches_another() {
    let mut link = linked();
    link.approve(parse_scopes(["call:workloads"]).unwrap(), &key(1))
        .unwrap();
    for verb in [HomeVerb::Create, HomeVerb::Patch, HomeVerb::Delete] {
        assert!(super::wire::admit_call(&link, "u1", Grantable::Workloads, verb).is_ok());
        let err = super::wire::admit_call(&link, "u1", Grantable::Systems, verb).unwrap_err();
        assert_eq!(code(&err), "federation.not_granted");
    }
    let err = link
        .authorize(&friend(), "workloads", Method::List)
        .unwrap_err();
    assert_eq!(code(&err), "federation.not_granted");
}

#[test]
fn a_watch_of_an_ungranted_resource_is_refused() {
    let err = fill::serve(&linked(), Grantable::Shares).unwrap_err();
    assert_eq!(code(&err), "federation.not_granted");
}

#[test]
fn the_meshes_writes_require_step_up() {
    use super::resource::{MeshInvite, MeshView};
    use contract::resource::ResourceDecl;
    use plugin_toolkit::tool_registry::resource::{
        CreateTool, DeleteTool, GetTool, PatchTool, SubPostTool,
    };
    for method in [
        Method::Create,
        Method::Patch,
        Method::BulkPatch,
        Method::Delete,
    ] {
        assert!(method.within(MeshView::STEP_UP), "{method:?}");
    }
    assert!(!Method::Get.within(MeshView::STEP_UP));
    const {
        assert!(matches!(
            <CreateTool<MeshView> as contract::OrcaToolDef>::RISK,
            contract::Risk::High
        ));
    };
    const {
        assert!(matches!(
            <PatchTool<MeshView> as contract::OrcaToolDef>::RISK,
            contract::Risk::High
        ));
    };
    const {
        assert!(matches!(
            <DeleteTool<MeshView> as contract::OrcaToolDef>::RISK,
            contract::Risk::High
        ));
    };
    const {
        assert!(matches!(
            <GetTool<MeshView> as contract::OrcaToolDef>::RISK,
            contract::Risk::Low
        ));
    };
    const {
        assert!(matches!(
            <SubPostTool<MeshInvite> as contract::OrcaToolDef>::RISK,
            contract::Risk::High
        ));
    };
}

fn member_pki() -> std::path::PathBuf {
    let pki = contract::config::paths::pki_dir().unwrap();
    if !pki::mesh_server_cert_path(&pki).exists() {
        pki::init_mesh_ca(&pki, "member-a").unwrap();
    }
    pki
}

#[tokio::test]
async fn links_and_grants_persist_and_revoke_together() {
    in_db(async {
        let link = linked();
        super::rows::insert_link(&link).unwrap();
        super::registry::record_grant(&link, true).unwrap();
        super::registry::record_grant(&link, true).unwrap();
        let stored = super::rows::links().unwrap();
        assert_eq!(stored.len(), 1);
        assert!(stored[0].inbound.is_some() && !stored[0].revoked);
        super::rows::revoke(&link.id).unwrap();
        let stored = super::rows::links().unwrap();
        assert!(stored[0].revoked && stored[0].inbound.is_none());
    })
    .await;
}

fn link_row(id: &str) -> super::rows::LinkRow {
    super::rows::sealed_link(
        &member_pki(),
        super::rows::LinkRow {
            id: id.to_owned(),
            local_mesh: "a".to_owned(),
            anchor: serde_json::to_string(&anchor("b", 2)).unwrap(),
            created_at: "2026-12-31T00:00:00Z".to_owned(),
            revoked_at: None,
            updated_at: "2026-12-31T00:00:00Z".to_owned(),
            sealed_by: String::new(),
            sealed_at: "2026-12-31T00:00:00Z".to_owned(),
            seal: String::new(),
        },
    )
    .unwrap()
}

fn grant_row(id: &str) -> super::rows::GrantRow {
    super::rows::sealed_grant(
        &member_pki(),
        super::rows::GrantRow {
            id: id.to_owned(),
            link_id: "link-1".to_owned(),
            inbound: true,
            signed_grant: serde_json::to_string(&linked().inbound.unwrap()).unwrap(),
            revoked_at: None,
            updated_at: "2026-12-31T00:00:00Z".to_owned(),
            sealed_by: String::new(),
            sealed_at: "2026-12-31T00:00:00Z".to_owned(),
            seal: String::new(),
        },
    )
    .unwrap()
}

async fn in_db(test: impl Future<Output = ()>) {
    db::consistent::testing::solo();
    member_pki();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("orca.db");
    db::open_unencrypted(&path).unwrap();
    db::with_db_path(path, test).await;
}

fn refused<R: db::table::TableRow>(row: &R) {
    assert_eq!(
        db::consistent::Consistent::<R>::insert(row).unwrap(),
        db::consistent::WriteOutcome::Rejected
    );
}

#[tokio::test]
async fn a_tampered_link_row_is_refused_at_apply() {
    in_db(async {
        let mut tampered = link_row("tampered");
        tampered.anchor = serde_json::to_string(&anchor("evil", 9)).unwrap();
        let mut unsealed = link_row("unsealed");
        unsealed.seal = String::new();
        refused(&tampered);
        refused(&unsealed);
        db::consistent::Consistent::<super::rows::LinkRow>::insert(&link_row("sealed")).unwrap();
        let ids: Vec<String> = db::consistent::Consistent::<super::rows::LinkRow>::all()
            .unwrap()
            .into_iter()
            .map(|row| row.id)
            .collect();
        assert_eq!(ids, ["sealed"]);
    })
    .await;
}

#[tokio::test]
async fn a_tampered_grant_row_is_refused_at_apply() {
    in_db(async {
        let mut tampered = grant_row("tampered");
        tampered.link_id = "link-2".to_owned();
        let mut flipped = grant_row("flipped");
        flipped.inbound = false;
        refused(&tampered);
        refused(&flipped);
        assert!(
            db::consistent::Consistent::<super::rows::GrantRow>::all()
                .unwrap()
                .is_empty()
        );
    })
    .await;
}

#[tokio::test]
async fn a_resealed_link_or_grant_cannot_change_its_anchor_or_envelope_at_apply() {
    in_db(async {
        let link = link_row("link");
        db::consistent::Consistent::<super::rows::LinkRow>::insert(&link).unwrap();
        let mut moved = link.clone();
        moved.anchor = serde_json::to_string(&anchor("evil", 9)).unwrap();
        let moved = super::rows::sealed_link(&member_pki(), moved).unwrap();
        assert_eq!(
            db::consistent::Consistent::<super::rows::LinkRow>::upsert(&moved).unwrap(),
            db::consistent::WriteOutcome::Rejected
        );
        let grant = grant_row("grant");
        db::consistent::Consistent::<super::rows::GrantRow>::insert(&grant).unwrap();
        let mut swapped = grant;
        swapped.signed_grant = serde_json::to_string(&linked().outbound.unwrap()).unwrap();
        let swapped = super::rows::sealed_grant(&member_pki(), swapped).unwrap();
        assert_eq!(
            db::consistent::Consistent::<super::rows::GrantRow>::upsert(&swapped).unwrap(),
            db::consistent::WriteOutcome::Rejected
        );
        assert_eq!(
            db::consistent::Consistent::<super::rows::LinkRow>::get(&"link").unwrap(),
            Some(link)
        );
    })
    .await;
}
