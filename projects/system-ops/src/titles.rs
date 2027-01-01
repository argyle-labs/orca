use std::collections::BTreeMap;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use contract::api::{Finding, Health, HealthState, Mutation};
use contract::remediation::ManualSteps;
use contract::resource::{
    BroadcastChanges, ChangeFeed, Listed, Resource, ResourceDecl, ResourceStore, Watchable,
};
use contract::swr::Swr;
use contract::{OrcaError, ToolCtx};
use plugin_toolkit::media::{
    self, AddRequest, BlocklistRequest, Collection, CollectionKind, CollectionQuery, CollectionSet,
    ExternalId, ImportRequest, MediaBackend, MediaCapability, MediaError, MediaIdentity, MediaRole,
    MediaType, MediaUnit, Metadata, MetadataSet, PathChange, QualityPolicy, ReleaseRef,
    RequestState, RequestStatus, RescanTarget, SeriesRef, SkipRequest, Source, Variant,
    WantedSearchRequest, merge_units,
};
use utils::BoxFuture;
use utils::id::Id;

const KEY: &str = "titles";

static CACHE: LazyLock<Swr<Vec<TitleItem>>> =
    LazyLock::new(|| Swr::new(Duration::from_mins(5)).kept_while_idle());

#[orca::object(
    description = "A title: one work across every media backend, with what each holds, serves and wants of it.",
    filter(name = TitleFilter, description = "Which titles a list returns."),
    sort(name = TitleSortKey, description = "What a title list is ordered by."),
    resource = "titles",
    federated,
    verbs(list, get, create, patch, delete, watch),
)]
pub struct TitleItem {
    pub id: Id,
    #[orca(filter, sort)]
    pub media_type: MediaType,
    #[orca(sort(default), search)]
    pub title: String,
    #[orca(optional, sort)]
    pub year: Option<u16>,
    #[orca(description = "Canonical external ids, the keys titles merge on.")]
    pub external_ids: Vec<ExternalId>,
    #[orca(optional)]
    pub series: Option<SeriesRef>,
    pub variants: Vec<Variant>,
    pub sources: Vec<Source>,
    #[orca(description = "Acquirers that got this title.")]
    pub downloaded_by: Vec<String>,
    #[orca(description = "Servers that hold this title.")]
    pub served_by: Vec<String>,
    #[orca(
        optional,
        filter(ty = RequestState),
        description = "Where the request stands across acquirers; absent when no acquirer wants it."
    )]
    pub wanted: Option<RequestState>,
    #[orca(description = "The collections, series and reading lists that hold this title.")]
    pub collections: Vec<String>,
    #[orca(filter(on = state, name = health, ty = HealthState))]
    pub health: Health,
}

#[orca::object(args, no_default, description = "Address a title by id.")]
pub struct TitleKey {
    #[arg(long)]
    pub id: Id,
}

#[orca::object(
    args,
    no_default,
    description = "A title to request: every acquirer of its media type is asked to want it."
)]
pub struct TitleDraft {
    #[arg(long)]
    pub media_type: MediaType,
    #[arg(long = "external-id", value_parser = crate::media_tools::parse_external_id)]
    #[orca(
        default,
        description = "Repeatable: `--external-id <source>:<id>`, e.g. `tvdb:121361`."
    )]
    pub external_ids: Vec<ExternalId>,
    #[arg(long)]
    #[orca(optional)]
    pub title: Option<String>,
    #[arg(long = "prefer")]
    #[orca(default, description = "Preferred quality or format, best first.")]
    pub prefer: Vec<String>,
    #[arg(long = "reject")]
    #[orca(default, description = "A quality or format never to grab.")]
    pub reject: Vec<String>,
    #[arg(long)]
    #[orca(default, description = "Search now instead of only monitoring.")]
    pub search_now: bool,
}

#[orca::object(description = "One metadata field to set.")]
pub struct MetadataField {
    pub key: String,
    pub value: String,
}

