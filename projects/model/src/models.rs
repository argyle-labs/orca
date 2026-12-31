use crate::discovery::{DiscoveredModel, EndpointProbe, backend_models, probe_endpoints};
use contract::api::{Finding, Health, HealthState, Mutation};
use contract::plan::{ExecutionPlan, PlannedChange};
use contract::remediation::ManualSteps;
use contract::resource::{Listed, Resource, ResourceDecl, ResourceStore};
use contract::{OrcaError, ToolCtx};
use derive_tool::orca_tool;
use utils::BoxFuture;
use utils::id::Id;

#[derive::orca_struct(
    args,
    copy,
    eq,
    ord,
    default,
    rename_all = "kebab-case",
    description = "Where a model runs."
)]
pub enum ModelProvider {
    Backend,
    Lmstudio,
    Ollama,
    AgentHost,
    #[default]
    #[orca(other)]
    Unknown,
}

impl ModelProvider {
    const fn stored(self) -> &'static str {
        match self {
            Self::Backend => "backend",
            Self::Lmstudio => "lmstudio",
            Self::Ollama => "ollama",
            Self::AgentHost => "agent-host",
            Self::Unknown => "unknown",
        }
    }

    fn of_stored(stored: &str) -> Self {
        [Self::Backend, Self::Lmstudio, Self::Ollama, Self::AgentHost]
            .into_iter()
            .find(|provider| provider.stored() == stored)
            .unwrap_or_default()
    }

    const fn takes_endpoint(self) -> bool {
        matches!(self, Self::Lmstudio | Self::Ollama | Self::Backend)
    }
}

#[derive::orca_struct(
    description = "A model orca can talk to: where it runs, the provider's model name, and whether it is the default.",
    filter(name = ModelFilter, description = "Which models a list returns."),
    sort(name = ModelSortKey, description = "What a model list is ordered by.")
)]
pub struct OrcaModel {
    pub id: Id,
    #[orca(
        description = "The model's unique name; agents are pinned to it by this name.",
        filter,
        sort(default),
        search
    )]
    pub name: String,
    #[orca(filter, sort)]
    pub provider: ModelProvider,
    #[orca(
        optional,
        description = "The server a local provider is reached at: a URL, or `member://<system-id>:<port>[/<path>]` for a mesh member. For `backend`, the name of the plugin backend that serves the model.",
        search
    )]
    pub endpoint: Option<String>,
    #[orca(
        description = "The provider's name for the model, e.g. `llama3:70b`; empty for `agent-host`.",
        search
    )]
    pub model_name: String,
    #[orca(description = "This is the model agents use unless pinned.", filter)]
    pub is_default: bool,
    #[orca(filter)]
    pub enabled: bool,
    #[orca(
        optional,
        description = "The stored API key, masked; absent when none is stored."
    )]
    pub api_key_masked: Option<String>,
    #[orca(sort)]
    pub created_at: String,
    #[orca(filter(on = state, name = health, ty = HealthState))]
    pub health: Health,
}

#[derive::orca_struct(args, no_default, description = "Address a model by id.")]
pub struct ModelKey {
    #[arg(long)]
    pub id: Id,
}

#[derive::orca_struct(args, no_debug, no_default, description = "A new model.")]
pub struct ModelDraft {
    #[arg(long)]
    pub name: String,
    #[arg(long)]
    pub provider: ModelProvider,
    #[arg(long)]
    #[orca(
        optional,
        description = "Required for `lmstudio`, `ollama` and `backend`, refused for `agent-host`."
    )]
    pub endpoint: Option<String>,
    #[arg(long, default_value = "")]
    #[orca(default)]
    pub model_name: String,
    #[arg(long)]
    #[orca(
        default,
        description = "Make this the default; the previous default is cleared."
    )]
    pub is_default: bool,
    #[arg(long)]
    #[orca(
        optional,
        description = "The API key. Write-only: it is never returned."
    )]
    #[schemars(extend("x-orca-secret" = true))]
    pub api_key: Option<String>,
}

