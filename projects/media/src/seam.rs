use crate::{MediaError, MediaIdentity, MediaMutation, MediaType, MediaUnit, NumberRange};
use derive::orca_async;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::{Arc, LazyLock, PoisonError, RwLock};

// ── Shared request/response types (identical across every adapter) ────────────

#[derive::snake_aliases]
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(
    description = "Quality / format policy for a request. Generic across media types: the tokens mean resolution for video (`2160p`), container/codec for audio (`m4b`, `flac`), or format for books/comics (`epub`, `cbz`). The adapter maps these onto its backend's native quality profile — orca never learns a backend's profile ids."
)]
pub struct QualityPolicy {
    #[serde(default)]
    #[schemars(
        description = "Preferred quality/format tokens, best first. Empty = backend default."
    )]
    pub preferred: Vec<String>,
    #[serde(default)]
    #[schemars(
        description = "Hard rejects — a release matching any of these is never grabbed (`[\"cam\", \"upscaled\"]`). Encodes the \"junk-edition rejection\" of #499."
    )]
    pub reject: Vec<String>,
    #[serde(default)]
    #[schemars(description = "Keep upgrading until the top preferred token is met, then stop.")]
    pub upgrade_until_met: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[schemars(
    description = "A specific release/candidate a requester found or acted on. The unit of blocklisting (#501) and the \"what's acting\" pointer inside a status."
)]
pub struct ReleaseRef {
    #[schemars(description = "Requester-local release id.")]
    pub id: String,
    #[serde(default)]
    #[schemars(
        description = "Human release title (`Book.Title.2020.RETAIL.EPUB-GRP`), when known."
    )]
    pub title: Option<String>,
    #[serde(default)]
    #[schemars(description = "Indexer/source the release came from, when known.")]
    pub source: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(
    description = "Edition/state-normalized request state. This enum is the seam's defense against the sibling-edition trap (#497): the adapter aggregates every edition/row it holds for one identity down to a SINGLE state here, so a caller never sees a false `Skipped` because status landed on a sibling row."
)]
pub enum RequestState {
    #[schemars(description = "Monitored, not yet searched.")]
    Wanted,
    #[schemars(description = "A search is in flight.")]
    Searching,
    #[schemars(description = "A release was grabbed and handed to a download client.")]
    Snatched,
    #[schemars(description = "Bytes are transferring.")]
    Downloading,
    #[schemars(description = "Completed and imported into the library.")]
    Imported,
    #[schemars(
        description = "The acquisition failed (dead torrent, aborted usenet, wrong format)."
    )]
    Failed,
    #[schemars(description = "Deliberately not wanted / ignored by the backend.")]
    Skipped,
    Unmonitored,
    #[schemars(description = "State could not be determined.")]
    Unknown,
}

impl RequestState {
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Wanted => "wanted",
            Self::Searching => "searching",
            Self::Snatched => "snatched",
            Self::Downloading => "downloading",
            Self::Imported => "imported",
            Self::Failed => "failed",
            Self::Skipped => "skipped",
            Self::Unmonitored => "unmonitored",
            Self::Unknown => "unknown",
        }
    }
}

#[derive::snake_aliases]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(
    description = "Normalized status of one request, aggregated across ALL editions/rows the backend holds for the identity. This is the canonical read the generic completeness reconcile (#496) and verified-status read (#497) consume."
)]
pub struct RequestStatus {
    pub identity: MediaIdentity,
    #[schemars(description = "Edition-normalized state (aggregated across every edition/row).")]
    pub state: RequestState,
    #[serde(default)]
    #[schemars(description = "The release currently acting for this identity, if any.")]
    pub active_release: Option<ReleaseRef>,
    #[serde(default)]
    #[schemars(
        description = "Backend-native detail for display/debug (never parsed by the brain)."
    )]
    pub detail: Option<String>,
}

