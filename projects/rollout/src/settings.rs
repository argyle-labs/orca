use std::collections::BTreeMap;

use anyhow::Result;
use auth::second_factor::SecondFactorPolicy;
use config_source::repo::{self, ConfigRepo, ConfigRepoUpsertArgs};
use contract::api::{Mutation, NoFilter, NoSortKey, Singleton, parse_json};
use contract::channel::Channel;
use contract::plan::{ExecutionPlan, PlannedChange};
use contract::resource::{NoStore, Resource, ResourceDecl};
use contract::roles::RoleName;
use contract::secrets_backend::SecretSource;
use contract::tz::Tz;
use contract::{OrcaError, ToolCtx};
use orca_inventory::workload::{InheritedSettings, InheritedSettingsSource};
use rusqlite::Connection;
use secrets::vault_policy::VaultPolicy;
use system::release_source::{self, ReleaseSource};
use utils::BoxFuture;

const TIMEZONE: &str = "settings.timezone";
const CHANNEL: &str = "settings.channel";
const AUTO_UPDATE: &str = "settings.auto_update";
const LOCAL_ONLY_ROLE: RoleName = RoleName::SuperAdmin;
const SECRET_SETTINGS_ROLE: RoleName = RoleName::Admin;
const SECOND_FACTOR_SETTINGS_ROLE: RoleName = RoleName::SuperAdmin;

fn is_iana_timezone(name: &str) -> bool {
    Tz::parse(name).is_some()
}

#[orca::object(
    description = "The global settings of this mesh, one document. A system or workload can override `timezone` or `channel` on its own record.",
    resource = "settings",
    view(group = Operations, order = 6, label = "Settings", plural = "Settings"),
    singleton,
    verbs(get, patch)
)]
pub struct Settings {
    #[orca(
        optional,
        description = "IANA timezone, e.g. `America/Chicago`; `null` is the system's local time."
    )]
    pub timezone: Option<Tz>,
    pub channel: Channel,
    #[orca(description = "Where releases come from, in the order tried.")]
    pub release_sources: Vec<ReleaseSource>,
    #[orca(description = "Apply updates automatically in each system's maintenance window.")]
    pub auto_update: bool,
    #[orca(
        optional,
        description = "The config repo orca reconciles to; `null` when none is set."
    )]
    pub config_repo: Option<ConfigRepo>,
    #[orca(
        default,
        skip_if = "Vec::is_empty",
        description = "The secrets sources on this system, `inline` first, with what each can do; omitted below `admin`."
    )]
    pub secret_sources: Vec<SecretSource>,
    #[orca(
        default,
        skip_if = "BTreeMap::is_empty",
        description = "Per secrets source, the scope prefixes a ref must match before it is read; each is '/'-separated segments. Omitted below `admin`."
    )]
    pub allowed_refs: BTreeMap<String, Vec<String>>,
    #[orca(
        default,
        skip_if = "BTreeMap::is_empty",
        description = "Per secrets source, the vaults it serves and the tool domains each admits; a source with none serves only its default vault. Omitted below `admin`."
    )]
    pub vault_policies: BTreeMap<String, Vec<VaultPolicy>>,
    #[orca(
        default,
        description = "Comma-separated proxy addresses or CIDR ranges whose `X-Forwarded-For` sign-in believes; empty trusts no proxy. Omitted below `admin`."
    )]
    pub trusted_proxies: String,
    #[orca(default)]
    pub second_factor_policy: SecondFactorPolicy,
    #[orca(
        optional,
        description = "The WebAuthn relying party id, not a public suffix; set with `webauthnOrigin`. `null` works only from a loopback client on a loopback host."
    )]
    pub webauthn_rp_id: Option<String>,
    #[orca(
        optional,
        description = "Comma-separated WebAuthn origins; set with `webauthnRpId`. `null` works only from a loopback client on a loopback host."
    )]
    pub webauthn_origin: Option<String>,
}

