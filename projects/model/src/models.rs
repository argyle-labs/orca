use crate::discovery::{EndpointProbe, probe_endpoints};
use crate::rows::{ModelRow, ModelRowChanges, ModelSecretRow};
use contract::api::{Finding, Health, HealthState, Mutation, SortDir};
use contract::paging::Page;
use contract::remediation::ManualSteps;
use contract::resource::{
    ColumnMatch, Listed, Method, Query, Resource, ResourceDecl, ResourceStore, SortColumn,
};
use contract::{OrcaError, ToolCtx};
use db::table::{Listing, SqlValue, Table};
use std::sync::RwLock;
use utils::BoxFuture;
use utils::id::Id;
use utils::sync::RwLockExt;

#[orca::object(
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
    const fn takes_endpoint(self) -> bool {
        matches!(self, Self::Lmstudio | Self::Ollama | Self::Backend)
    }
}

#[orca::object(
    description = "A model orca can talk to: where it runs, the provider's model name, and whether it is the default.",
    filter(name = ModelFilter, description = "Which models a list returns."),
    sort(name = ModelSortKey, description = "What a model list is ordered by."),
    resource = "models",
    view(group = Systems, order = 4),
    verbs(list, get, create, patch, delete),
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
    #[schemars(with = "utils::time::Timestamp")]
    pub created_at: String,
    #[orca(filter(on = state, name = health, ty = HealthState))]
    pub health: Health,
}

#[orca::object(args, no_default, description = "Address a model by id.")]
pub struct ModelKey {
    #[arg(long)]
    pub id: Id,
}

#[orca::object(args, no_debug, no_default, description = "A new model.")]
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