#[derive::snake_aliases]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(
    description = "Args for [`Requester::add`] / [`crate::MediaBackend::want`] — add/monitor an item by identity under a policy."
)]
pub struct AddRequest {
    pub identity: MediaIdentity,
    #[serde(default)]
    pub quality: QualityPolicy,
    #[serde(default)]
    #[schemars(description = "Kick a search immediately vs monitor-only.")]
    pub search_now: bool,
    #[serde(default)]
    #[schemars(description = "Report what would change without changing it.")]
    pub dry_run: bool,
}

#[derive::snake_aliases]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(
    description = "One search candidate. The rate-limit-aware search driver (#500) and strict matcher (#499) rank/filter over these before the brain decides to grab."
)]
pub struct SearchHit {
    pub release: ReleaseRef,
    #[serde(default)]
    #[schemars(
        description = "The identity the adapter believes this hit matches, when resolvable."
    )]
    pub identity: Option<MediaIdentity>,
    #[serde(default)]
    #[schemars(description = "Quality/format token of the release (`1080p`, `epub`), when known.")]
    pub quality: Option<String>,
    #[serde(default)]
    pub size_bytes: Option<u64>,
    #[serde(default)]
    #[schemars(description = "Torrent seeders, when applicable.")]
    pub seeders: Option<u32>,
    #[serde(default)]
    #[schemars(description = "Usenet age in seconds, when applicable.")]
    pub age_secs: Option<u64>,
}

// ── LibraryServer shared types ────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case", tag = "kind", content = "value")]
#[schemars(
    description = "The target of a scan/refresh or library-state read. Uniform across every library backend — the adapter maps it onto native section/path semantics."
)]
pub enum Scope {
    #[schemars(description = "The whole library for this media type on this backend.")]
    All,
    #[schemars(description = "A specific backend-local library/section id.")]
    Library(String),
    #[schemars(description = "A single item by identity.")]
    Item(MediaIdentity),
    #[schemars(
        description = "A filesystem path — the targeted scan a post-import fulfillment fires (#502)."
    )]
    Path(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(
    description = "A grouping the server organizes: a collection, a series, or an ordered readlist. One uniform shape; `kind` distinguishes them."
)]
pub enum CollectionKind {
    #[schemars(description = "An arbitrary curated set.")]
    Collection,
    #[schemars(description = "A series/sequence (ordered by identity's `series.sequence`).")]
    Series,
    #[schemars(description = "An explicitly ordered reading/viewing order.")]
    Readlist,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[schemars(
    description = "A collection/series/readlist with its ordered members (member order is the vec order). The uniform object `collection_get`/`collection_set` speak."
)]
pub struct Collection {
    #[serde(default)]
    #[schemars(
        description = "Backend-local id. Empty on create; the backend assigns and echoes it."
    )]
    pub id: String,
    pub name: String,
    pub kind: CollectionKind,
    #[serde(default)]
    #[schemars(
        description = "Ordered members, by identity (never by backend-local item id — order and membership are identity-keyed so they survive a re-scan / re-match)."
    )]
    pub items: Vec<MediaIdentity>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[schemars(
    description = "Generic item metadata as key/value. The adapter maps keys onto native fields (`title`, `sort_title`, `series`, `series_index`, `summary`, …); orca never learns a backend's metadata schema."
)]
pub struct Metadata {
    pub identity: MediaIdentity,
    #[serde(default)]
    pub fields: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[schemars(
    description = "A lightweight library item — enough for completeness reconcile (#496) to compute owned-vs-wanted without pulling full [`crate::MediaUnit`]s."
)]
pub struct LibraryEntry {
    pub identity: MediaIdentity,
    #[serde(default)]
    #[schemars(description = "Backend-local item id, for targeted follow-up ops.")]
    pub id: Option<String>,
    #[serde(default)]
    #[schemars(
        description = "Quality/format editions the server holds for this item (mirrors [`crate::Variant::quality`]: `2160p`/`1080p`/`epub`/`m4b`/`cbz`). Enables multi-edition completeness (#531): keeping BOTH 4K + 1080p side by side, not just owned-or-not. Empty = the backend doesn't report editions."
    )]
    pub editions: Vec<String>,
}