#[orca::object(
    args,
    default,
    description = "The settings fields to set; every omitted field is left as it is."
)]
pub struct SettingsChanges {
    #[arg(long)]
    #[orca(optional, description = "IANA timezone, e.g. `America/Chicago`.")]
    pub timezone: Option<String>,
    #[arg(long)]
    #[orca(optional)]
    pub channel: Option<Channel>,
    #[arg(long = "release-source", value_name = "SOURCE")]
    #[orca(
        optional,
        description = "The full ordered list of release sources, each `gitea[=URL]` or `github[=URL]`; replaces the current list."
    )]
    pub release_sources: Option<Vec<ReleaseSource>>,
    #[arg(long)]
    #[orca(optional)]
    pub auto_update: Option<bool>,
    #[arg(long, value_parser = parse_json::<ConfigRepoUpsertArgs>)]
    #[orca(
        optional,
        description = "The config repo to reconcile to. Setting it needs `super-admin` and a caller on this system."
    )]
    pub config_repo: Option<ConfigRepoUpsertArgs>,
    #[arg(long, value_parser = parse_json::<BTreeMap<String, Vec<String>>>)]
    #[orca(
        optional,
        description = "Allowed ref prefixes per secrets source; each source given has its list replaced. Setting it needs `super-admin` and a caller on this system."
    )]
    pub allowed_refs: Option<BTreeMap<String, Vec<String>>>,
    #[arg(long, value_parser = parse_json::<BTreeMap<String, Vec<VaultPolicy>>>)]
    #[orca(
        optional,
        description = "Vault policies per secrets source; each source given has its list replaced. Setting it needs `super-admin` and a caller on this system."
    )]
    pub vault_policies: Option<BTreeMap<String, Vec<VaultPolicy>>>,
    #[arg(long)]
    #[orca(
        optional,
        description = "Proxy addresses or CIDR ranges, comma-separated, each no wider than /8 (IPv4) or /32 (IPv6); replaces the list. Needs `admin`."
    )]
    pub trusted_proxies: Option<String>,
    #[arg(long)]
    #[orca(
        default,
        description = "Allow a trusted proxy outside private, loopback or link-local space."
    )]
    pub allow_public_proxies: bool,
    #[arg(long, value_enum)]
    #[orca(optional, description = "Needs `super-admin`.")]
    pub second_factor_policy: Option<SecondFactorPolicy>,
    #[arg(long)]
    #[orca(
        optional,
        description = "The WebAuthn relying party id; empty clears it. Needs `super-admin`."
    )]
    pub webauthn_rp_id: Option<String>,
    #[arg(long)]
    #[orca(
        optional,
        description = "Comma-separated WebAuthn origins, each https (or http on loopback) under the relying party id; empty clears it. Needs `super-admin`."
    )]
    pub webauthn_origin: Option<String>,
}

inventory::submit! {
    InheritedSettingsSource { load: workload_defaults }
}

fn workload_defaults(ctx: &ToolCtx) -> BoxFuture<'_, Result<InheritedSettings>> {
    Box::pin(async move {
        let settings = Settings::get(Singleton {}, ctx).await?;
        Ok(InheritedSettings {
            channel: settings.channel,
            timezone: settings.timezone,
            auto_update: settings.auto_update,
        })
    })
}

impl Resource for Settings {
    type Item = Self;
    type Filter = NoFilter;
    type SortKey = NoSortKey;
    type Store = NoStore;
    type Key = Singleton;
    type Draft = Singleton;
    type Changes = SettingsChanges;