#[derive::orca_struct(
    args,
    default,
    no_debug,
    description = "The model fields to set; every omitted field is left as it is."
)]
pub struct ModelChanges {
    #[arg(long)]
    #[orca(optional)]
    pub provider: Option<ModelProvider>,
    #[arg(long)]
    #[orca(optional, description = "The endpoint; an empty value removes it.")]
    pub endpoint: Option<String>,
    #[arg(long)]
    #[orca(optional)]
    pub model_name: Option<String>,
    #[arg(long)]
    #[orca(
        optional,
        description = "Make this the default; the previous default is cleared."
    )]
    pub is_default: Option<bool>,
    #[arg(long)]
    #[orca(optional)]
    pub enabled: Option<bool>,
    #[arg(long)]
    #[orca(
        optional,
        description = "A new API key; an empty value removes the stored key. Write-only: it is never returned."
    )]
    #[schemars(extend("x-orca-secret" = true))]
    pub api_key: Option<String>,
}

impl std::fmt::Debug for ModelDraft {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ModelDraft")
            .field("name", &self.name)
            .field("provider", &self.provider)
            .field("endpoint", &self.endpoint)
            .field("model_name", &self.model_name)
            .field("is_default", &self.is_default)
            .field("api_key", &self.api_key.as_ref().map(|_| "<redacted>"))
            .finish()
    }
}

impl std::fmt::Debug for ModelChanges {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ModelChanges")
            .field("provider", &self.provider)
            .field("endpoint", &self.endpoint)
            .field("model_name", &self.model_name)
            .field("is_default", &self.is_default)
            .field("enabled", &self.enabled)
            .field("api_key", &self.api_key.as_ref().map(|_| "<redacted>"))
            .finish()
    }
}

tool_registry::orca_resource!(collection OrcaModel = "models", [list, get, create, patch, delete]);

fn key_name(name: &str) -> String {
    format!("model.{name}.api_key")
}

fn validate(provider: ModelProvider, endpoint: Option<&str>) -> anyhow::Result<()> {
    if provider == ModelProvider::Unknown {
        return Err(OrcaError::invalid_field(
            "provider",
            "give one of backend, lmstudio, ollama, agent-host",
        ));
    }
    match (provider.takes_endpoint(), endpoint) {
        (false, Some(_)) => Err(OrcaError::invalid_field(
            "endpoint",
            format!("provider `{}` takes no endpoint", provider.stored()),
        )),
        (true, None) => Err(OrcaError::invalid_field(
            "endpoint",
            format!("provider `{}` needs an endpoint URL", provider.stored()),
        )),
        (true, Some(backend)) if provider == ModelProvider::Backend => {
            if backend.trim().is_empty() {
                return Err(OrcaError::invalid_field(
                    "endpoint",
                    "name the plugin backend that serves the model",
                ));
            }
            Ok(())
        }
        (true, Some(endpoint)) => crate::backend::member::MemberEndpoint::parse(endpoint)
            .transpose()
            .map(|_| ())
            .map_err(|e| OrcaError::invalid_field("endpoint", e.to_string())),
        (false, None) => Ok(()),
    }
}

fn nonblank_key(api_key: &str) -> anyhow::Result<&str> {
    let trimmed = api_key.trim();
    if trimmed.is_empty() {
        return Err(OrcaError::invalid_field(
            "apiKey",
            "give an API key, or patch an empty one to remove it",
        ));
    }
    Ok(trimmed)
}

fn health(provider: ModelProvider, api_key_masked: Option<&String>) -> Health {
    if provider != ModelProvider::Backend || api_key_masked.is_some() {
        return Health {
            state: HealthState::Ok,
            findings: Vec::new(),
        };
    }
    Health {
        state: HealthState::Degraded,
        findings: vec![Finding {
            id: "models.no_api_key".to_owned(),
            cause: "A backend model has no API key, so its backend may refuse it.".to_owned(),
            remediation: vec![
                ManualSteps::new("Store an API key")
                    .step(
                        "Patch the key",
                        "Run `orca models patch --id <id> --api-key <key>`.",
                    )
                    .into(),
            ],
            dismissed: false,
        }],
    }
}