#[derive::snake_aliases]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(description = "The library-state read for a scope: what the server currently holds.")]
pub struct LibraryState {
    pub item_count: u64,
    #[serde(default)]
    pub items: Vec<LibraryEntry>,
}

#[derive::snake_aliases]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(description = "Args for [`crate::MediaBackend::scan`].")]
pub struct LibraryScanRequest {
    pub scope: Scope,
    #[serde(default)]
    #[schemars(description = "Report what would be scanned without scanning.")]
    pub dry_run: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[schemars(
    description = "Args for [`crate::MediaBackend::collection_get`]. No `id` lists every collection, optionally narrowed to one `kind`."
)]
pub struct CollectionQuery {
    #[serde(default)]
    #[schemars(description = "Backend-local collection id; omit to list.")]
    pub id: Option<String>,
    #[serde(default)]
    pub kind: Option<CollectionKind>,
}

#[derive::snake_aliases]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(
    description = "Args for [`crate::MediaBackend::collection_set`]. An empty `collection.id` creates."
)]
pub struct CollectionSet {
    pub collection: Collection,
    #[serde(default)]
    pub dry_run: bool,
}

#[derive::snake_aliases]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(description = "Args for [`crate::MediaBackend::metadata_set`].")]
pub struct MetadataSet {
    pub metadata: Metadata,
    #[serde(default)]
    pub dry_run: bool,
}

#[derive::snake_aliases]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(
    description = "Args for [`crate::MediaBackend::skip`] — stop wanting an identity without removing what is already held."
)]
pub struct SkipRequest {
    pub identity: MediaIdentity,
    #[serde(default)]
    pub dry_run: bool,
}

#[derive::snake_aliases]
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(description = "Args for [`crate::MediaBackend::wanted_search`].")]
pub struct WantedSearchRequest {
    #[serde(default)]
    #[schemars(description = "Identities to search for. Empty = everything currently wanted.")]
    pub identities: Vec<MediaIdentity>,
    #[serde(default)]
    pub dry_run: bool,
}

#[derive::snake_aliases]
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(description = "Args for [`crate::MediaBackend::import_trigger`].")]
pub struct ImportRequest {
    #[serde(default)]
    #[schemars(description = "Import only this identity's completed downloads; omit for all.")]
    pub identity: Option<MediaIdentity>,
    #[serde(default)]
    pub dry_run: bool,
}

#[derive::snake_aliases]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(
    description = "Args for [`crate::MediaBackend::blocklist`] — never grab `release` again for `identity`, then re-search."
)]
pub struct BlocklistRequest {
    pub identity: MediaIdentity,
    pub release: ReleaseRef,
    #[serde(default)]
    pub dry_run: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[schemars(description = "Args for [`crate::MediaBackend::series_audit`].")]
pub struct SeriesAuditRequest {
    #[serde(default)]
    #[schemars(description = "Audit only this series (case-insensitive name); omit for all.")]
    pub series: Option<String>,
}

#[derive::snake_aliases]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(description = "Sequence completeness of one series as one backend holds it.")]
pub struct SeriesGapReport {
    pub series: String,
    #[schemars(description = "Entries held, numbered or not.")]
    pub entries: usize,
    #[schemars(description = "Missing sequence numbers, as inclusive ranges.")]
    pub missing: Vec<NumberRange>,
    pub missing_count: usize,
    #[serde(default)]
    #[schemars(description = "Titles of held entries with no parseable sequence number.")]
    pub unnumbered: Vec<String>,
    pub complete: bool,
}

#[derive::snake_aliases]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(
    description = "Args for [`crate::MediaBackend::dedupe`] — collapse duplicate copies of one identity within `scope`."
)]
pub struct DedupeRequest {
    pub scope: Scope,
    #[serde(default)]
    pub dry_run: bool,
}