    fn get(_key: Singleton, ctx: &ToolCtx) -> BoxFuture<'_, Result<Self>> {
        Box::pin(async move {
            let settings = db::pool::Db::process().read_async(|_| load()).await?;
            Ok(settings.for_caller(ctx))
        })
    }

    fn patch(
        _key: Singleton,
        changes: SettingsChanges,
        ctx: &ToolCtx,
    ) -> BoxFuture<'_, Result<Mutation<Self>>> {
        Box::pin(async move {
            validate(&changes)?;
            if changes.trusted_proxies.is_some() && !sees_secret_settings(ctx) {
                return Err(contract::refusal::denied(
                    Self::TOOLS.patch.name,
                    &format!(
                        "setting trusted proxies needs `{}`",
                        SECRET_SETTINGS_ROLE.as_str()
                    ),
                )
                .into());
            }
            if changes.second_factor_policy.is_some()
                && !caller_is(ctx, SECOND_FACTOR_SETTINGS_ROLE)
            {
                return Err(contract::refusal::denied(
                    Self::TOOLS.patch.name,
                    &format!(
                        "setting the second-factor policy needs `{}`",
                        SECOND_FACTOR_SETTINGS_ROLE.as_str()
                    ),
                )
                .into());
            }
            if (changes.webauthn_rp_id.is_some() || changes.webauthn_origin.is_some())
                && !ctx
                    .relay_caller()
                    .is_some_and(|c| contract::roles::satisfies(&c.role, LOCAL_ONLY_ROLE.as_str()))
            {
                return Err(contract::refusal::denied(
                    Self::TOOLS.patch.name,
                    &format!(
                        "setting the WebAuthn relying party needs `{}`",
                        LOCAL_ONLY_ROLE.as_str()
                    ),
                )
                .into());
            }
            if changes.allowed_refs.is_some() {
                authorize_local_super_admin(ctx, "setting allowed refs")?;
            }
            if changes.vault_policies.is_some() {
                authorize_local_super_admin(ctx, "setting vault policies")?;
            }
            let repo = changes
                .config_repo
                .clone()
                .map(|args| {
                    authorize_local_super_admin(ctx, "setting the config repo")
                        .and_then(|()| config_repo(args))
                })
                .transpose()?;
            if ctx.dry_run() {
                let current = db::pool::Db::process().read_async(|_| load()).await?;
                let next = current.clone().with(&changes, repo);
                validate_relying_party(&next)?;
                let plan = ExecutionPlan::generic(
                    Self::TOOLS.patch.name,
                    serde_json::to_value(&changes)?.into(),
                )
                .detailed("settings would change as listed", current.diff(&next));
                return Ok(Mutation::Plan {
                    plan: Box::new(plan),
                });
            }
            let nudge = changes.config_repo.is_some();
            let next = apply(changes, repo, config_source::tools::actor(ctx)).await?;
            if nudge {
                config_source::watcher::nudge();
            }
            Ok(Mutation::Applied {
                value: next.for_caller(ctx),
            })
        })
    }
}

async fn apply(
    changes: SettingsChanges,
    repo: Option<ConfigRepo>,
    actor: String,
) -> Result<Settings> {
    let db = db::pool::Db::process();
    let sources = changes.release_sources.clone();
    let next = db
        .tx_async(move |conn| {
            let next = load()?.with(&changes, repo.clone());
            validate_relying_party(&next)?;
            save(conn, &next, repo.as_ref(), &actor)?;
            Ok(next)
        })
        .await?;
    if let Some(sources) = sources {
        db.write_async(|_| release_source::set(sources)).await?;
    }
    Ok(next)
}

fn validate_relying_party(next: &Settings) -> Result<()> {
    if next.webauthn_rp_id.is_none() && next.webauthn_origin.is_none() {
        return Ok(());
    }
    auth::passkeys::resolve(
        next.webauthn_rp_id.clone(),
        next.webauthn_origin.clone(),
        None,
    )
    .map(drop)
    .map_err(|e| OrcaError::invalid_field("webauthnRpId", e.to_string()))
}

fn validate(changes: &SettingsChanges) -> Result<()> {
    if let Some(timezone) = changes
        .timezone
        .as_deref()
        .filter(|tz| !is_iana_timezone(tz))
    {
        return Err(OrcaError::invalid_field(
            "timezone",
            format!("`{timezone}` is not an IANA timezone"),
        ));
    }
    changes
        .allowed_refs
        .iter()
        .flatten()
        .try_for_each(|(source, entries)| {
            secrets::allowed_refs::validate_backend_name(source)
                .and_then(|()| secrets::allowed_refs::validate(entries))
                .map_err(|problem| {
                    OrcaError::invalid_field(format!("allowedRefs.{source}"), problem.to_string())
                })
        })?;
    changes
        .vault_policies
        .iter()
        .flatten()
        .try_for_each(|(source, _)| {
            secrets::allowed_refs::validate_backend_name(source).map_err(|problem| {
                OrcaError::invalid_field(format!("vaultPolicies.{source}"), problem.to_string())
            })
        })?;
    if let Some(proxies) = &changes.trusted_proxies {
        let parsed = auth::client_addr::TrustedProxies::parse(proxies)
            .map_err(|e| OrcaError::invalid_field("trustedProxies", e.to_string()))?;
        if parsed.covers_public_space() && !changes.allow_public_proxies {
            return Err(OrcaError::invalid_field(
                "trustedProxies",
                "an entry covers public address space; set `allowPublicProxies` to trust it",
            ));
        }
    }
    let Some(sources) = &changes.release_sources else {
        return Ok(());
    };
    if sources.is_empty() {
        return Err(OrcaError::invalid_field(
            "releaseSources",
            "give at least one release source",
        ));
    }
    sources.iter().enumerate().try_for_each(|(index, source)| {
        source.validate().map_err(|problem| {
            OrcaError::invalid_field(format!("releaseSources[{index}]"), problem)
        })
    })
}

