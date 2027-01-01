use contract::resource::{ChangeOp, Method};

use super::invite::Issued;
use super::link::{FEDERATED_ROLE, FederatedIdentity, Link, LinkState, TrustAnchor};
use super::registry::Registry;
use super::scope::{DEFAULT_SCOPES, Scope, parse_scopes};
use super::unified::{HomeMesh, MeshFilter, RemoteCache, unify};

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
    let registry = Registry::from_links(vec![link]);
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
        assert!(Scope::parse(spec).is_err(), "{spec}");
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
    let registry = Registry::from_links(vec![linked(), other]);
    assert!(registry.admits("link-1", "ca-b"));
    assert!(!registry.admits("link-2", "ca-b"));
    assert!(!registry.admits("link-2", "ca-c"));
    assert_eq!(registry.admitted().len(), 1);
}

#[test]
fn an_invite_is_one_time_and_short_lived() {
    let mut issued = Issued::default();
    let invite = issued.issue(anchor("a", 1), 100);
    let sealed = super::invite::seal(&invite, &key(1)).unwrap();
    assert_eq!(super::invite::open(&sealed, 101).unwrap(), invite);
    assert!(super::invite::open(&sealed, invite.expires_at).is_err());
    issued.redeem(&invite.nonce, 101).unwrap();
    assert!(issued.redeem(&invite.nonce, 102).is_err());
}

#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
struct Row {
    id: String,
    mesh: String,
}

impl HomeMesh for Row {
    fn home_mesh(&self) -> &str {
        &self.mesh
    }
}

#[test]
fn rows_carry_their_mesh_and_the_mesh_filter_works() {
    let mut cache = RemoteCache::default();
    let resource = super::scope::Grantable::Workloads;
    cache.apply(
        "b",
        resource,
        "w2",
        ChangeOp::Upsert,
        Some(serde_json::json!({ "id": "w2" })),
    );
    cache.apply(
        "c",
        resource,
        "w3",
        ChangeOp::Upsert,
        Some(serde_json::json!({ "id": "w3" })),
    );
    let remote: Vec<Row> = cache.rows(resource, &["b".to_owned()]);
    assert_eq!(
        remote,
        vec![Row {
            id: "w2".to_owned(),
            mesh: "b".to_owned()
        }]
    );
    let local = vec![Row {
        id: "w1".to_owned(),
        mesh: "a".to_owned(),
    }];
    let everything = unify(local.clone(), remote.clone(), &MeshFilter::default());
    assert_eq!(everything.len(), 2);
    let only_b = unify(
        local,
        remote,
        &MeshFilter {
            mesh: Some("b".to_owned()),
        },
    );
    assert_eq!(
        only_b.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
        ["w2"]
    );
    cache.apply("b", resource, "w2", ChangeOp::Delete, None);
    assert!(cache.rows::<Row>(resource, &["b".to_owned()]).is_empty());
}