#[derive::snake_aliases]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(
    description = "Args for [`crate::MediaBackend::renumber`] — rewrite a series' sequence numbers to the canonical order."
)]
pub struct RenumberRequest {
    pub series: String,
    #[serde(default)]
    pub dry_run: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[schemars(description = "One change a maintenance verb made, or would make under dry-run.")]
pub struct MaintenanceChange {
    #[serde(default)]
    pub identity: Option<MediaIdentity>,
    #[schemars(description = "Backend-chosen action word (`merge`, `delete`, `renumber`, …).")]
    pub action: String,
    #[serde(default)]
    pub detail: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[schemars(description = "Outcome of a maintenance verb (dedupe/renumber).")]
pub struct MaintenanceReport {
    #[schemars(description = "False under dry-run: `changes` is the plan, not the result.")]
    pub applied: bool,
    #[serde(default)]
    pub changes: Vec<MaintenanceChange>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[schemars(description = "Args for [`crate::MediaBackend::parity`].")]
pub struct ParityRequest {
    #[serde(default)]
    #[schemars(
        description = "Format/quality tokens every identity should be available in (`epub`, `m4b`, `1080p`). Empty = the backend's own notion of the full set."
    )]
    pub formats: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[schemars(description = "Cross-format availability of one identity.")]
pub struct ParityEntry {
    pub identity: MediaIdentity,
    #[schemars(description = "Format/quality tokens held.")]
    pub held: Vec<String>,
    #[schemars(description = "Requested tokens not held.")]
    pub missing: Vec<String>,
}

#[must_use]
pub fn series_audit_from_units(
    units: &[MediaUnit],
    req: &SeriesAuditRequest,
) -> Vec<SeriesGapReport> {
    let mut by_series: BTreeMap<String, Vec<(&MediaUnit, &crate::SeriesRef)>> = BTreeMap::new();
    for u in units {
        if let Some(s) = &u.identity.series
            && req
                .series
                .as_deref()
                .is_none_or(|want| want.eq_ignore_ascii_case(&s.name))
        {
            by_series
                .entry(s.name.to_lowercase())
                .or_default()
                .push((u, s));
        }
    }
    by_series
        .into_values()
        .filter_map(|members| {
            let series = members.first()?.1.name.clone();
            let mut numbers = Vec::new();
            let mut unnumbered = Vec::new();
            for (u, s) in &members {
                match s.sequence.as_deref().and_then(crate::parse_number) {
                    Some(n) => numbers.push(n),
                    None => unnumbered.push(u.identity.title.clone()),
                }
            }
            let gaps = crate::sequence_gaps(
                &numbers,
                crate::SeriesSize {
                    entries: members.len(),
                    expected: None,
                },
                &crate::GapPolicy::default(),
            );
            Some(SeriesGapReport {
                series,
                entries: members.len(),
                complete: gaps.missing_count == 0,
                missing: gaps.missing,
                missing_count: gaps.missing_count,
                unnumbered,
            })
        })
        .collect()
}

// ── Seam 1: Requester (WHAT to get) ──────────────────────────────────────────

#[orca_async]
pub trait Requester: Send + Sync {
    fn name(&self) -> &str;
    /// The media type this registration requests.
    fn media_type(&self) -> MediaType;

    /// Add/monitor an item by identity under a quality/format policy. Returns
    /// the normalized status after the add (typically `Wanted`/`Searching`).
    async fn add(&self, req: &AddRequest) -> Result<RequestStatus, MediaError>;

    /// Why this identity cannot be requested at all (e.g. the backend lacks an
    /// id it needs), or `None` when it can. Checked before any budget is spent.
    fn unrequestable(&self, _identity: &MediaIdentity) -> Option<String> {
        None
    }