fn authorize_local_super_admin(ctx: &ToolCtx, what: &str) -> Result<()> {
    let allowed = ctx
        .relay_caller()
        .is_some_and(|c| contract::roles::satisfies(&c.role, LOCAL_ONLY_ROLE.as_str()));
    if !allowed || !ctx.local_transport() || ctx.relayed() || ctx.peer().is_some() {
        return Err(contract::refusal::denied(
            Settings::TOOLS.patch.name,
            &format!("{what} needs `{}` on this system", LOCAL_ONLY_ROLE.as_str()),
        )
        .into());
    }
    Ok(())
}

fn caller_is(ctx: &ToolCtx, role: RoleName) -> bool {
    ctx.relay_caller()
        .is_some_and(|c| contract::roles::satisfies(&c.role, role.as_str()))
}

fn sees_secret_settings(ctx: &ToolCtx) -> bool {
    caller_is(ctx, SECRET_SETTINGS_ROLE)
}

fn config_repo(args: ConfigRepoUpsertArgs) -> Result<ConfigRepo> {
    ConfigRepo::try_from(args).map_err(|problems| {
        OrcaError::invalid_field(
            "configRepo",
            format!("invalid config repo: {}", problems.join("; ")),
        )
    })
}

impl Settings {
    fn for_caller(mut self, ctx: &ToolCtx) -> Self {
        if sees_secret_settings(ctx) {
            self.secret_sources = secrets::sources()
                .into_iter()
                .map(|(name, capabilities)| SecretSource { name, capabilities })
                .collect();
        } else {
            self.allowed_refs.clear();
            self.vault_policies.clear();
            self.trusted_proxies.clear();
        }
        self
    }

    fn with(mut self, changes: &SettingsChanges, repo: Option<ConfigRepo>) -> Self {
        if let Some(timezone) = changes.timezone.as_deref().and_then(Tz::parse) {
            self.timezone = Some(timezone);
        }
        if let Some(channel) = changes.channel {
            self.channel = channel;
        }
        if let Some(sources) = &changes.release_sources {
            self.release_sources.clone_from(sources);
        }
        if let Some(auto_update) = changes.auto_update {
            self.auto_update = auto_update;
        }
        if repo.is_some() {
            self.config_repo = repo;
        }
        for (source, entries) in changes.allowed_refs.iter().flatten() {
            self.allowed_refs.insert(source.clone(), entries.clone());
        }
        for (source, policies) in changes.vault_policies.iter().flatten() {
            self.vault_policies.insert(source.clone(), policies.clone());
        }
        if let Some(proxies) = &changes.trusted_proxies {
            self.trusted_proxies = normalized_proxies(proxies);
        }
        if let Some(policy) = changes.second_factor_policy {
            self.second_factor_policy = policy;
        }
        if let Some(rp_id) = &changes.webauthn_rp_id {
            self.webauthn_rp_id = Some(rp_id.trim().to_owned()).filter(|v| !v.is_empty());
        }
        if let Some(origin) = &changes.webauthn_origin {
            self.webauthn_origin = Some(normalized_proxies(origin)).filter(|v| !v.is_empty());
        }
        self
    }

    fn diff(&self, next: &Self) -> Vec<PlannedChange> {
        let fields = [
            ("timezone", json(&self.timezone), json(&next.timezone)),
            ("channel", json(&self.channel), json(&next.channel)),
            (
                "releaseSources",
                json(&self.release_sources),
                json(&next.release_sources),
            ),
            (
                "autoUpdate",
                json(&self.auto_update),
                json(&next.auto_update),
            ),
            (
                "configRepo",
                json(&self.config_repo),
                json(&next.config_repo),
            ),
            (
                "allowedRefs",
                json(&self.allowed_refs),
                json(&next.allowed_refs),
            ),
            (
                "vaultPolicies",
                json(&self.vault_policies),
                json(&next.vault_policies),
            ),
            (
                "trustedProxies",
                json(&self.trusted_proxies),
                json(&next.trusted_proxies),
            ),
            (
                "secondFactorPolicy",
                json(&self.second_factor_policy),
                json(&next.second_factor_policy),
            ),
            (
                "webauthnRpId",
                json(&self.webauthn_rp_id),
                json(&next.webauthn_rp_id),
            ),
            (
                "webauthnOrigin",
                json(&self.webauthn_origin),
                json(&next.webauthn_origin),
            ),
        ];
        fields
            .into_iter()
            .filter(|(_, old, new)| old != new)
            .map(|(field, old, new)| {
                PlannedChange::new(format!("settings.{field}"), "set")
                    .with_detail(format!("{old} -> {new}"))
            })
            .collect()
    }
}