#[orca::object(
    args,
    default,
    description = "The title changes to make; every omitted field is left as it is."
)]
pub struct TitleChanges {
    #[arg(long)]
    #[orca(
        optional,
        description = "`true` asks every acquirer to want the title, `false` stops wanting it; held copies are kept."
    )]
    pub wanted: Option<bool>,
    #[arg(long = "prefer")]
    #[orca(
        default,
        description = "With `wanted: true`: preferred quality or format."
    )]
    pub prefer: Vec<String>,
    #[arg(long = "reject")]
    #[orca(
        default,
        description = "With `wanted: true`: a quality or format never to grab."
    )]
    pub reject: Vec<String>,
    #[arg(long)]
    #[orca(
        optional,
        description = "Tell every server to re-read the title. A token already run changes nothing."
    )]
    pub rescan: Option<Id>,
    #[arg(long)]
    #[orca(
        optional,
        description = "Search every acquirer for the title now. A token already run changes nothing."
    )]
    pub search: Option<Id>,
    #[arg(long)]
    #[orca(
        optional,
        description = "Import the title's completed downloads. A token already run changes nothing."
    )]
    pub import: Option<Id>,
    #[arg(long)]
    #[orca(
        optional,
        description = "The acquirer-local id of a bad release never to grab again; a search follows."
    )]
    pub blocklist: Option<String>,
    #[arg(long = "field", value_parser = metadata_field)]
    #[orca(
        default,
        description = "Metadata to set, e.g. `--field series_index=2`; each server maps the keys onto its own fields."
    )]
    pub metadata: Vec<MetadataField>,
    #[arg(long = "collection")]
    #[orca(
        optional,
        description = "The collections that hold the title, by name; it joins the end of each new one and leaves the rest. A name no server holds is created."
    )]
    pub collections: Option<Vec<String>>,
}

fn metadata_field(raw: &str) -> Result<MetadataField, String> {
    raw.split_once('=')
        .map(|(key, value)| MetadataField {
            key: key.trim().to_owned(),
            value: value.to_owned(),
        })
        .ok_or_else(|| format!("give `key=value`, got `{raw}`"))
}

fn same(a: &MediaIdentity, b: &MediaIdentity) -> bool {
    if a.external_ids.is_empty() || b.external_ids.is_empty() {
        return a.title.eq_ignore_ascii_case(&b.title) && a.year == b.year;
    }
    a.external_ids
        .iter()
        .any(|e| b.external_ids.contains(&media::identity::canonicalize(e)))
}

fn stable_key(unit: &MediaUnit) -> String {
    let mut ids: Vec<String> = unit
        .identity
        .external_ids
        .iter()
        .map(|e| format!("{}:{}", e.source, e.id))
        .collect();
    ids.sort();
    ids.first().map_or_else(
        || {
            format!(
                "{}:title:{}:{}",
                unit.media_type.as_str(),
                unit.identity.title.to_lowercase(),
                unit.identity
                    .year
                    .map_or_else(String::new, |y| y.to_string())
            )
        },
        |id| format!("{}:{id}", unit.media_type.as_str()),
    )
}

fn capable(ty: Option<MediaType>, cap: MediaCapability) -> Vec<Arc<dyn MediaBackend>> {
    media::backends()
        .into_iter()
        .filter(|b| ty.is_none_or(|t| b.media_type() == t) && b.supports(cap))
        .collect()
}

struct BackendViews {
    partials: Vec<MediaUnit>,
    wanted: Vec<(MediaType, RequestStatus)>,
    collections: Vec<(MediaType, Collection)>,
    findings: Vec<Finding>,
}

fn unreachable(backend: &dyn MediaBackend, error: &MediaError) -> Finding {
    Finding {
        id: format!("titles.backend_failed:{}", backend.name()),
        cause: format!("`{}` did not answer: {error}", backend.name()),
        remediation: vec![
            ManualSteps::new("Bring the backend back")
                .step(
                    "Check the backend",
                    format!(
                        "Run `orca workloads list --plugin {}` and check its health.",
                        backend.name()
                    ),
                )
                .into(),
        ],
        dismissed: false,
    }
}