    /// Want + search: mark a known identity wanted and run a search now,
    /// returning candidate hits. (The brain, not the adapter, decides to grab.)
    async fn search(&self, identity: &MediaIdentity) -> Result<Vec<SearchHit>, MediaError>;

    /// Edition/state-normalized status for an identity, aggregated across ALL
    /// editions/rows the backend holds (this is where #497 lives).
    async fn status(&self, identity: &MediaIdentity) -> Result<RequestStatus, MediaError>;

    /// Blocklist a bad release so it is never re-grabbed, then re-search.
    /// Breaks retry-storms (#501): duplicate-NZB loops, dead torrents.
    async fn blocklist(
        &self,
        identity: &MediaIdentity,
        release: &ReleaseRef,
    ) -> Result<RequestStatus, MediaError>;

    async fn import_trigger(&self, identity: &MediaIdentity) -> Result<MediaMutation, MediaError>;
}

// ── Seam 2: LibraryServer (serve / organize) ─────────────────────────────────

#[orca_async]
pub trait LibraryServer: Send + Sync {
    fn name(&self) -> &str;
    /// The media type this registration serves.
    fn media_type(&self) -> MediaType;

    /// Scan/refresh the given scope (whole library, section, item, or a path).
    async fn scan(&self, scope: &Scope) -> Result<MediaMutation, MediaError>;

    /// Read a collection/series/readlist by backend-local id.
    async fn collection_get(&self, id: &str) -> Result<Collection, MediaError>;

    /// Create or update a collection/series/readlist (membership + order).
    /// Empty `Collection::id` = create; the returned mutation carries the new id.
    async fn collection_set(&self, collection: &Collection) -> Result<MediaMutation, MediaError>;

    /// Read metadata for an item by identity.
    async fn metadata_get(&self, identity: &MediaIdentity) -> Result<Metadata, MediaError>;

    /// Set metadata for an item.
    async fn metadata_set(&self, metadata: &Metadata) -> Result<MediaMutation, MediaError>;