fn normalized_proxies(value: &str) -> String {
    value
        .split(',')
        .map(str::trim)
        .filter(|e| !e.is_empty())
        .collect::<Vec<_>>()
        .join(",")
}

fn json<T: serde::Serialize>(value: &T) -> String {
    serde_json::to_string(value).unwrap_or_default()
}

fn stored<T: serde::de::DeserializeOwned>(key: &str) -> Result<Option<T>> {
    settings::get(key)?
        .map(|raw| {
            serde_json::from_str(&raw)
                .map_err(|e| anyhow::anyhow!("the stored setting `{key}` is invalid: {e}"))
        })
        .transpose()
}

fn per_source<T>(load: fn(&str) -> Result<Vec<T>>) -> Result<BTreeMap<String, Vec<T>>> {
    contract::secrets_backend::providers()
        .iter()
        .map(|provider| {
            let source = provider.name().to_owned();
            load(&source).map(|entries| (source, entries))
        })
        .collect()
}

fn load() -> Result<Settings> {
    Ok(Settings {
        timezone: stored::<Option<Tz>>(TIMEZONE)?.flatten(),
        channel: stored(CHANNEL)?.unwrap_or(Channel::Stable),
        release_sources: release_source::configured()?,
        auto_update: stored(AUTO_UPDATE)?.unwrap_or(false),
        config_repo: repo::load()?,
        secret_sources: Vec::new(),
        allowed_refs: per_source(secrets::allowed_refs::load)?,
        vault_policies: per_source(secrets::vault_policy::load)?,
        trusted_proxies: settings::get(auth::client_addr::TRUSTED_PROXIES_SETTING)?
            .unwrap_or_default(),
        second_factor_policy: SecondFactorPolicy::load(),
        webauthn_rp_id: settings::get(auth::passkeys::RP_ID_SETTING)?,
        webauthn_origin: settings::get(auth::passkeys::ORIGIN_SETTING)?,
    })
}

