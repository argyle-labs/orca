use crate::{MediaError, MediaIdentity, MediaMutation, MediaType, MediaUnit, NumberRange};
use std::collections::BTreeMap;

#[orca_macros::object(
    aliases = snake,
    eq,
    default,
    description = "Quality / format policy for a request. Generic across media types: the tokens mean resolution for video (`2160p`), container/codec for audio (`m4b`, `flac`), or format for books/comics (`epub`, `cbz`). The adapter maps these onto its backend's native quality profile — orca never learns a backend's profile ids.",
)]
pub struct QualityPolicy {
    #[orca(
        default,
        description = "Preferred quality/format tokens, best first. Empty = backend default."
    )]
    pub preferred: Vec<String>,
    #[orca(
        default,
        description = "Hard rejects — a release matching any of these is never grabbed (`[\"cam\", \"upscaled\"]`). Encodes the \"junk-edition rejection\" of #499."
    )]
    pub reject: Vec<String>,
    #[orca(
        default,
        description = "Keep upgrading until the top preferred token is met, then stop."
    )]
    pub upgrade_until_met: bool,
}

#[orca_macros::object(
    eq,
    verbatim,
    description = "A specific release/candidate a requester found or acted on. The unit of blocklisting (#501) and the \"what's acting\" pointer inside a status."
)]
pub struct ReleaseRef {
    #[orca(description = "Requester-local release id.")]
    pub id: String,
    #[orca(description = "Human release title (`Book.Title.2020.RETAIL.EPUB-GRP`), when known.")]
    pub title: Option<String>,
    #[orca(description = "Indexer/source the release came from, when known.")]
    pub source: Option<String>,
}

#[orca_macros::object(
    args,
    copy,
    eq,
    hash,
    rename_all = "snake_case",
    description = "Edition/state-normalized request state. This enum is the seam's defense against the sibling-edition trap (#497): the adapter aggregates every edition/row it holds for one identity down to a SINGLE state here, so a caller never sees a false `Skipped` because status landed on a sibling row."
)]
pub enum RequestState {
    #[orca(description = "Monitored, not yet searched.")]
    Wanted,
    #[orca(description = "A search is in flight.")]
    Searching,
    #[orca(description = "A release was grabbed and handed to a download client.")]
    Snatched,
    #[orca(description = "Bytes are transferring.")]
    Downloading,
    #[orca(description = "Completed and imported into the library.")]
    Imported,
    #[orca(description = "The acquisition failed (dead torrent, aborted usenet, wrong format).")]
    Failed,
    #[orca(description = "Deliberately not wanted / ignored by the backend.")]
    Skipped,
    Unmonitored,
    #[orca(description = "State could not be determined.")]
    Unknown,
}

#[orca_macros::object(
    aliases = snake,
    eq,
    description = "Normalized status of one request, aggregated across ALL editions/rows the backend holds for the identity. This is the canonical read the generic completeness reconcile (#496) and verified-status read (#497) consume.",
)]
pub struct RequestStatus {
    pub identity: MediaIdentity,
    #[orca(description = "Edition-normalized state (aggregated across every edition/row).")]
    pub state: RequestState,
    #[orca(description = "The release currently acting for this identity, if any.")]
    pub active_release: Option<ReleaseRef>,
    #[orca(description = "Backend-native detail for display/debug (never parsed by the brain).")]
    pub detail: Option<String>,
}

#[orca_macros::object(
    aliases = snake,
    eq,
    description = "Args for [`crate::MediaBackend::want`] — add/monitor an item by identity under a policy.",
)]
pub struct AddRequest {
    pub identity: MediaIdentity,
    #[orca(default)]
    pub quality: QualityPolicy,
    #[orca(default, description = "Kick a search immediately vs monitor-only.")]
    pub search_now: bool,
    #[orca(default, description = "Report what would change without changing it.")]
    pub dry_run: bool,
}

#[orca_macros::object(
    aliases = snake,
    eq,
    description = "One search candidate. The rate-limit-aware search driver (#500) and strict matcher (#499) rank/filter over these before the brain decides to grab.",
)]
pub struct SearchHit {
    pub release: ReleaseRef,
    #[orca(description = "The identity the adapter believes this hit matches, when resolvable.")]
    pub identity: Option<MediaIdentity>,
    #[orca(description = "Quality/format token of the release (`1080p`, `epub`), when known.")]
    pub quality: Option<String>,
    pub size_bytes: Option<u64>,
    #[orca(description = "Torrent seeders, when applicable.")]
    pub seeders: Option<u32>,
    #[orca(description = "Usenet age in seconds, when applicable.")]
    pub age_secs: Option<u64>,
}

#[orca_macros::object(
    eq,
    rename_all = "snake_case",
    description = "The target of a scan/refresh or library-state read. Uniform across every library backend — the adapter maps it onto native section/path semantics."
)]
#[orca(tag = "kind", content = "value")]
pub enum Scope {
    #[orca(description = "The whole library for this media type on this backend.")]
    All,
    #[orca(description = "A specific backend-local library/section id.")]
    Library(String),
    #[orca(description = "A single item by identity.")]
    Item(MediaIdentity),
    #[orca(
        description = "A filesystem path — the targeted scan a post-import fulfillment fires (#502)."
    )]
    Path(String),
}