async fn observe() -> BackendViews {
    let mut seen = BackendViews {
        partials: Vec::new(),
        wanted: Vec::new(),
        collections: Vec::new(),
        findings: Vec::new(),
    };
    for b in capable(None, MediaCapability::Units) {
        let roles = b.roles();
        match b.units().await {
            Ok(units) => seen.partials.extend(units.into_iter().map(|mut u| {
                if roles.contains(&MediaRole::DownloadedBy) {
                    u.downloaded_by.push(b.name().to_owned());
                }
                if roles.contains(&MediaRole::ServedBy) {
                    u.served_by.push(b.name().to_owned());
                }
                u
            })),
            Err(e) => seen.findings.push(unreachable(b.as_ref(), &e)),
        }
    }
    for b in capable(None, MediaCapability::WantedList) {
        match b.wanted_list().await {
            Ok(wanted) => seen
                .wanted
                .extend(wanted.into_iter().map(|w| (b.media_type(), w))),
            Err(e) => seen.findings.push(unreachable(b.as_ref(), &e)),
        }
    }
    for b in capable(None, MediaCapability::Collections) {
        match b.collection_get(&CollectionQuery::default()).await {
            Ok(found) => seen
                .collections
                .extend(found.into_iter().map(|c| (b.media_type(), c))),
            Err(e) => seen.findings.push(unreachable(b.as_ref(), &e)),
        }
    }
    seen
}

fn request_health(wanted: Option<RequestState>, id: &str) -> Health {
    if wanted != Some(RequestState::Failed) {
        return Health {
            state: HealthState::Ok,
            findings: Vec::new(),
        };
    }
    Health {
        state: HealthState::Degraded,
        findings: vec![Finding {
            id: "titles.request_failed".to_owned(),
            cause:
                "The acquisition failed: a dead release, an aborted download or the wrong format."
                    .to_owned(),
            remediation: vec![
                ManualSteps::new("Grab another release")
                    .step(
                        "Blocklist the release and search again",
                        format!("Run `orca titles patch --id {id} --blocklist <release-id>`."),
                    )
                    .into(),
            ],
            dismissed: false,
        }],
    }
}

fn audited(identity: &MediaIdentity, provider: &str, finding: &str) -> bool {
    let Some((subject, _backend)) = finding.rsplit_once('/') else {
        return false;
    };
    if provider == crate::media_seam_tools::SERIES_AUDIT {
        identity
            .series
            .as_ref()
            .is_some_and(|s| s.name.to_lowercase() == subject)
    } else {
        identity
            .external_ids
            .iter()
            .any(|id| crate::media_seam_tools::identity_key(id) == subject)
    }
}

async fn fetch() -> anyhow::Result<Vec<TitleItem>> {
    let seen = observe().await;
    let mut partials = seen.partials;
    for (ty, w) in &seen.wanted {
        if !partials
            .iter()
            .any(|u| u.media_type == *ty && same(&u.identity, &w.identity))
        {
            partials.push(MediaUnit {
                media_type: *ty,
                identity: w.identity.clone(),
                variants: Vec::new(),
                sources: Vec::new(),
                downloaded_by: Vec::new(),
                served_by: Vec::new(),
            });
        }
    }
    let units = merge_units(partials);
    let keys: Vec<String> = units.iter().map(stable_key).collect();
    let ids = db::stable_ids::identified(KEY, keys.iter().map(String::as_str))?;
    let audits = notifications::dismissable::OpenAudits::load(&[
        crate::media_seam_tools::SERIES_AUDIT,
        crate::media_seam_tools::PARITY_AUDIT,
    ])?;
    units
        .into_iter()
        .zip(keys)
        .map(|(unit, key)| {
            let id = ids
                .get(&key)
                .cloned()
                .ok_or_else(|| OrcaError::internal(format!("title `{key}` has no id")))?;
            let wanted = seen
                .wanted
                .iter()
                .find(|(ty, w)| *ty == unit.media_type && same(&w.identity, &unit.identity))
                .map(|(_, w)| w.state);
            let collections = seen
                .collections
                .iter()
                .filter(|(ty, c)| {
                    *ty == unit.media_type && c.items.iter().any(|m| same(m, &unit.identity))
                })
                .map(|(_, c)| c.name.clone())
                .collect();
            let mut health = request_health(wanted, id.as_str());
            if !seen.findings.is_empty() {
                health.findings.extend(seen.findings.iter().cloned());
                health.state = HealthState::Degraded;
            }
            let health = audits.health(health, |provider, finding| {
                audited(&unit.identity, provider, finding)
            });
            Ok(TitleItem {
                health,
                id,
                media_type: unit.media_type,
                title: unit.identity.title,
                year: unit.identity.year,
                external_ids: unit.identity.external_ids,
                series: unit.identity.series,
                variants: unit.variants,
                sources: unit.sources,
                downloaded_by: unit.downloaded_by,
                served_by: unit.served_by,
                wanted,
                collections,
            })
        })
        .collect()
}