fn item(conn: &rusqlite::Connection, row: db::models::Model) -> anyhow::Result<OrcaModel> {
    let provider = ModelProvider::of_stored(&row.provider);
    let api_key_masked =
        db::settings::secret_get(conn, &key_name(&row.id))?.map(|key| db::settings::mask_key(&key));
    Ok(OrcaModel {
        id: row.uuid.parse()?,
        health: health(provider, api_key_masked.as_ref()),
        name: row.id,
        provider,
        endpoint: row.endpoint,
        model_name: row.model_name,
        is_default: row.is_default,
        enabled: row.enabled,
        api_key_masked,
        created_at: row.created_at,
    })
}

#[must_use]
pub fn backend_api_key(backend: &str, model: &str) -> Option<String> {
    db::pool::Db::process()
        .read(|conn| {
            let Some(row) = db::models::list(conn)?.into_iter().find(|row| {
                row.provider == ModelProvider::Backend.stored()
                    && row.endpoint.as_deref() == Some(backend)
                    && row.model_name == model
            }) else {
                return Ok(None);
            };
            db::settings::secret_get(conn, &key_name(&row.id))
        })
        .ok()
        .flatten()
}

fn all_in(conn: &rusqlite::Connection) -> anyhow::Result<Vec<OrcaModel>> {
    db::models::list(conn)?
        .into_iter()
        .map(|row| item(conn, row))
        .collect()
}

fn row_of(conn: &rusqlite::Connection, id: &Id) -> anyhow::Result<db::models::Model> {
    db::models::list(conn)?
        .into_iter()
        .find(|row| row.uuid == id.as_str())
        .ok_or_else(|| {
            OrcaError::not_found(format!("no model has the id `{id}`"))
                .with_code("models.not_found")
                .into()
        })
}

fn named(conn: &rusqlite::Connection, name: &str) -> anyhow::Result<OrcaModel> {
    let row = db::models::get(conn, name)?
        .ok_or_else(|| OrcaError::not_found(format!("no model named `{name}`")))?;
    item(conn, row)
}

fn store_key(conn: &rusqlite::Connection, name: &str, api_key: Option<&str>) -> anyhow::Result<()> {
    match api_key.map(str::trim) {
        Some("") => db::settings::secret_delete(conn, &key_name(name)).map(|_| ()),
        Some(key) => db::settings::secret_set(conn, &key_name(name), key),
        None => Ok(()),
    }
}

fn planned<T>(tool: &str, target: &str, summary: String, action: &str) -> Mutation<T> {
    let plan = ExecutionPlan::generic(tool, serde_json::json!({ "id": target }).into()).detailed(
        summary,
        vec![PlannedChange::new(format!("models/{target}"), action)],
    );
    Mutation::Plan {
        plan: Box::new(plan),
    }
}

fn changed(mut row: db::models::Model, changes: &ModelChanges) -> db::models::Model {
    if let Some(provider) = changes.provider {
        provider.stored().clone_into(&mut row.provider);
    }
    if let Some(endpoint) = &changes.endpoint {
        row.endpoint = Some(endpoint.trim())
            .filter(|e| !e.is_empty())
            .map(str::to_owned);
    }
    if let Some(model_name) = &changes.model_name {
        row.model_name.clone_from(model_name);
    }
    if let Some(is_default) = changes.is_default {
        row.is_default = is_default;
    }
    if let Some(enabled) = changes.enabled {
        row.enabled = enabled;
    }
    row
}

impl ResourceStore<Self> for OrcaModel {
    fn all(_ctx: &ToolCtx) -> BoxFuture<'_, anyhow::Result<Listed<Self>>> {
        Box::pin(async {
            Ok((
                db::pool::Db::process().read_async(all_in).await?,
                Vec::new(),
            ))
        })
    }
}

impl Resource for OrcaModel {
    type Item = Self;
    type Filter = ModelFilter;
    type SortKey = ModelSortKey;
    type Store = Self;
    type Key = ModelKey;
    type Draft = ModelDraft;
    type Changes = ModelChanges;

    fn check_bulk_changes(changes: &ModelChanges) -> anyhow::Result<()> {
        if changes.api_key.is_some() {
            return Err(OrcaError::invalid_field(
                "apiKey",
                "an API key is set by a PATCH of one model, never a bulk patch",
            ));
        }
        Ok(())
    }