#[orca_macros::object(
    copy,
    eq,
    rename_all = "snake_case",
    description = "A grouping the server organizes: a collection, a series, or an ordered readlist. One uniform shape; `kind` distinguishes them."
)]
pub enum CollectionKind {
    #[orca(description = "An arbitrary curated set.")]
    Collection,
    #[orca(description = "A series/sequence (ordered by identity's `series.sequence`).")]
    Series,
    #[orca(description = "An explicitly ordered reading/viewing order.")]
    Readlist,
    #[orca(description = "A listening/viewing playlist; with a `rule` the server fills it.")]
    Playlist,
}

#[orca_macros::object(
    eq,
    verbatim,
    description = "A collection/series/readlist with its ordered members (member order is the vec order). The uniform object `collection_get`/`collection_set` speak."
)]
pub struct Collection {
    #[orca(
        default,
        description = "Backend-local id. Empty on create; the backend assigns and echoes it."
    )]
    pub id: String,
    pub name: String,
    pub kind: CollectionKind,
    #[orca(
        default,
        description = "Ordered members, by identity (never by backend-local item id — order and membership are identity-keyed so they survive a re-scan / re-match)."
    )]
    pub items: Vec<MediaIdentity>,
    #[orca(
        default,
        description = "Server-side filter that picks members itself (a smart playlist or collection), in the backend's own rule syntax. `items` is ignored while set."
    )]
    pub rule: Option<String>,
}

#[orca_macros::object(
    eq,
    verbatim,
    description = "Generic item metadata as key/value. The adapter maps keys onto native fields (`title`, `sort_title`, `series`, `series_index`, `summary`, …); orca never learns a backend's metadata schema."
)]
pub struct Metadata {
    pub identity: MediaIdentity,
    #[orca(default)]
    pub fields: BTreeMap<String, String>,
}

#[orca_macros::object(
    eq,
    verbatim,
    description = "A lightweight library item — enough for completeness reconcile (#496) to compute owned-vs-wanted without pulling full [`crate::MediaUnit`]s."
)]
pub struct LibraryEntry {
    pub identity: MediaIdentity,
    #[orca(description = "Backend-local item id, for targeted follow-up ops.")]
    pub id: Option<String>,
    #[orca(
        default,
        description = "Quality/format editions the server holds for this item (mirrors [`crate::Variant::quality`]: `2160p`/`1080p`/`epub`/`m4b`/`cbz`). Enables multi-edition completeness (#531): keeping BOTH 4K + 1080p side by side, not just owned-or-not. Empty = the backend doesn't report editions."
    )]
    pub editions: Vec<String>,
}

#[orca_macros::object(
    aliases = snake,
    eq,
    description = "The library-state read for a scope: what the server currently holds.",
)]
pub struct LibraryState {
    pub item_count: u64,
    #[orca(default)]
    pub items: Vec<LibraryEntry>,
}

#[orca_macros::object(aliases = snake, eq, description = "Args for [`crate::MediaBackend::scan`].")]
pub struct MediaScanRequest {
    pub scope: Scope,
    #[orca(
        default,
        description = "Report what would be scanned without scanning."
    )]
    pub dry_run: bool,
}

#[orca_macros::object(
    eq,
    default,
    verbatim,
    description = "Args for [`crate::MediaBackend::collection_get`]. No `id` lists every collection, optionally narrowed to one `kind`."
)]
pub struct CollectionQuery {
    #[orca(description = "Backend-local collection id; omit to list.")]
    pub id: Option<String>,
    pub kind: Option<CollectionKind>,
}

#[orca_macros::object(
    aliases = snake,
    eq,
    description = "Args for [`crate::MediaBackend::collection_set`]. An empty `collection.id` creates.",
)]
pub struct CollectionSet {
    pub collection: Collection,
    #[orca(default)]
    pub dry_run: bool,
}

#[orca_macros::object(
    aliases = snake,
    eq,
    description = "Args for [`crate::MediaBackend::collection_delete`].",
)]
pub struct CollectionDelete {
    #[orca(description = "Backend-local collection id.")]
    pub id: String,
    #[orca(default)]
    pub dry_run: bool,
}

#[orca_macros::object(
    aliases = snake,
    eq,
    description = "Args for [`crate::MediaBackend::grab`]: hand one release from [`crate::MediaBackend::release_search`] to a download client.",
)]
pub struct GrabRequest {
    pub identity: MediaIdentity,
    pub release: ReleaseRef,
    #[orca(
        default,
        description = "Download client by name; omit for the backend's default."
    )]
    pub download_client: Option<String>,
    #[orca(default)]
    pub dry_run: bool,
}