async fn titles() -> anyhow::Result<Arc<Vec<TitleItem>>> {
    let cached = CACHE.read(KEY, fetch).await;
    cached.value.clone().ok_or_else(|| cached.missing("titles"))
}

async fn title(id: &Id) -> anyhow::Result<TitleItem> {
    titles()
        .await?
        .iter()
        .find(|t| t.id == *id)
        .cloned()
        .ok_or_else(|| {
            OrcaError::not_found(format!("no title has the id `{id}`"))
                .with_code(contract::ErrorCode::TitlesNotFound)
                .into()
        })
}

async fn refreshed(id: &Id) -> anyhow::Result<TitleItem> {
    CACHE.refresh(KEY, fetch).await;
    title(id).await
}

fn identity(t: &TitleItem) -> MediaIdentity {
    MediaIdentity {
        title: t.title.clone(),
        year: t.year,
        external_ids: t.external_ids.clone(),
        series: t.series.clone(),
    }
}

fn targets(ty: MediaType, cap: MediaCapability) -> anyhow::Result<Vec<Arc<dyn MediaBackend>>> {
    let backends = capable(Some(ty), cap);
    if backends.is_empty() {
        return Err(OrcaError::invalid(format!(
            "no {} backend can `{}`",
            ty.as_str(),
            cap.as_str()
        ))
        .into());
    }
    Ok(backends)
}

fn settled(asked: usize, errors: &[String], cap: MediaCapability) -> anyhow::Result<()> {
    if errors.len() == asked {
        return Err(OrcaError::internal(errors.join("; ")).into());
    }
    if !errors.is_empty() {
        tracing::warn!(
            "[titles] {} failed on some backends: {}",
            cap.as_str(),
            errors.join("; ")
        );
    }
    Ok(())
}

macro_rules! each {
    ($ty:expr, $cap:ident, |$b:ident| $call:expr) => {{
        let backends = targets($ty, MediaCapability::$cap)?;
        let mut errors = Vec::new();
        for backend in &backends {
            let $b = backend.as_ref();
            if let Err(e) = $call.await {
                errors.push(format!("{}: {e}", $b.name()));
            }
        }
        settled(backends.len(), &errors, MediaCapability::$cap)
    }};
}

async fn want(
    ty: MediaType,
    who: MediaIdentity,
    quality: QualityPolicy,
    search_now: bool,
) -> anyhow::Result<()> {
    let req = AddRequest {
        identity: who,
        quality,
        search_now,
        dry_run: false,
    };
    each!(ty, Want, |b| b.want(&req))
}

async fn skip(ty: MediaType, who: MediaIdentity) -> anyhow::Result<()> {
    let req = SkipRequest {
        identity: who,
        dry_run: false,
    };
    each!(ty, Skip, |b| b.skip(&req))
}

async fn rejoin(t: &TitleItem, names: &[String]) -> anyhow::Result<()> {
    let who = identity(t);
    for b in capable(Some(t.media_type), MediaCapability::Collections) {
        let held = b.collection_get(&CollectionQuery::default()).await?;
        let mut changed: Vec<Collection> = held
            .iter()
            .filter_map(|c| {
                let member = c.items.iter().any(|m| same(m, &who));
                let wanted = names.contains(&c.name);
                let mut c = c.clone();
                match (member, wanted) {
                    (false, true) => c.items.push(who.clone()),
                    (true, false) => c.items.retain(|m| !same(m, &who)),
                    _ => return None,
                }
                Some(c)
            })
            .collect();
        changed.extend(
            names
                .iter()
                .filter(|n| !held.iter().any(|c| &c.name == *n))
                .map(|n| Collection {
                    id: String::new(),
                    name: n.clone(),
                    kind: CollectionKind::Collection,
                    items: vec![who.clone()],
                    rule: None,
                }),
        );
        for collection in changed {
            b.collection_set(&CollectionSet {
                collection,
                dry_run: false,
            })
            .await?;
        }
    }
    Ok(())
}

