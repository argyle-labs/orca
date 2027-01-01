use anyhow::{Context, Result};
use contract::resource::Method;
use contract::{CallerIdentity, OrcaError};

use super::scope::{GrantVerb, Grantable, Scope, allows};

pub const FEDERATED_ROLE: &str = "federated";

#[orca::object(
    eq,
    description = "What one mesh hands another to link: its CA fingerprint, the routes its federation endpoint answers on, and the key that signs its grants."
)]
pub struct TrustAnchor {
    pub mesh_id: String,
    #[orca(optional)]
    pub mesh_name: Option<String>,
    pub ca_fp: String,
    pub routes: Vec<String>,
    pub signer_fp: String,
}

#[orca::object(
    eq,
    description = "The body a mesh signs to grant another mesh scopes on it."
)]
pub struct GrantBody {
    pub link_id: String,
    pub grantor: String,
    pub grantee: String,
    pub scopes: Vec<Scope>,
    pub issued_at: i64,
}

#[orca::object(
    no_schema,
    description = "A grant and the envelope its grantor signed it in."
)]
pub struct SignedGrant {
    pub body: GrantBody,
    pub envelope: pki::SignedEnvelope,
}

impl SignedGrant {
    pub fn sign(body: GrantBody, key: &pki::BootstrapKey) -> Result<Self> {
        let envelope = pki::sign_envelope(key, &body).context("sign federation grant")?;
        Ok(Self { body, envelope })
    }

    pub fn verify(&self, anchor: &TrustAnchor) -> Result<()> {
        let (body, verifying) =
            pki::verify_envelope::<GrantBody>(&self.envelope).context("verify federation grant")?;
        anyhow::ensure!(
            pki::bootstrap_pubkey_fingerprint(&verifying) == anchor.signer_fp,
            "the grant is not signed by mesh `{}`",
            anchor.mesh_id
        );
        anyhow::ensure!(
            body == self.body && body.grantor == anchor.mesh_id,
            "the grant body does not match its signature"
        );
        Ok(())
    }
}

#[orca::object(
    args,
    copy,
    eq,
    default,
    rename_all = "snake_case",
    description = "Where a link stands. `local`: this mesh. `awaiting_local`: an admin here has not approved it. `awaiting_remote`: the other mesh has not approved it. `active`: both sides signed. `revoked`: either side revoked it."
)]
pub enum LinkState {
    Local,
    #[default]
    AwaitingLocal,
    AwaitingRemote,
    Active,
    Revoked,
}

#[derive(Debug, Clone)]
pub struct Link {
    pub id: String,
    pub local_mesh: String,
    pub remote: TrustAnchor,
    pub outbound: Option<SignedGrant>,
    pub inbound: Option<SignedGrant>,
    pub revoked: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FederatedIdentity {
    pub mesh_id: String,
    pub user_id: String,
}

impl std::fmt::Display for FederatedIdentity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "mesh:{}/user:{}", self.mesh_id, self.user_id)
    }
}

impl FederatedIdentity {
    #[must_use]
    pub fn caller(&self, granted: &[Scope]) -> CallerIdentity {
        CallerIdentity {
            user_id: self.to_string(),
            username: self.to_string(),
            role: FEDERATED_ROLE.to_owned(),
            can_mutate: granted.iter().any(|s| s.verb == GrantVerb::Call),
        }
    }
}

fn refused(msg: String, code: &str) -> anyhow::Error {
    OrcaError::forbidden(msg).with_code(code).into()
}

impl Link {
    #[must_use]
    pub const fn new(id: String, local_mesh: String, remote: TrustAnchor) -> Self {
        Self {
            id,
            local_mesh,
            remote,
            outbound: None,
            inbound: None,
            revoked: false,
        }
    }

    #[must_use]
    pub const fn state(&self) -> LinkState {
        match (self.revoked, &self.outbound, &self.inbound) {
            (true, _, _) => LinkState::Revoked,
            (false, None, _) => LinkState::AwaitingLocal,
            (false, Some(_), None) => LinkState::AwaitingRemote,
            (false, Some(_), Some(_)) => LinkState::Active,
        }
    }

    #[must_use]
    pub fn granted(&self) -> &[Scope] {
        self.outbound.as_ref().map_or(&[], |g| &g.body.scopes)
    }

    #[must_use]
    pub fn received(&self) -> &[Scope] {
        self.inbound.as_ref().map_or(&[], |g| &g.body.scopes)
    }

    pub fn approve(&mut self, scopes: Vec<Scope>, key: &pki::BootstrapKey) -> Result<()> {
        anyhow::ensure!(!self.revoked, "link `{}` is revoked", self.id);
        let body = GrantBody {
            link_id: self.id.clone(),
            grantor: self.local_mesh.clone(),
            grantee: self.remote.mesh_id.clone(),
            scopes,
            issued_at: utils::time::now_secs_since_epoch(),
        };
        self.outbound = Some(SignedGrant::sign(body, key)?);
        Ok(())
    }

    pub fn accept_inbound(&mut self, grant: SignedGrant) -> Result<()> {
        anyhow::ensure!(!self.revoked, "link `{}` is revoked", self.id);
        grant.verify(&self.remote)?;
        anyhow::ensure!(
            grant.body.link_id == self.id && grant.body.grantee == self.local_mesh,
            "the grant is for another link"
        );
        self.inbound = Some(grant);
        Ok(())
    }

    pub fn revoke(&mut self) {
        self.revoked = true;
    }

    pub fn authorize(
        &self,
        who: &FederatedIdentity,
        resource: &str,
        method: Method,
    ) -> Result<CallerIdentity> {
        if who.mesh_id != self.remote.mesh_id {
            return Err(refused(
                format!("`{who}` is not from mesh `{}`", self.remote.mesh_id),
                "federation.wrong_mesh",
            ));
        }
        match self.state() {
            LinkState::Active => {}
            LinkState::Revoked => {
                return Err(refused(
                    format!("the link to `{}` is revoked", self.remote.mesh_id),
                    "federation.revoked",
                ));
            }
            LinkState::Local | LinkState::AwaitingLocal | LinkState::AwaitingRemote => {
                return Err(refused(
                    format!(
                        "the link to `{}` is not approved by both meshes",
                        self.remote.mesh_id
                    ),
                    "federation.not_active",
                ));
            }
        }
        let resource = Grantable::parse(resource)?;
        let verb = GrantVerb::for_method(method);
        if !allows(self.granted(), resource, verb) {
            return Err(refused(
                format!(
                    "mesh `{}` is not granted {verb:?} on `{}`",
                    self.remote.mesh_id,
                    resource.as_str()
                ),
                "federation.not_granted",
            ));
        }
        Ok(who.caller(self.granted()))
    }
}