#[orca_macros::object(
    aliases = snake,
    eq,
    description = "Args for [`crate::MediaBackend::metadata_set`].",
)]
pub struct MetadataSet {
    pub metadata: Metadata,
    #[orca(default)]
    pub dry_run: bool,
}

#[orca_macros::object(
    aliases = snake,
    eq,
    description = "Args for [`crate::MediaBackend::skip`] — stop wanting an identity without removing what is already held.",
)]
pub struct SkipRequest {
    pub identity: MediaIdentity,
    #[orca(default)]
    pub dry_run: bool,
}

#[orca_macros::object(
    aliases = snake,
    eq,
    default,
    description = "Args for [`crate::MediaBackend::wanted_search`].",
)]
pub struct WantedSearchRequest {
    #[orca(
        default,
        description = "Identities to search for. Empty = everything currently wanted."
    )]
    pub identities: Vec<MediaIdentity>,
    #[orca(default)]
    pub dry_run: bool,
}

#[orca_macros::object(
    aliases = snake,
    eq,
    default,
    description = "Args for [`crate::MediaBackend::import_trigger`].",
)]
pub struct ImportRequest {
    #[orca(description = "Import only this identity's completed downloads; omit for all.")]
    pub identity: Option<MediaIdentity>,
    #[orca(default)]
    pub dry_run: bool,
}

#[orca_macros::object(
    aliases = snake,
    eq,
    description = "Args for [`crate::MediaBackend::blocklist`] — never grab `release` again for `identity`, then re-search.",
)]
pub struct BlocklistRequest {
    pub identity: MediaIdentity,
    pub release: ReleaseRef,
    #[orca(default)]
    pub dry_run: bool,
}

#[orca_macros::object(
    eq,
    default,
    verbatim,
    description = "Args for [`crate::MediaBackend::series_audit`]."
)]
pub struct SeriesAuditRequest {
    #[orca(description = "Audit only this series (case-insensitive name); omit for all.")]
    pub series: Option<String>,
}

#[orca_macros::object(
    aliases = snake,
    eq,
    description = "Sequence completeness of one series as one backend holds it.",
)]
pub struct SeriesGapReport {
    pub series: String,
    #[orca(description = "Entries held, numbered or not.")]
    pub entries: usize,
    #[orca(description = "Missing sequence numbers, as inclusive ranges.")]
    pub missing: Vec<NumberRange>,
    pub missing_count: usize,
    #[orca(
        default,
        description = "Titles of held entries with no parseable sequence number."
    )]
    pub unnumbered: Vec<String>,
    pub complete: bool,
}

#[orca_macros::object(
    aliases = snake,
    eq,
    description = "Args for [`crate::MediaBackend::dedupe`] — collapse duplicate copies of one identity within `scope`.",
)]
pub struct DedupeRequest {
    pub scope: Scope,
    #[orca(default)]
    pub dry_run: bool,
}

#[orca_macros::object(
    aliases = snake,
    eq,
    description = "Args for [`crate::MediaBackend::renumber`] — rewrite a series' sequence numbers to the canonical order.",
)]
pub struct RenumberRequest {
    pub series: String,
    #[orca(default)]
    pub dry_run: bool,
}

#[orca_macros::object(
    eq,
    verbatim,
    description = "One change a maintenance verb made, or would make under dry-run."
)]
pub struct MaintenanceChange {
    pub identity: Option<MediaIdentity>,
    #[orca(description = "Backend-chosen action word (`merge`, `delete`, `renumber`, …).")]
    pub action: String,
    pub detail: Option<String>,
}

#[orca_macros::object(
    eq,
    verbatim,
    description = "Outcome of a maintenance verb (dedupe/renumber)."
)]
pub struct MaintenanceReport {
    #[orca(description = "False under dry-run: `changes` is the plan, not the result.")]
    pub applied: bool,
    #[orca(default)]
    pub changes: Vec<MaintenanceChange>,
}

#[orca_macros::object(
    eq,
    default,
    verbatim,
    description = "Args for [`crate::MediaBackend::parity`]."
)]
pub struct ParityRequest {
    #[orca(
        default,
        description = "Format/quality tokens every identity should be available in (`epub`, `m4b`, `1080p`). Empty = the backend's own notion of the full set."
    )]
    pub formats: Vec<String>,
}

#[orca_macros::object(
    eq,
    verbatim,
    description = "Cross-format availability of one identity."
)]
pub struct ParityEntry {
    pub identity: MediaIdentity,
    #[orca(description = "Format/quality tokens held.")]
    pub held: Vec<String>,
    #[orca(description = "Requested tokens not held.")]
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

pub const CONFORMANCE: &str = "\
The checklist every adapter PR (#498, #504–#509, …) must satisfy. Kept in
source so it travels with the seam and can be linked from each adapter PR.

Adapters implement [`crate::MediaBackend`] and register it with
`Plugin::media`; every verb below is a default-`Unsupported` method the
adapter overrides and advertises as a [`crate::MediaCapability`]. Core
exposes each verb generically, so an adapter needs no bespoke tool for
anything the seam covers.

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
