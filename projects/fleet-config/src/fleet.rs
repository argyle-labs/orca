use crate::common::{
    AutoUpdate, CredentialDecl, EndpointDecl, ReleaseChannel, SecretRefDecl, Slug,
};

#[orca_macros::object(eq, rename_all = "snake_case")]
#[orca(deny_unknown)]
pub struct FleetIdentity {
    pub name: Slug,
    pub domain: String,
}

#[orca_macros::object(
    eq,
    rename_all = "snake_case",
    description = "A vault in a secrets source. No `grants` means every system may resolve from it."
)]
#[orca(deny_unknown)]
pub struct Vault {
    pub name: Slug,
    #[orca(optional)]
    pub grants: Option<Vec<String>>,
}

#[orca_macros::object(
    eq,
    rename_all = "snake_case",
    description = "A secrets source: an instance of any plugin implementing the secrets-backend seam."
)]
#[orca(deny_unknown)]
pub struct SecretsSource {
    pub name: Slug,
    pub plugin: Slug,
    #[orca(optional)]
    pub default: Option<bool>,
    #[orca(optional)]
    pub fallback: Option<String>,
    #[orca(optional)]
    pub url: Option<EndpointDecl>,
    #[orca(optional)]
    pub credential: Option<CredentialDecl>,
    pub vaults: Vec<Vault>,
}

#[orca_macros::object(eq, rename_all = "snake_case")]
#[orca(deny_unknown)]
pub struct Secrets {
    pub source: Vec<SecretsSource>,
}

#[orca_macros::object(eq, rename_all = "snake_case")]
#[orca(deny_unknown)]
pub struct ReleaseSigning {
    pub minisign: SecretRefDecl,
}

#[orca_macros::object(
    eq,
    rename_all = "snake_case",
    description = "A release source orca and plugins are fetched from. `kind` names the forge or index plugin that reads it."
)]
#[orca(deny_unknown)]
pub struct FleetReleaseSource {
    pub name: Slug,
    pub kind: Slug,
    pub url: EndpointDecl,
    #[orca(optional)]
    pub org: Option<String>,
    #[orca(optional)]
    pub token: Option<SecretRefDecl>,
    #[orca(optional)]
    pub signing: Option<ReleaseSigning>,
    #[orca(optional)]
    pub trust: Option<String>,
}

#[orca_macros::object(eq, rename_all = "snake_case")]
#[orca(deny_unknown)]
pub struct FleetAutoUpdate {
    pub orca: AutoUpdate,
    pub plugins: AutoUpdate,
    #[orca(optional)]
    pub window: Option<String>,
}

#[orca_macros::object(eq, rename_all = "snake_case")]
#[orca(deny_unknown)]
pub struct SourceOrder {
    pub sources: Vec<String>,
}

#[orca_macros::object(eq, rename_all = "snake_case")]
#[orca(deny_unknown)]
pub struct ReleasePolicy {
    pub channel: ReleaseChannel,
    #[orca(optional)]
    pub auto_update: Option<FleetAutoUpdate>,
    #[orca(default)]
    pub priority: Vec<String>,
    #[orca(optional)]
    pub orca: Option<SourceOrder>,
    #[orca(optional)]
    pub plugins: Option<SourceOrder>,
}

#[orca_macros::object(eq, rename_all = "snake_case")]
#[orca(deny_unknown)]
pub struct FrontDoor {
    pub fqdn: String,
    pub primary: String,
    #[orca(default)]
    pub fallback: Vec<String>,
}

#[orca_macros::object(eq, rename_all = "snake_case")]
#[orca(deny_unknown)]
pub struct RolloutWaves {
    pub waves: Vec<Vec<String>>,
}

#[orca_macros::object(copy, eq, rename_all = "kebab-case")]
pub enum StoreReads {
    Local,
    Linearizable,
}

#[orca_macros::object(
    eq,
    default,
    rename_all = "snake_case",
    description = "The replicated store's membership by system name, how reads are served, and how far a local read may lag."
)]
#[orca(deny_unknown)]
pub struct MeshStore {
    #[orca(default)]
    pub voters: Vec<String>,
    #[orca(default)]
    pub learners: Vec<String>,
    #[orca(default)]
    pub excluded: Vec<String>,
    #[orca(optional)]
    pub reads: Option<StoreReads>,
    #[orca(optional)]
    pub max_lag: Option<String>,
}

#[orca_macros::object(eq, rename_all = "snake_case")]
#[orca(deny_unknown)]
pub struct Mesh {
    #[orca(optional)]
    pub store: Option<MeshStore>,
}

#[orca_macros::object(
    eq,
    rename_all = "snake_case",
    description = "`fleet.toml`: the fleet's domain, secrets sources, release sources, front door, rollout waves and mesh store."
)]
#[orca(deny_unknown)]
pub struct FleetFile {
    pub fleet: FleetIdentity,
    pub secrets: Secrets,
    #[orca(default)]
    pub source: Vec<FleetReleaseSource>,
    pub release: ReleasePolicy,
    #[orca(optional)]
    pub entry: Option<FrontDoor>,
    #[orca(optional)]
    pub rollout: Option<RolloutWaves>,
    #[orca(optional)]
    pub mesh: Option<Mesh>,
}