async fn apply(t: &TitleItem, changes: TitleChanges) -> anyhow::Result<()> {
    let ty = t.media_type;
    let who = identity(t);
    match changes.wanted {
        Some(true) => {
            let quality = QualityPolicy {
                preferred: changes.prefer,
                reject: changes.reject,
                upgrade_until_met: false,
            };
            want(ty, who.clone(), quality, false).await?;
        }
        Some(false) => skip(ty, who.clone()).await?,
        None => {}
    }
    if !changes.metadata.is_empty() {
        let req = MetadataSet {
            metadata: Metadata {
                identity: who.clone(),
                fields: changes
                    .metadata
                    .into_iter()
                    .map(|f| (f.key, f.value))
                    .collect::<BTreeMap<_, _>>(),
            },
            dry_run: false,
        };
        each!(ty, Metadata, |b| b.metadata_set(&req))?;
    }
    if let Some(release) = changes.blocklist {
        let req = BlocklistRequest {
            identity: who.clone(),
            release: ReleaseRef {
                id: release,
                title: None,
                source: None,
            },
            dry_run: false,
        };
        each!(ty, Blocklist, |b| b.blocklist(&req))?;
    }
    if let Some(token) = changes.import
        && db::tokens::claim("titles.import", &token)?
    {
        let req = ImportRequest {
            identity: Some(who.clone()),
            dry_run: false,
        };
        each!(ty, ImportTrigger, |b| b.import_trigger(&req))?;
    }
    if let Some(token) = changes.search
        && db::tokens::claim("titles.search", &token)?
    {
        let req = WantedSearchRequest {
            identities: vec![who.clone()],
            dry_run: false,
        };
        each!(ty, WantedSearch, |b| b.wanted_search(&req))?;
    }
    if let Some(token) = changes.rescan
        && db::tokens::claim("titles.rescan", &token)?
    {
        let target = RescanTarget {
            change: PathChange::Replaced,
            external_ids: who.external_ids.clone(),
            old_path: None,
            new_path: None,
            title: Some(who.title.clone()),
        };
        media::notify_path_invalidated(ty, &target).await;
    }
    if let Some(names) = changes.collections {
        rejoin(t, &names).await?;
    }
    Ok(())
}

impl Watchable for TitleItem {
    fn changes() -> Box<dyn ChangeFeed> {
        Box::new(BroadcastChanges(CACHE.changes()))
    }
}

impl ResourceStore<Self> for TitleItem {
    fn all(_ctx: &ToolCtx) -> BoxFuture<'_, anyhow::Result<Listed<Self>>> {
        Box::pin(async { Ok((titles().await?.as_ref().clone(), Vec::new())) })
    }
}

impl Resource for TitleItem {
    type Item = Self;
    type Filter = TitleFilter;
    type SortKey = TitleSortKey;
    type Store = Self;
    type Key = TitleKey;
    type Draft = TitleDraft;
    type Changes = TitleChanges;