    fn get(key: ModelKey, _ctx: &ToolCtx) -> BoxFuture<'_, anyhow::Result<Self>> {
        Box::pin(async move {
            db::pool::Db::process()
                .read_async(move |conn| {
                    let row = row_of(conn, &key.id)?;
                    item(conn, row)
                })
                .await
        })
    }

    fn create(draft: ModelDraft, ctx: &ToolCtx) -> BoxFuture<'_, anyhow::Result<Mutation<Self>>> {
        Box::pin(async move {
            let name = draft.name.trim().to_owned();
            if name.is_empty() {
                return Err(OrcaError::invalid_field("name", "give the model a name"));
            }
            validate(draft.provider, draft.endpoint.as_deref())?;
            let api_key = draft.api_key.as_deref().map(nonblank_key).transpose()?;
            let store = db::pool::Db::process();
            if store.read(|conn| db::models::exists(conn, &name))? {
                return Err(OrcaError::conflict(format!(
                    "a model named `{name}` already exists; patch it instead"
                ))
                .into());
            }
            if ctx.dry_run() {
                return Ok(planned(
                    Self::TOOLS.create.name,
                    &name,
                    format!("model `{name}` would be created"),
                    "create",
                ));
            }
            let row = db::models::Model {
                uuid: utils::id::new(),
                id: name.clone(),
                provider: draft.provider.stored().to_owned(),
                endpoint: draft.endpoint,
                model_name: draft.model_name,
                is_default: draft.is_default,
                enabled: true,
                created_at: String::new(),
            };
            let value = store.tx(|tx| {
                db::models::insert(tx, &row)?;
                store_key(tx, &name, api_key)?;
                named(tx, &name)
            })?;
            Ok(Mutation::Applied { value })
        })
    }

    fn patch(
        key: ModelKey,
        changes: ModelChanges,
        ctx: &ToolCtx,
    ) -> BoxFuture<'_, anyhow::Result<Mutation<Self>>> {
        Box::pin(async move {
            let store = db::pool::Db::process();
            let row = changed(store.read(|conn| row_of(conn, &key.id))?, &changes);
            validate(
                ModelProvider::of_stored(&row.provider),
                row.endpoint.as_deref(),
            )?;
            if ctx.dry_run() {
                return Ok(planned(
                    Self::TOOLS.patch.name,
                    key.id.as_str(),
                    format!("model `{}` would change as given", row.id),
                    "set",
                ));
            }
            let value = store.tx(|tx| {
                db::models::update(tx, &row)?;
                store_key(tx, &row.id, changes.api_key.as_deref())?;
                named(tx, &row.id)
            })?;
            Ok(Mutation::Applied { value })
        })
    }

    fn delete(key: ModelKey, ctx: &ToolCtx) -> BoxFuture<'_, anyhow::Result<Mutation<Self>>> {
        Box::pin(async move {
            let store = db::pool::Db::process();
            let current = store.read(|conn| {
                let row = row_of(conn, &key.id)?;
                item(conn, row)
            })?;
            if ctx.dry_run() {
                return Ok(planned(
                    Self::TOOLS.delete.name,
                    key.id.as_str(),
                    format!("model `{}` and its API key would be deleted", current.name),
                    "delete",
                ));
            }
            store.tx(|tx| {
                db::models::remove(tx, &current.name)?;
                db::settings::secret_delete(tx, &key_name(&current.name)).map(|_| ())
            })?;
            Ok(Mutation::Applied { value: current })
        })
    }
}

#[derive::orca_struct(
    verbatim,
    description = "One probed backend and the models it currently serves."
)]
pub struct BackendStatus {
    #[orca(
        description = "Backend kind: \"lmstudio\" / \"ollama\", or the name of a plugin backend."
    )]
    pub backend: String,
    #[orca(description = "Base URL probed (empty for a plugin backend).")]
    pub url: String,
    #[orca(description = "Whether the backend answered its model listing.")]
    pub reachable: bool,
    #[orca(description = "Usable (non-embedding) model identifiers served right now.")]
    pub models: Vec<String>,
    #[orca(optional, description = "Why the backend is unreachable.")]
    pub error: Option<String>,
}