#[orca::object(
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
            format!("provider `{}` takes no endpoint", provider.as_str()),
        )),
        (true, None) => Err(OrcaError::invalid_field(
            "endpoint",
            format!("provider `{}` needs an endpoint URL", provider.as_str()),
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

type BackendModels = Result<Vec<String>, String>;

static PROBED: RwLock<Vec<(String, BackendModels)>> = RwLock::new(Vec::new());

pub async fn probe_backends(config: &contract::config::Config) {
    let probed = probe_endpoints(config).await;
    *PROBED.write_now() = probed.into_iter().map(served).collect();
}

fn served(probe: EndpointProbe) -> (String, BackendModels) {
    let models = probe
        .models
        .map(|models| models.into_iter().map(|m| m.id).collect())
        .map_err(|e| e.to_string());
    (probe.url, models)
}

fn probed(endpoint: &str) -> Option<BackendModels> {
    PROBED
        .read_now()
        .iter()
        .find(|(url, _)| url == endpoint)
        .map(|(_, served)| served.clone())
}

fn finding(kind: &str, subject: &str, cause: String, title: &str, step: &str) -> Finding {
    contract::diagnostics::finding(kind, subject, contract::Severity::Warn, cause, "")
        .fix(ManualSteps::new(title).step(title, step))
}

fn health(row: &ModelRow, api_key_masked: Option<&String>) -> Health {
    let provider = row.provider;
    let mut findings = Vec::new();
    if provider == ModelProvider::Backend && api_key_masked.is_none() {
        findings.push(finding(
            "no-api-key",
            &row.model_name,
            "A backend model has no API key, so its backend may refuse it.".to_owned(),
            "Store an API key",
            "Run `orca models patch --id <id> --api-key <key>`.",
        ));
    }
    let served = row
        .endpoint
        .as_deref()
        .filter(|_| provider.takes_endpoint())
        .and_then(probed);
    match served {
        Some(Err(error)) => findings.push(finding(
            "backend-unreachable",
            &row.model_name,
            format!("The model's server did not answer the last probe: {error}"),
            "Start the server",
            "Start the model server at the endpoint, or patch the model's `endpoint`.",
        )),
        Some(Ok(ids)) if !row.model_name.is_empty() && !ids.contains(&row.model_name) => {
            findings.push(finding(
                "not-served",
                &row.model_name,
                format!("The model's server does not serve `{}`.", row.model_name),
                "Load the model",
                "Load the model on its server, or patch the model's `modelName`.",
            ));
        }
        Some(Ok(_)) | None => {}
    }
    Health {
        state: if findings.is_empty() {
            HealthState::Ok
        } else {
            HealthState::Degraded
        },
        findings,
    }
}

fn masked_key(name: &str) -> anyhow::Result<Option<String>> {
    db::table::reading(|tx| {
        let Some(secret) = tx.get::<ModelSecretRow, _>(&name)? else {
            return Ok(None);
        };
        Ok(settings::secret::get(&secret.secret)?.map(|key| settings::mask_key(&key)))
    })
}

fn item(row: ModelRow) -> anyhow::Result<OrcaModel> {
    let api_key_masked = masked_key(&row.id)?;
    Ok(OrcaModel {
        id: row.uuid.parse()?,
        health: health(&row, api_key_masked.as_ref()),
        name: row.id,
        provider: row.provider,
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
    let row = Table::<ModelRow>::matching(&[
        (
            "provider",
            SqlValue::Text(ModelProvider::Backend.as_str().to_owned()),
        ),
        ("endpoint", SqlValue::Text(backend.to_owned())),
        ("model_name", SqlValue::Text(model.to_owned())),
    ])
    .ok()?
    .into_iter()
    .next()?;
    db::table::reading(|tx| {
        let Some(secret) = tx.get::<ModelSecretRow, _>(&row.id)? else {
            return Ok(None);
        };
        settings::secret::get(&secret.secret)
    })
    .ok()
    .flatten()
}

fn all() -> anyhow::Result<Vec<OrcaModel>> {
    crate::rows::all()?.into_iter().map(item).collect()
}

const fn sort_column(key: ModelSortKey) -> &'static str {
    match key {
        ModelSortKey::Name => "id",
        ModelSortKey::Provider => "provider",
        ModelSortKey::CreatedAt => "created_at",
    }
}

fn listing(query: &Query<OrcaModel>) -> anyhow::Result<Option<Listing>> {
    let filter = &query.filter;
    if filter.health.is_some() {
        return Ok(None);
    }
    let wanted = [
        ("id", filter.name.as_ref().and_then(ColumnMatch::equals)),
        (
            "provider",
            filter.provider.as_ref().and_then(ColumnMatch::equals),
        ),
        (
            "is_default",
            filter.is_default.as_ref().and_then(ColumnMatch::equals),
        ),
        (
            "enabled",
            filter.enabled.as_ref().and_then(ColumnMatch::equals),
        ),
    ];
    let (key, dir) = query
        .sort
        .as_ref()
        .map_or((ModelSortKey::Name, SortDir::Asc), |sort| {
            (sort.key, sort.dir)
        });
    let search: &'static [&'static str] = &["id", "endpoint", "model_name"];
    Ok(Some(Listing {
        columns: wanted
            .into_iter()
            .filter_map(|(column, matched)| matched.map(|m| (column, m)))
            .collect(),
        search: query
            .q
            .as_deref()
            .map(str::trim)
            .filter(|q| !q.is_empty())
            .map(|q| (search, q.to_owned())),
        order: Some(SortColumn {
            name: sort_column(key),
            folded: false,
        }),
        dir,
        key: contract::paging::sort_key_name(Some(key))?,
        cursor: query.cursor.clone(),
        limit: usize::try_from(query.effective_limit()).unwrap_or(usize::MAX),
    }))
}

fn listed(query: &Query<OrcaModel>) -> anyhow::Result<Page<OrcaModel>> {
    let Some(listing) = listing(query)? else {
        return contract::paging::paged::<OrcaModel>(all()?, query);
    };
    let page = Table::<ModelRow>::page(&listing)?;
    let items = page
        .items
        .into_iter()
        .map(item)
        .collect::<anyhow::Result<_>>()?;
    Ok(Page::keyset(items, page.next_cursor, page.total))
}

fn row_of(id: &Id) -> anyhow::Result<ModelRow> {
    Table::<ModelRow>::matching(&[("uuid", SqlValue::Text(id.as_str().to_owned()))])?
        .into_iter()
        .next()
        .ok_or_else(|| {
            OrcaError::not_found(format!("no model has the id `{id}`"))
                .with_code("models.not_found")
                .into()
        })
}

fn named(name: &str) -> anyhow::Result<OrcaModel> {
    let row = crate::rows::named(name)?
        .ok_or_else(|| OrcaError::not_found(format!("no model named `{name}`")))?;
    item(row)
}

fn store_key(tx: db::table::Tx<'_>, name: &str, api_key: Option<&str>) -> anyhow::Result<()> {
    match api_key.map(str::trim) {
        Some("") => forget_key(tx, name),
        Some(key) => {
            let secret = ModelSecretRow {
                model: name.to_owned(),
                secret: key_name(name),
            };
            tx.upsert(&secret)?;
            settings::secret::set(&secret.secret, key)
        }
        None => Ok(()),
    }
}

fn forget_key(tx: db::table::Tx<'_>, name: &str) -> anyhow::Result<()> {
    if let Some(secret) = tx.get::<ModelSecretRow, _>(&name)? {
        tx.delete::<ModelSecretRow, _>(&name)?;
        settings::secret::delete(&secret.secret)?;
    }
    Ok(())
}

fn written(
    is_default: bool,
    api_key: Option<&str>,
    name: &str,
    write: impl FnOnce(db::table::Tx<'_>) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    db::table::in_transaction(|tx| {
        if is_default {
            crate::rows::clear_default(tx)?;
        }
        write(tx)?;
        store_key(tx, name, api_key)
    })
}

fn endpoint_of(endpoint: &str) -> Option<String> {
    Some(endpoint.trim())
        .filter(|e| !e.is_empty())
        .map(str::to_owned)
}

fn row_changes(changes: &ModelChanges) -> ModelRowChanges {
    ModelRowChanges {
        provider: changes.provider,
        endpoint: changes.endpoint.as_deref().map(endpoint_of),
        model_name: changes.model_name.clone(),
        is_default: changes.is_default,
        enabled: changes.enabled,
        ..ModelRowChanges::default()
    }
}

fn changed(mut row: ModelRow, changes: &ModelRowChanges) -> ModelRow {
    if let Some(provider) = changes.provider {
        row.provider = provider;
    }
    if let Some(endpoint) = &changes.endpoint {
        row.endpoint.clone_from(endpoint);
    }
    if let Some(model_name) = &changes.model_name {
        row.model_name.clone_from(model_name);
    }
    row
}

impl ResourceStore<Self> for OrcaModel {
    fn all(_ctx: &ToolCtx) -> BoxFuture<'_, anyhow::Result<Listed<Self>>> {
        Box::pin(async { Ok((all()?, Vec::new())) })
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

    fn list(query: Query<Self>, _ctx: &ToolCtx) -> BoxFuture<'_, anyhow::Result<Page<Self>>> {
        Box::pin(async move {
            Self::require(Method::List)?;
            listed(&query)
        })
    }

    fn get(key: ModelKey, _ctx: &ToolCtx) -> BoxFuture<'_, anyhow::Result<Self>> {
        Box::pin(async move { item(row_of(&key.id)?) })
    }

    fn create(draft: ModelDraft, ctx: &ToolCtx) -> BoxFuture<'_, anyhow::Result<Mutation<Self>>> {
        Box::pin(async move {
            let name = draft.name.trim().to_owned();
            if name.is_empty() {
                return Err(OrcaError::invalid_field("name", "give the model a name"));
            }
            validate(draft.provider, draft.endpoint.as_deref())?;
            let api_key = draft.api_key.as_deref().map(nonblank_key).transpose()?;
            if crate::rows::named(&name)?.is_some() {
                return Err(OrcaError::conflict(format!(
                    "a model named `{name}` already exists; patch it instead"
                ))
                .into());
            }
            if ctx.dry_run() {
                return Ok(Mutation::planned(
                    Self::TOOLS.create.name,
                    Self::NAME,
                    &name,
                    format!("model `{name}` would be created"),
                    "create",
                ));
            }
            let row = ModelRow {
                uuid: utils::id::new(),
                uuidv7: None,
                id: name.clone(),
                provider: draft.provider,
                endpoint: draft.endpoint,
                model_name: draft.model_name,
                is_default: draft.is_default,
                enabled: true,
                created_at: String::new(),
            };
            written(row.is_default, api_key, &name, |tx| tx.insert(&row))?;
            let value = named(&name)?;
            Ok(Mutation::Applied { value })
        })
    }

    fn patch(
        key: ModelKey,
        changes: ModelChanges,
        ctx: &ToolCtx,
    ) -> BoxFuture<'_, anyhow::Result<Mutation<Self>>> {
        Box::pin(async move {
            let update = row_changes(&changes);
            let row = changed(row_of(&key.id)?, &update);
            validate(row.provider, row.endpoint.as_deref())?;
            if ctx.dry_run() {
                return Ok(Mutation::planned(
                    Self::TOOLS.patch.name,
                    Self::NAME,
                    key.id.as_str(),
                    format!("model `{}` would change as given", row.id),
                    "set",
                ));
            }
            written(
                update.is_default == Some(true),
                changes.api_key.as_deref(),
                &row.id,
                |tx| tx.update::<ModelRow, _>(&row.id, &update).map(drop),
            )?;
            let value = named(&row.id)?;
            Ok(Mutation::Applied { value })
        })
    }

    fn delete(key: ModelKey, ctx: &ToolCtx) -> BoxFuture<'_, anyhow::Result<Mutation<Self>>> {
        Box::pin(async move {
            let current = item(row_of(&key.id)?)?;
            if ctx.dry_run() {
                return Ok(Mutation::planned(
                    Self::TOOLS.delete.name,
                    Self::NAME,
                    key.id.as_str(),
                    format!("model `{}` and its API key would be deleted", current.name),
                    "delete",
                ));
            }
            db::table::in_transaction(|tx| {
                forget_key(tx, &current.name)?;
                tx.delete::<ModelRow, _>(&current.name).map(drop)
            })?;
            Ok(Mutation::Applied { value: current })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use contract::config::{DevMode, Ports};

    fn row(provider: ModelProvider, endpoint: &str, model_name: &str) -> ModelRow {
        ModelRow {
            uuid: utils::id::new(),
            uuidv7: None,
            id: "m".into(),
            provider,
            endpoint: Some(endpoint.into()),
            model_name: model_name.into(),
            is_default: false,
            enabled: true,
            created_at: String::new(),
        }
    }

    #[test]
    fn a_probed_backend_marks_unreachable_and_unserved_models() {
        *PROBED.write_now() = vec![
            ("http://down".into(), Err("connection refused".into())),
            ("http://up".into(), Ok(vec!["llama3".into()])),
        ];
        let ids = |r: &ModelRow| -> Vec<String> {
            health(r, None)
                .findings
                .into_iter()
                .map(|f| f.kind.0)
                .collect()
        };
        assert_eq!(
            ids(&row(ModelProvider::Ollama, "http://down", "llama3")),
            vec!["backend-unreachable"]
        );
        assert_eq!(
            ids(&row(ModelProvider::Ollama, "http://up", "qwen3")),
            vec!["not-served"]
        );
        assert!(ids(&row(ModelProvider::Ollama, "http://up", "llama3")).is_empty());
        assert!(ids(&row(ModelProvider::Ollama, "http://unprobed", "x")).is_empty());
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
            assert_eq!(
                ModelProvider::parse(provider.as_str()).unwrap_or_default(),
                provider
            );
        }
        assert_eq!(
            ModelProvider::parse("gemini").unwrap_or_default(),
            ModelProvider::Unknown
        );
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
    async fn a_create_writes_the_model_row_and_its_secret_row() {
        with_db(|| async {
            let ctx = test_ctx();
            applied(
                OrcaModel::create(
                    ModelDraft {
                        api_key: Some("sk-rowcheck".into()),
                        is_default: true,
                        ..draft("rows", ModelProvider::Backend, Some("remote"))
                    },
                    &ctx,
                )
                .await,
            );
            let row = Table::<ModelRow>::get(&"rows").unwrap().unwrap();
            assert_eq!(row.provider, ModelProvider::Backend);
            assert_eq!(row.endpoint.as_deref(), Some("remote"));
            assert!(row.is_default && row.enabled);
            let secret = Table::<ModelSecretRow>::get(&"rows").unwrap().unwrap();
            assert_eq!(secret.secret, "model.rows.api_key");
            assert_eq!(
                backend_api_key("remote", "m").as_deref(),
                Some("sk-rowcheck")
            );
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

    #[tokio::test]
    async fn a_list_filters_sorts_and_pages_by_keyset_in_sql() {
        with_db(|| async {
            let ctx = test_ctx();
            for name in ["a", "b", "c"] {
                applied(
                    OrcaModel::create(draft(name, ModelProvider::Ollama, Some("http://h")), &ctx)
                        .await,
                );
            }
            applied(
                OrcaModel::create(draft("z", ModelProvider::Lmstudio, Some("http://h")), &ctx)
                    .await,
            );
            let query = |cursor: Option<String>| Query::<OrcaModel> {
                cursor,
                limit: Some(2),
                q: None,
                filter: ModelFilter {
                    provider: Some(ModelProvider::Ollama),
                    ..ModelFilter::default()
                },
                sort: Some(contract::api::Sort {
                    key: ModelSortKey::Name,
                    dir: SortDir::Desc,
                }),
            };
            let names = |page: &Page<OrcaModel>| -> Vec<String> {
                page.items.iter().map(|m| m.name.clone()).collect()
            };
            let first = OrcaModel::list(query(None), &ctx).await.unwrap();
            assert_eq!(names(&first), ["c", "b"]);
            let second = OrcaModel::list(query(first.next_cursor.clone()), &ctx)
                .await
                .unwrap();
            assert_eq!(names(&second), ["a"]);
            assert!(first.next_cursor.is_some() && second.next_cursor.is_none());
        })
        .await;
    }
}