    /// Read library state (count + entries) for a scope.
    async fn library_state(&self, scope: &Scope) -> Result<LibraryState, MediaError>;
}

// ── Process-global registries (one per seam) ─────────────────────────────────

static REQUESTERS: LazyLock<RwLock<Vec<Arc<dyn Requester>>>> =
    LazyLock::new(|| RwLock::new(Vec::new()));
static SERVERS: LazyLock<RwLock<Vec<Arc<dyn LibraryServer>>>> =
    LazyLock::new(|| RwLock::new(Vec::new()));

/// Register a requester. Re-registering the same `(name, media_type)` replaces
/// the entry so a plugin reload doesn't duplicate providers.
pub fn register_requester(r: Arc<dyn Requester>) {
    let mut g = REQUESTERS.write().unwrap_or_else(PoisonError::into_inner);
    let (name, ty) = (r.name().to_owned(), r.media_type());
    if let Some(slot) = g
        .iter_mut()
        .find(|b| b.name() == name && b.media_type() == ty)
    {
        *slot = r;
    } else {
        g.push(r);
    }
}

/// Register a library server. Re-registering `(name, media_type)` replaces.
pub fn register_server(s: Arc<dyn LibraryServer>) {
    let mut g = SERVERS.write().unwrap_or_else(PoisonError::into_inner);
    let (name, ty) = (s.name().to_owned(), s.media_type());
    if let Some(slot) = g
        .iter_mut()
        .find(|b| b.name() == name && b.media_type() == ty)
    {
        *slot = s;
    } else {
        g.push(s);
    }
}

pub fn requesters_for(media_type: MediaType) -> Vec<Arc<dyn Requester>> {
    REQUESTERS
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .filter(|b| b.media_type() == media_type)
        .cloned()
        .collect()
}

/// Every registered library server for a media type.
pub fn servers_for(media_type: MediaType) -> Vec<Arc<dyn LibraryServer>> {
    SERVERS
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .filter(|b| b.media_type() == media_type)
        .cloned()
        .collect()
}

/// Look up one requester by `(name, media_type)`.
pub fn requester(name: &str, media_type: MediaType) -> Option<Arc<dyn Requester>> {
    REQUESTERS
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .find(|b| b.name() == name && b.media_type() == media_type)
        .cloned()
}

/// Look up one library server by `(name, media_type)`.
pub fn server(name: &str, media_type: MediaType) -> Option<Arc<dyn LibraryServer>> {
    SERVERS
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .find(|b| b.name() == name && b.media_type() == media_type)
        .cloned()
}

/// Deregister every requester + server registered under `name` (all media
/// types) — the unload path a plugin's domain-registration needs. Returns the
/// total count removed across both registries.
pub fn deregister(name: &str) -> usize {
    let mut removed = 0;
    {
        let mut g = REQUESTERS.write().unwrap_or_else(PoisonError::into_inner);
        let before = g.len();
        g.retain(|b| b.name() != name);
        removed += before - g.len();
    }
    {
        let mut g = SERVERS.write().unwrap_or_else(PoisonError::into_inner);
        let before = g.len();
        g.retain(|b| b.name() != name);
        removed += before - g.len();
    }
    removed
}

// ── Conformance checklist ─────────────────────────────────────────────────────

pub const CONFORMANCE: &str = "\
The checklist every adapter PR (#498, #504–#509, …) must satisfy. Kept in
source so it travels with the seam and can be linked from each adapter PR.

Adapters implement [`crate::MediaBackend`] and register it with
`Plugin::media`; every verb below is a default-`Unsupported` method the
adapter overrides and advertises as a [`crate::MediaCapability`]. Core
exposes each verb generically, so an adapter needs no bespoke tool for
anything the seam covers. [`Requester`] / [`LibraryServer`] describe the same
verb sets for in-process registration.

Every adapter conforms iff:
1. It exposes seam-covered functionality ONLY through the trait — no bespoke
   public verb duplicating one.
2. Identity is passed as [`MediaIdentity`] (external ids); the adapter maps to
   its backend's native id internally. No backend id crosses the seam inbound.
3. Every mutating verb honours its request's `dry_run`: report, change nothing.
4. Rotating-auth backends refresh internally; auth never leaks.

An acquirer (`downloaded_by`) additionally conforms iff:
1. Status (`want` / `skip` / `blocklist` / `wanted_list`) aggregates across
   EVERY edition/row for the identity into one [`RequestState`] (#497).
2. Searching never auto-grabs on the brain's behalf beyond the backend's own
   wanted-search semantics.
3. `blocklist` both records the bad release AND re-searches (anti-retry, #501).
4. Quality/format intent is [`QualityPolicy`] tokens; the adapter maps to its
   native quality profile. Backends never leak profile ids.

A library server (`served_by`) additionally conforms iff:
1. `scan(Scope::Path)` does a TARGETED scan (post-import tail, #502), not a
   full-library rescan.
2. Collections/series/reading lists are identity-keyed (`Collection::items`
   are [`MediaIdentity`]), so membership survives a re-match/re-scan.
3. `metadata_*` speak the generic k/v [`Metadata`]; the adapter maps keys.
4. A backend advertising `units` gets `series_audit` for free; override it
   only when the backend knows series sizes or numbering the units do not carry.
";

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ExternalId;

    fn id(title: &str, isbn: &str) -> MediaIdentity {
        MediaIdentity {
            title: title.into(),
            year: None,
            external_ids: vec![ExternalId {
                source: "isbn".into(),
                id: isbn.into(),
            }],
            series: None,
        }
    }

    // A minimal conforming requester, proving the trait is object-safe and
    // implementable with the uniform verb set only.
    struct FakeReq;
    #[orca_async]
    impl Requester for FakeReq {
        fn name(&self) -> &'static str {
            "fake"
        }
        fn media_type(&self) -> MediaType {
            MediaType::Ebooks
        }
        async fn add(&self, req: &AddRequest) -> Result<RequestStatus, MediaError> {
            Ok(RequestStatus {
                identity: req.identity.clone(),
                state: RequestState::Wanted,
                active_release: None,
                detail: None,
            })
        }
        async fn search(&self, _identity: &MediaIdentity) -> Result<Vec<SearchHit>, MediaError> {
            Ok(vec![])
        }
        async fn status(&self, identity: &MediaIdentity) -> Result<RequestStatus, MediaError> {
            Ok(RequestStatus {
                identity: identity.clone(),
                state: RequestState::Imported,
                active_release: None,
                detail: None,
            })
        }
        async fn blocklist(
            &self,
            identity: &MediaIdentity,
            _release: &ReleaseRef,
        ) -> Result<RequestStatus, MediaError> {
            Ok(RequestStatus {
                identity: identity.clone(),
                state: RequestState::Searching,
                active_release: None,
                detail: None,
            })
        }
        async fn import_trigger(
            &self,
            _identity: &MediaIdentity,
        ) -> Result<MediaMutation, MediaError> {
            Ok(MediaMutation {
                ok: true,
                message: None,
            })
        }
    }

    struct FakeSrv;
    #[orca_async]
    impl LibraryServer for FakeSrv {
        fn name(&self) -> &'static str {
            "fake-srv"
        }
        fn media_type(&self) -> MediaType {
            MediaType::Ebooks
        }
        async fn scan(&self, _scope: &Scope) -> Result<MediaMutation, MediaError> {
            Ok(MediaMutation {
                ok: true,
                message: None,
            })
        }
        async fn collection_get(&self, id: &str) -> Result<Collection, MediaError> {
            Ok(Collection {
                id: id.into(),
                name: "s".into(),
                kind: CollectionKind::Series,
                items: vec![],
            })
        }
        async fn collection_set(&self, _c: &Collection) -> Result<MediaMutation, MediaError> {
            Ok(MediaMutation {
                ok: true,
                message: None,
            })
        }
        async fn metadata_get(&self, identity: &MediaIdentity) -> Result<Metadata, MediaError> {
            Ok(Metadata {
                identity: identity.clone(),
                fields: BTreeMap::new(),
            })
        }
        async fn metadata_set(&self, _m: &Metadata) -> Result<MediaMutation, MediaError> {
            Ok(MediaMutation {
                ok: true,
                message: None,
            })
        }
        async fn library_state(&self, _scope: &Scope) -> Result<LibraryState, MediaError> {
            Ok(LibraryState {
                item_count: 0,
                items: vec![],
            })
        }
    }

    #[tokio::test]
    async fn registries_dedupe_and_lookup_by_identity() {
        register_requester(Arc::new(FakeReq));
        register_requester(Arc::new(FakeReq)); // same (name, type) → replace
        register_server(Arc::new(FakeSrv));

        assert_eq!(requesters_for(MediaType::Ebooks).len(), 1);
        assert_eq!(servers_for(MediaType::Ebooks).len(), 1);
        assert!(requester("fake", MediaType::Ebooks).is_some());
        assert!(server("fake-srv", MediaType::Ebooks).is_some());
        assert!(requester("fake", MediaType::Comics).is_none());

        // The uniform verbs are callable over the trait object.
        let r = requester("fake", MediaType::Ebooks).unwrap();
        let st = r.status(&id("Dune", "9780441172719")).await.unwrap();
        assert_eq!(st.state, RequestState::Imported);

        assert_eq!(deregister("fake"), 1);
        assert_eq!(deregister("fake-srv"), 1);
        assert_eq!(requesters_for(MediaType::Ebooks).len(), 0);
    }
}