    fn get(key: TitleKey, _ctx: &ToolCtx) -> BoxFuture<'_, anyhow::Result<Self>> {
        Box::pin(async move { title(&key.id).await })
    }

    fn create(draft: TitleDraft, ctx: &ToolCtx) -> BoxFuture<'_, anyhow::Result<Mutation<Self>>> {
        Box::pin(async move {
            let title_text = draft.title.unwrap_or_default();
            if draft.external_ids.is_empty() && title_text.trim().is_empty() {
                return Err(OrcaError::invalid_field(
                    "externalIds",
                    "name the title with an external id or a title",
                ));
            }
            let unit = MediaUnit {
                media_type: draft.media_type,
                identity: MediaIdentity {
                    title: title_text,
                    year: None,
                    external_ids: draft
                        .external_ids
                        .iter()
                        .map(media::identity::canonicalize)
                        .collect(),
                    series: None,
                },
                variants: Vec::new(),
                sources: Vec::new(),
                downloaded_by: Vec::new(),
                served_by: Vec::new(),
            };
            let key = stable_key(&unit);
            if ctx.dry_run() {
                return Ok(Mutation::planned(
                    Self::TOOLS.create.name,
                    Self::NAME,
                    &key,
                    format!(
                        "every {} acquirer would be asked to want `{key}`",
                        draft.media_type.as_str()
                    ),
                    "create",
                ));
            }
            let quality = QualityPolicy {
                preferred: draft.prefer,
                reject: draft.reject,
                upgrade_until_met: false,
            };
            want(draft.media_type, unit.identity, quality, draft.search_now).await?;
            let id = db::stable_ids::identified(KEY, [key.as_str()])?
                .remove(&key)
                .ok_or_else(|| OrcaError::internal(format!("title `{key}` has no id")))?;
            Ok(Mutation::Applied {
                value: refreshed(&id).await?,
            })
        })
    }

    fn patch(
        key: TitleKey,
        changes: TitleChanges,
        ctx: &ToolCtx,
    ) -> BoxFuture<'_, anyhow::Result<Mutation<Self>>> {
        Box::pin(async move {
            let current = title(&key.id).await?;
            if ctx.dry_run() {
                return Ok(Mutation::planned(
                    Self::TOOLS.patch.name,
                    Self::NAME,
                    key.id.as_str(),
                    format!("title `{}` would change as given", current.title),
                    "set",
                ));
            }
            apply(&current, changes).await?;
            Ok(Mutation::Applied {
                value: refreshed(&key.id).await?,
            })
        })
    }

    fn delete(key: TitleKey, ctx: &ToolCtx) -> BoxFuture<'_, anyhow::Result<Mutation<Self>>> {
        Box::pin(async move {
            let current = title(&key.id).await?;
            if ctx.dry_run() {
                return Ok(Mutation::planned(
                    Self::TOOLS.delete.name,
                    Self::NAME,
                    key.id.as_str(),
                    format!(
                        "no acquirer would want `{}`; held copies are kept",
                        current.title
                    ),
                    "delete",
                ));
            }
            skip(current.media_type, identity(&current)).await?;
            CACHE.refresh(KEY, fetch).await;
            Ok(Mutation::Applied { value: current })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ext(source: &str, id: &str) -> ExternalId {
        ExternalId {
            source: source.to_owned(),
            id: id.to_owned(),
        }
    }

    fn named(title: &str, ids: Vec<ExternalId>) -> MediaIdentity {
        MediaIdentity {
            title: title.to_owned(),
            year: None,
            external_ids: ids,
            series: None,
        }
    }

    #[test]
    fn identities_match_on_a_shared_external_id_or_on_title_without_ids() {
        assert!(same(
            &named("A", vec![ext("tvdb", "1"), ext("imdb", "tt2")]),
            &named("B", vec![ext("tvdb", "1")])
        ));
        assert!(!same(
            &named("A", vec![ext("tvdb", "1")]),
            &named("A", vec![ext("tvdb", "2")])
        ));
        assert!(same(&named("Dune", vec![]), &named("dune", vec![])));
    }

    #[test]
    fn a_metadata_field_needs_key_and_value() {
        let f = metadata_field("series_index=2").expect("parses");
        assert_eq!((f.key.as_str(), f.value.as_str()), ("series_index", "2"));
        assert!(metadata_field("nope").is_err());
    }

    #[test]
    fn only_a_failed_request_degrades_a_title() {
        assert_eq!(request_health(None, "x").state, HealthState::Ok);
        assert_eq!(
            request_health(Some(RequestState::Wanted), "x").state,
            HealthState::Ok
        );
        assert_eq!(
            request_health(Some(RequestState::Failed), "x").state,
            HealthState::Degraded
        );
    }
}