fn save(conn: &Connection, next: &Settings, repo: Option<&ConfigRepo>, actor: &str) -> Result<()> {
    settings::set(TIMEZONE, &json(&next.timezone))?;
    settings::set(CHANNEL, &json(&next.channel))?;
    settings::set(AUTO_UPDATE, &json(&next.auto_update))?;
    next.allowed_refs
        .iter()
        .try_for_each(|(source, entries)| secrets::allowed_refs::store(source, entries))?;
    next.vault_policies
        .iter()
        .try_for_each(|(source, policies)| secrets::vault_policy::store(source, policies))?;
    let old_proxies =
        settings::get(auth::client_addr::TRUSTED_PROXIES_SETTING)?.unwrap_or_default();
    if old_proxies != next.trusted_proxies {
        settings::set(
            auth::client_addr::TRUSTED_PROXIES_SETTING,
            &next.trusted_proxies,
        )?;
        tracing::info!(target: "audit", caller = %actor, old = %old_proxies, new = %next.trusted_proxies, "trusted proxies update");
    }
    let old_policy = SecondFactorPolicy::load();
    if old_policy != next.second_factor_policy {
        settings::set(
            auth::second_factor::POLICY_SETTING,
            &json(&next.second_factor_policy),
        )?;
        tracing::info!(target: "audit", caller = %actor, old = ?old_policy, new = ?next.second_factor_policy, "second-factor policy update");
    }
    for (key, value) in [
        (auth::passkeys::RP_ID_SETTING, &next.webauthn_rp_id),
        (auth::passkeys::ORIGIN_SETTING, &next.webauthn_origin),
    ] {
        match value {
            Some(value) => settings::set(key, value)?,
            None => {
                settings::delete(key)?;
            }
        }
    }
    repo.map_or(Ok(()), |repo| repo::replace(conn, repo, actor))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx(role: Option<&str>, local: bool) -> ToolCtx {
        let config = contract::config::Config::under(std::path::Path::new("/tmp"));
        let mut ctx = ToolCtx::new(std::sync::Arc::new(config));
        ctx.set_verified_caller(role.map(|role| contract::CallerIdentity {
            user_id: "u1".to_owned(),
            username: "u1".to_owned(),
            role: role.to_owned(),
            can_mutate: true,
            tool_domain: None,
        }));
        ctx.set_local_transport(local);
        ctx
    }

    fn field_of(error: &anyhow::Error) -> Option<String> {
        error
            .downcast_ref::<OrcaError>()
            .filter(|e| e.code.as_deref() == Some("args.invalid"))
            .and_then(|e| e.field.clone())
    }

    #[test]
    fn an_unknown_timezone_is_refused_at_its_field() {
        let changes = SettingsChanges {
            timezone: Some("Mars/Olympus".to_owned()),
            ..SettingsChanges::default()
        };
        let error = validate(&changes).unwrap_err();
        assert_eq!(field_of(&error).as_deref(), Some("timezone"));
        let known = SettingsChanges {
            timezone: Some("America/Chicago".to_owned()),
            ..SettingsChanges::default()
        };
        assert!(validate(&known).is_ok());
    }

    #[test]
    fn a_non_http_release_source_is_refused_at_its_index() {
        let changes = SettingsChanges {
            release_sources: Some(vec![
                ReleaseSource::Github("https://api.github.com/repos/o/r".to_owned()),
                ReleaseSource::Gitea("ftp://g.test/api/v1/repos/o/r".to_owned()),
            ]),
            ..SettingsChanges::default()
        };
        let error = validate(&changes).unwrap_err();
        assert_eq!(field_of(&error).as_deref(), Some("releaseSources[1]"));
    }

    #[test]
    fn a_bad_allowed_ref_is_refused_at_its_source() {
        let changes = SettingsChanges {
            allowed_refs: Some(BTreeMap::from([(
                "onepassword".to_owned(),
                vec!["orca//gitea".to_owned()],
            )])),
            ..SettingsChanges::default()
        };
        let error = validate(&changes).unwrap_err();
        assert_eq!(field_of(&error).as_deref(), Some("allowedRefs.onepassword"));
    }

    #[tokio::test]
    async fn allowed_refs_and_vault_policies_are_kept_per_source() {
        let tmp = tempfile::tempdir().expect("tempdir");
        db::with_db_path(tmp.path().join("orca.db"), async {
            let policies = vec![VaultPolicy {
                vault: "orca-media".parse().expect("vault"),
                domains: vec!["media".parse().expect("domain")],
            }];
            let changes = SettingsChanges {
                allowed_refs: Some(BTreeMap::from([(
                    "onepassword".to_owned(),
                    vec!["orca/gitea".to_owned()],
                )])),
                vault_policies: Some(BTreeMap::from([(
                    "onepassword".to_owned(),
                    policies.clone(),
                )])),
                ..SettingsChanges::default()
            };
            apply(changes, None, "a".to_owned()).await.expect("patch");
            let (stored, stored_policies) = db::pool::Db::process()
                .read_async(|_| {
                    Ok((
                        secrets::allowed_refs::load("onepassword")?,
                        secrets::vault_policy::load("onepassword")?,
                    ))
                })
                .await
                .unwrap();
            assert_eq!(stored, vec!["orca/gitea".to_owned()]);
            assert_eq!(stored_policies, policies);
        })
        .await;
    }

    #[tokio::test]
    async fn a_lower_case_stored_timezone_loads_as_its_canonical_zone() {
        let tmp = tempfile::tempdir().expect("tempdir");
        db::with_db_path(tmp.path().join("orca.db"), async {
            let loaded = db::pool::Db::process()
                .write_async(|_| {
                    settings::set(TIMEZONE, "\"america/chicago\"")?;
                    load()
                })
                .await
                .unwrap();
            assert_eq!(loaded.timezone, Some(Tz::AmericaChicago));
        })
        .await;
    }

    fn stocked() -> Settings {
        Settings {
            timezone: None,
            channel: Channel::Stable,
            release_sources: Vec::new(),
            auto_update: false,
            config_repo: None,
            secret_sources: Vec::new(),
            allowed_refs: BTreeMap::from([("onepassword".to_owned(), vec!["orca".to_owned()])]),
            vault_policies: BTreeMap::new(),
            trusted_proxies: String::new(),
            second_factor_policy: SecondFactorPolicy::default(),
            webauthn_rp_id: None,
            webauthn_origin: None,
        }
    }

    #[test]
    fn the_effective_relying_party_is_validated() {
        let with = |rp_id: Option<&str>, origin: Option<&str>| Settings {
            webauthn_rp_id: rp_id.map(str::to_owned),
            webauthn_origin: origin.map(str::to_owned),
            ..stocked()
        };
        assert!(validate_relying_party(&stocked()).is_ok());
        assert!(
            validate_relying_party(&with(
                Some("orca.example.com"),
                Some("https://orca.example.com")
            ))
            .is_ok()
        );
        assert!(validate_relying_party(&with(Some("co.uk"), Some("https://orca.co.uk"))).is_err());
        assert!(validate_relying_party(&with(Some("orca.example.com"), None)).is_err());
        assert!(validate_relying_party(&with(None, Some("https://orca.example.com"))).is_err());
    }

    #[test]
    fn secret_settings_are_omitted_below_admin() {
        for role in [None, Some("read")] {
            let shown = serde_json::to_value(stocked().for_caller(&ctx(role, true))).unwrap();
            assert!(shown.get("allowedRefs").is_none(), "{shown}");
            assert!(shown.get("secretSources").is_none(), "{shown}");
        }
        let shown = stocked().for_caller(&ctx(Some("admin"), true));
        assert_eq!(shown.secret_sources[0].name, "inline");
        assert_eq!(shown.allowed_refs.len(), 1);
    }

    #[test]
    fn the_bundled_database_knows_iana_names_only() {
        assert!(is_iana_timezone("Europe/Oslo"));
        assert!(is_iana_timezone("UTC"));
        assert!(!is_iana_timezone("Mars/Olympus"));
        assert!(!is_iana_timezone("Europe/../Europe/Oslo"));
        assert!(!is_iana_timezone(""));
    }

    #[tokio::test]
    async fn concurrent_patches_to_different_fields_both_survive() {
        let tmp = tempfile::tempdir().expect("tempdir");
        db::with_db_path(tmp.path().join("orca.db"), async {
            let channel = SettingsChanges {
                channel: Some(Channel::Beta),
                ..SettingsChanges::default()
            };
            let auto_update = SettingsChanges {
                auto_update: Some(true),
                ..SettingsChanges::default()
            };
            let (first, second) = tokio::join!(
                apply(channel, None, "a".to_owned()),
                apply(auto_update, None, "b".to_owned()),
            );
            first.expect("channel patch");
            second.expect("auto-update patch");
            let settings = db::pool::Db::process()
                .read_async(|_| load())
                .await
                .unwrap();
            assert!(matches!(settings.channel, Channel::Beta));
            assert!(settings.auto_update);
        })
        .await;
    }

    #[tokio::test]
    async fn a_channel_patch_leaves_the_release_sources_row_unwritten() {
        let tmp = tempfile::tempdir().expect("tempdir");
        db::with_db_path(tmp.path().join("orca.db"), async {
            let channel = SettingsChanges {
                channel: Some(Channel::Beta),
                ..SettingsChanges::default()
            };
            apply(channel, None, "a".to_owned())
                .await
                .expect("channel patch");
            let rows = db::pool::Db::process()
                .read_async(|conn| db::config_store::list(conn, Some("release_sources"), None))
                .await
                .unwrap();
            assert!(rows.is_empty());
        })
        .await;
    }

    #[test]
    fn a_local_super_admin_may_set_the_config_repo() {
        assert!(
            authorize_local_super_admin(&ctx(Some("super-admin"), true), "setting the config repo")
                .is_ok()
        );
    }

    #[test]
    fn a_remote_super_admin_may_not_set_the_config_repo() {
        assert!(
            authorize_local_super_admin(
                &ctx(Some("super-admin"), false),
                "setting the config repo"
            )
            .is_err()
        );
    }

    #[test]
    fn a_caller_without_a_role_may_not_set_the_config_repo() {
        assert!(authorize_local_super_admin(&ctx(None, true), "setting the config repo").is_err());
    }
}