#[derive::snake_aliases]
#[derive::orca_struct(no_clone)]
pub struct BackendsCheckOutput {
    #[orca(description = "One entry per distinct backend endpoint discovered.")]
    pub backends: Vec<BackendStatus>,
    #[orca(description = "Total count of usable models across all reachable backends.")]
    pub total_models: u32,
}

#[derive::orca_struct(args, copy, verbatim)]
#[orca(default)]
pub struct BackendsCheckArgs {}

#[orca_tool(
    id = "7d1d9017-b946-79ce-b5a9-9e97f9f3679d",
    domain = "model",
    verb = "backends_check",
    role = "read",
    remote_admin = true,
    description = "Probe every configured LLM backend (DB-registered providers + the `LMSTUDIO_URL` / `OLLAMA_URL` env defaults + every plugin model backend) and report which are reachable and what they serve right now. Availability is dynamic, so this reflects live state at call time, not stored configuration."
)]
async fn model_backends_check(
    _args: BackendsCheckArgs,
    ctx: &ToolCtx,
) -> anyhow::Result<BackendsCheckOutput> {
    Ok(backends_report(
        probe_endpoints(&ctx.config).await,
        backend_models().await,
    ))
}

fn backends_report(
    probes: Vec<EndpointProbe>,
    offered: Vec<DiscoveredModel>,
) -> BackendsCheckOutput {
    let ids = |models: Vec<DiscoveredModel>| models.into_iter().map(|m| m.id).collect();
    let mut backends: Vec<BackendStatus> = probes
        .into_iter()
        .map(|probe| match probe.models {
            Ok(models) => BackendStatus {
                backend: probe.backend,
                url: probe.url,
                reachable: true,
                models: ids(models),
                error: None,
            },
            Err(error) => BackendStatus {
                backend: probe.backend,
                url: probe.url,
                reachable: false,
                models: Vec::new(),
                error: Some(error.to_string()),
            },
        })
        .collect();
    let mut by_backend: std::collections::BTreeMap<String, Vec<DiscoveredModel>> =
        std::collections::BTreeMap::new();
    for model in offered {
        by_backend
            .entry(model.backend.clone())
            .or_default()
            .push(model);
    }
    backends.extend(
        by_backend
            .into_iter()
            .map(|(backend, models)| BackendStatus {
                backend,
                url: String::new(),
                reachable: true,
                models: ids(models),
                error: None,
            }),
    );
    let total_models =
        u32::try_from(backends.iter().map(|b| b.models.len()).sum::<usize>()).unwrap_or(u32::MAX);
    BackendsCheckOutput {
        backends,
        total_models,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use contract::config::{DevMode, Ports};

    fn discovered(id: &str, backend: &str) -> DiscoveredModel {
        DiscoveredModel {
            id: id.into(),
            backend: backend.into(),
            url: String::new(),
            capabilities: crate::discovery::classify_model(id),
        }
    }

    #[test]
    fn backends_report_keeps_unreachable_backends_with_their_error() {
        let report = backends_report(
            vec![
                EndpointProbe {
                    backend: "lmstudio".into(),
                    url: "http://a".into(),
                    models: Ok(vec![discovered("qwen3-8b", "lmstudio")]),
                },
                EndpointProbe {
                    backend: "ollama".into(),
                    url: "http://b".into(),
                    models: Err(crate::discovery::ProbeError::Listing(
                        "connection refused".into(),
                    )),
                },
            ],
            vec![discovered("big", "remote")],
        );
        let summary: Vec<_> = report
            .backends
            .iter()
            .map(|b| {
                (
                    b.backend.as_str(),
                    b.reachable,
                    b.models.len(),
                    b.error.as_deref(),
                )
            })
            .collect();
        assert_eq!(
            summary,
            vec![
                ("lmstudio", true, 1, None),
                ("ollama", false, 0, Some("connection refused")),
                ("remote", true, 1, None),
            ]
        );
        assert_eq!(report.total_models, 2);
    }

    #[test]
    fn backend_status_serializes_all_fields() {
        let s = serde_json::to_string(&BackendStatus {
            backend: "ollama".into(),
            url: "http://localhost:11434".into(),
            reachable: true,
            models: vec!["llama3".into(), "qwen3".into()],
            error: None,
        })
        .unwrap();
        assert!(s.contains("\"backend\":\"ollama\""), "{s}");
        assert!(s.contains("\"reachable\":true"), "{s}");
        assert!(s.contains("\"models\":[\"llama3\",\"qwen3\"]"), "{s}");
    }

    #[test]
    fn backends_check_output_round_trips() {
        let out = BackendsCheckOutput {
            backends: vec![BackendStatus {
                backend: "lmstudio".into(),
                url: "http://x".into(),
                reachable: true,
                models: vec!["m".into()],
                error: None,
            }],
            total_models: 1,
        };
        let s = serde_json::to_string(&out).unwrap();
        assert!(s.contains("\"totalModels\":1"), "{s}");
        let back: BackendsCheckOutput = serde_json::from_str(&s).unwrap();
        assert_eq!(back.total_models, 1);
        assert_eq!(back.backends.len(), 1);
        assert_eq!(back.backends[0].backend, "lmstudio");
    }

    #[test]
    fn backends_check_args_empty_object() {
        let _a: BackendsCheckArgs = serde_json::from_str("{}").unwrap();
        let _d = BackendsCheckArgs::default();
    }

    use std::sync::Arc;

    fn test_ctx() -> ToolCtx {
        use contract::config::{Config, Model};
        use std::path::PathBuf;
        let cfg = Config {
            lmstudio_url: "http://localhost:1234".into(),
            ollama_url: "http://localhost:11434".into(),
            default_model: Model::LMStudio {
                id: String::new(),
                url: String::new(),
            },
            app_dir: PathBuf::from("/tmp"),
            memory_root: PathBuf::from("/tmp"),
            db_path: PathBuf::from("/tmp/unused.db"),
            ports: Ports::default(),
            env: contract::config::OrcaEnv::default(),
            dev_mode: DevMode::Off,
        };
        ToolCtx::new(Arc::new(cfg))
    }

    #[test]
    fn key_name_wraps_the_name_in_a_secret_path() {
        assert_eq!(key_name("big-model"), "model.big-model.api_key");
    }

    #[test]
    fn providers_round_trip_their_stored_names() {
        for provider in [
            ModelProvider::Backend,
            ModelProvider::Lmstudio,
            ModelProvider::Ollama,
            ModelProvider::AgentHost,
        ] {
            assert_eq!(ModelProvider::of_stored(provider.stored()), provider);
        }
        assert_eq!(ModelProvider::of_stored("gemini"), ModelProvider::Unknown);
    }

    #[test]
    fn endpoints_are_required_only_by_local_providers() {
        assert!(validate(ModelProvider::Backend, Some("remote")).is_ok());
        assert!(validate(ModelProvider::Backend, Some(" ")).is_err());
        assert!(validate(ModelProvider::Backend, None).is_err());
        assert!(validate(ModelProvider::AgentHost, None).is_ok());
        assert!(validate(ModelProvider::AgentHost, Some("http://x")).is_err());
        assert!(validate(ModelProvider::Ollama, Some("http://localhost:11434")).is_ok());
        assert!(validate(ModelProvider::Ollama, None).is_err());
        assert!(validate(ModelProvider::Lmstudio, None).is_err());
        assert!(validate(ModelProvider::Unknown, None).is_err());
    }

    fn draft(name: &str, provider: ModelProvider, endpoint: Option<&str>) -> ModelDraft {
        ModelDraft {
            name: name.into(),
            provider,
            endpoint: endpoint.map(String::from),
            model_name: "m".into(),
            is_default: false,
            api_key: None,
        }
    }

    fn applied(mutation: anyhow::Result<Mutation<OrcaModel>>) -> OrcaModel {
        let Mutation::Applied { value } = mutation.unwrap() else {
            panic!("expected an applied write");
        };
        value
    }

    async fn with_db<F, Fut, T>(f: F) -> T
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = T>,
    {
        let tmp = tempfile::TempDir::new().unwrap();
        let path = tmp.path().join("models.db");
        db::with_db_path(path, async move { f().await }).await
    }

    #[tokio::test]
    async fn a_created_model_is_listed_and_got_by_its_id() {
        with_db(|| async {
            let ctx = test_ctx();
            let created = applied(
                OrcaModel::create(draft("m1", ModelProvider::Ollama, Some("http://h")), &ctx).await,
            );
            assert!(utils::id::is_uuidv7(created.id.as_str()));
            assert_eq!(created.name, "m1");
            assert!(created.enabled);
            let got = OrcaModel::get(
                ModelKey {
                    id: created.id.clone(),
                },
                &ctx,
            )
            .await
            .unwrap();
            assert_eq!(got.endpoint.as_deref(), Some("http://h"));
            let (listed, _) = <OrcaModel as ResourceStore<OrcaModel>>::all(&ctx)
                .await
                .unwrap();
            assert_eq!(listed.len(), 1);
        })
        .await;
    }

    #[tokio::test]
    async fn a_second_model_with_the_same_name_is_refused() {
        with_db(|| async {
            let ctx = test_ctx();
            applied(OrcaModel::create(draft("dup", ModelProvider::AgentHost, None), &ctx).await);
            let err = OrcaModel::create(draft("dup", ModelProvider::AgentHost, None), &ctx)
                .await
                .unwrap_err()
                .to_string();
            assert!(err.contains("already exists"), "{err}");
        })
        .await;
    }

    #[tokio::test]
    async fn an_api_key_is_masked_and_an_empty_patch_removes_it() {
        with_db(|| async {
            let ctx = test_ctx();
            let created = applied(
                OrcaModel::create(
                    ModelDraft {
                        api_key: Some("sk-supersecretvalue".into()),
                        ..draft("ak", ModelProvider::Backend, Some("remote"))
                    },
                    &ctx,
                )
                .await,
            );
            let masked = created.api_key_masked.clone().unwrap();
            assert!(!masked.contains("supersecret"), "{masked}");
            assert_eq!(created.health.state, HealthState::Ok);
            let cleared = applied(
                OrcaModel::patch(
                    ModelKey { id: created.id },
                    ModelChanges {
                        api_key: Some(String::new()),
                        ..ModelChanges::default()
                    },
                    &ctx,
                )
                .await,
            );
            assert!(cleared.api_key_masked.is_none());
            assert_eq!(cleared.health.state, HealthState::Degraded);
        })
        .await;
    }

    #[tokio::test]
    async fn a_patch_changes_fields_and_clears_the_endpoint() {
        with_db(|| async {
            let ctx = test_ctx();
            let created = applied(
                OrcaModel::create(draft("u", ModelProvider::Ollama, Some("http://old")), &ctx)
                    .await,
            );
            let patched = applied(
                OrcaModel::patch(
                    ModelKey { id: created.id },
                    ModelChanges {
                        provider: Some(ModelProvider::AgentHost),
                        endpoint: Some(String::new()),
                        model_name: Some("big".into()),
                        is_default: Some(true),
                        ..ModelChanges::default()
                    },
                    &ctx,
                )
                .await,
            );
            assert_eq!(patched.provider, ModelProvider::AgentHost);
            assert!(patched.endpoint.is_none());
            assert_eq!(patched.model_name, "big");
            assert!(patched.is_default);
        })
        .await;
    }

    #[tokio::test]
    async fn a_dry_run_create_writes_nothing() {
        with_db(|| async {
            let mut ctx = test_ctx();
            ctx.set_dry_run(true);
            let planned = OrcaModel::create(draft("dry", ModelProvider::AgentHost, None), &ctx)
                .await
                .unwrap();
            assert!(matches!(planned, Mutation::Plan { .. }));
            let (listed, _) = <OrcaModel as ResourceStore<OrcaModel>>::all(&ctx)
                .await
                .unwrap();
            assert!(listed.is_empty());
        })
        .await;
    }

    #[tokio::test]
    async fn a_deleted_model_is_gone() {
        with_db(|| async {
            let ctx = test_ctx();
            let created =
                applied(OrcaModel::create(draft("d", ModelProvider::AgentHost, None), &ctx).await);
            applied(
                OrcaModel::delete(
                    ModelKey {
                        id: created.id.clone(),
                    },
                    &ctx,
                )
                .await,
            );
            let err = OrcaModel::get(ModelKey { id: created.id }, &ctx)
                .await
                .unwrap_err()
                .to_string();
            assert!(err.contains("no model"), "{err}");
        })
        .await;
    }
}
