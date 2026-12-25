use derive::orca_async;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::sync::{Arc, LazyLock, PoisonError, RwLock};
use thiserror::Error;

pub mod identity;
pub use identity::{
    ComicVineIdError, IdSource, canonical_external_id, comicvine_volume_id, comicvine_volume_ids,
    normalize_id, parse_guid,
};

pub mod reconcile;
pub use reconcile::{
    GapAction, MediaReconcilePlan, ReconcileOutcome, SkipReason, compute_gaps, reconcile_series,
};

pub mod seam;
pub use seam::{
    AddRequest, BlocklistRequest, Collection, CollectionKind, CollectionQuery, CollectionSet,
    DedupeRequest, ImportRequest, LibraryEntry, LibraryScanRequest, LibraryServer, LibraryState,
    MaintenanceChange, MaintenanceReport, Metadata, MetadataSet, ParityEntry, ParityRequest,
    QualityPolicy, ReleaseRef, RenumberRequest, RequestState, RequestStatus, Requester, Scope,
    SearchHit, SeriesAuditRequest, SeriesGapReport, SkipRequest, WantedSearchRequest,
    series_audit_from_units,
};

pub mod status;
pub use status::{RawStatusRow, best_state};

pub mod matching;
pub use matching::{
    Check, MatchCandidate, MatchPolicy, MatchResult, MatchTarget, RejectReason, Verdict,
};

pub mod blocklist;
pub use blocklist::{BlocklistPolicy, BlocklistRecommendation, FailureRow, recommend_blocklist};
pub mod search_driver;
pub use search_driver::{
    Budget, MIN_REQUEST_PACE, RateState, SearchDecision, SearchPolicy, WaitReason, plan_search,
};
pub mod editions;
pub use editions::{EditionGap, EditionPolicy, compute_edition_gaps};
pub mod diff_reconcile;
pub use diff_reconcile::{DiffResult, diff_new_gaps, identity_key};
pub mod audit;
pub use audit::{
    AuditItem, AuditSummary, BoundError, Bounds, Include, Selection, SeriesAudit, SeriesEntry,
    SeriesHeader, StatusCount, decimal, parse_number, select, wantable,
};
pub mod series_add;
pub use series_add::{
    Pending, Poll, SeriesAddPlan, SeriesAddReport, SeriesManager, SeriesRow, SeriesView, add_series,
};
pub mod filename;
pub use filename::{
    ArchiveContainer, ComicFilename, ComicKey, NumberEdge, NumberKind, ParsedNumber,
    ReleaseTagging, SourceCut, SourceRank, comic_key, digital_tier, is_generic, is_mobile,
    is_release_tag, name_numbers, normalize_series, prefix_key, same_comic, similarity, split_year,
    tag_year,
};
pub mod sequence;
pub use sequence::{
    Fractional, GapPolicy, GapStart, NumberRange, SeqNumber, SequenceGaps, SeriesSize,
    SparsePolicy, sequence_gaps,
};

// ── Domain model ─────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(
    description = "The media *type* axis — carried on `BackendDef::kind`. This is the primary axis the aggregation surface groups by (`media.detail --media-type audiobooks`)."
)]
pub enum MediaType {
    Movies,
    Tv,
    Music,
    Podcasts,
    Audiobooks,
    Ebooks,
    Comics,
}

impl MediaType {
    /// Canonical wire string (matches `#[serde(rename_all = "snake_case")]`).
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Movies => "movies",
            Self::Tv => "tv",
            Self::Music => "music",
            Self::Podcasts => "podcasts",
            Self::Audiobooks => "audiobooks",
            Self::Ebooks => "ebooks",
            Self::Comics => "comics",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(
    description = "The role a backend plays *for a given media type* — the second axis of the domain. A backend may play both (rare, e.g. plex serves and can request)."
)]
pub enum MediaRole {
    #[schemars(description = "Acquirer: searches for and downloads/queues this media type.")]
    DownloadedBy,
    #[schemars(description = "Server/player-backend: serves/streams this media type to devices.")]
    ServedBy,
}

impl MediaRole {
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::DownloadedBy => "downloaded_by",
            Self::ServedBy => "served_by",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(
    description = "Capability strings a backend advertises (domain-interpreted). Carries both the role markers and the concrete verbs; the media crate parses them off `BackendDef::capabilities`. Role markers (`DownloadedBy`/`ServedBy`) double as capabilities so a backend's role set is derivable from `capabilities()` alone, mirroring how the `web` domain rides existing `BackendDef` axes with no new ABI field."
)]
pub enum MediaCapability {
    // Role markers.
    DownloadedBy,
    ServedBy,
    // served_by verbs.
    #[schemars(description = "Return reachable base URL(s) for device setup.")]
    Url,
    #[schemars(description = "Return per-user credentials (orca-managed) for device setup.")]
    Credentials,
    // Shared library verbs.
    #[schemars(description = "Enumerate the backend's library for this media type.")]
    List,
    #[schemars(description = "Free-text search (acquisition or library lookup).")]
    Search,
    #[schemars(description = "Add an item to the library (queue a download / import a file).")]
    LibraryAdd,
    #[schemars(description = "Remove an item from the library.")]
    LibraryRemove,
    #[schemars(description = "Re-match / fix an item's metadata identity.")]
    FixMatch,
    #[schemars(description = "Report acquisition/library status.")]
    Status,
    #[schemars(
        description = "Contribute this backend's partial [`MediaUnit`] view (identity + variants + how it serves them) for cross-backend convergence."
    )]
    Units,
    #[schemars(
        description = "Re-read ONE item from disk after an acquirer mutated its path. Scoped to the affected item deliberately: a whole-library refresh is minutes of IO per PROPER upgrade, and upgrades are routine."
    )]
    Rescan,
    #[schemars(description = "Scan/refresh a scope (whole library, section, item, or path).")]
    Scan,
    #[schemars(description = "Read and write collections, series and reading lists.")]
    Collections,
    #[schemars(description = "Read and write an item's generic key/value metadata.")]
    Metadata,
    #[schemars(description = "Report what the library holds for a scope.")]
    LibraryState,
    #[schemars(description = "Mark an identity wanted (monitor, optionally search now).")]
    Want,
    #[schemars(description = "Stop wanting an identity.")]
    Skip,
    #[schemars(description = "List every identity currently wanted, with its status.")]
    WantedList,
    #[schemars(description = "Run a search for wanted identities.")]
    WantedSearch,
    #[schemars(description = "Import completed-but-unimported downloads.")]
    ImportTrigger,
    #[schemars(description = "Blocklist a bad release and re-search.")]
    Blocklist,
    #[schemars(
        description = "Report sequence gaps per series. Implied by `units` unless overridden."
    )]
    SeriesAudit,
    #[schemars(description = "Collapse duplicate copies of one identity.")]
    Dedupe,
    #[schemars(description = "Rewrite a series' sequence numbers to the canonical order.")]
    Renumber,
    #[schemars(description = "Report cross-format availability per identity.")]
    Parity,
}

/// Previous name of [`MediaCapability`], kept until every out-of-tree plugin
/// has been rebuilt against the new name.
pub type Capability = MediaCapability;

impl MediaCapability {
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::DownloadedBy => "downloaded_by",
            Self::ServedBy => "served_by",
            Self::Url => "url",
            Self::Credentials => "credentials",
            Self::List => "list",
            Self::Search => "search",
            Self::LibraryAdd => "library_add",
            Self::LibraryRemove => "library_remove",
            Self::FixMatch => "fix_match",
            Self::Status => "status",
            Self::Units => "units",
            Self::Rescan => "rescan",
            Self::Scan => "scan",
            Self::Collections => "collections",
            Self::Metadata => "metadata",
            Self::LibraryState => "library_state",
            Self::Want => "want",
            Self::Skip => "skip",
            Self::WantedList => "wanted_list",
            Self::WantedSearch => "wanted_search",
            Self::ImportTrigger => "import_trigger",
            Self::Blocklist => "blocklist",
            Self::SeriesAudit => "series_audit",
            Self::Dedupe => "dedupe",
            Self::Renumber => "renumber",
            Self::Parity => "parity",
        }
    }
}

#[derive::snake_aliases]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(
    description = "A descriptor row for one registered media backend — the `media.*` list view."
)]
pub struct MediaProvider {
    #[schemars(description = "App identity (`audiobookshelf`, `lazylibrarian`, `plex`).")]
    pub name: String,
    #[schemars(description = "The media type this registration handles.")]
    pub media_type: MediaType,
    #[schemars(description = "Roles this backend plays for the type.")]
    pub roles: Vec<MediaRole>,
    #[schemars(description = "Verbs advertised.")]
    pub capabilities: Vec<MediaCapability>,
    #[schemars(description = "Non-secret base endpoint for display (`http://192.0.2.6:13378`).")]
    pub endpoint: String,
}

/// Previous name of [`MediaProvider`], kept until every out-of-tree plugin
/// has been rebuilt against the new name.
pub type Provider = MediaProvider;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[schemars(
    description = "A reachable URL for a served-by backend, for device setup. `primary` is the best guess; `alternates` are additional reachable paths (LAN, tailscale, FQDN)."
)]
pub struct MediaUrl {
    pub primary: String,
    #[serde(default)]
    pub alternates: Vec<String>,
}

#[derive::snake_aliases]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(
    description = "Per-user credentials for a served-by backend, so a device can be set up. The password is a [`SecretRef`] the secrets domain resolves — the media backend never inlines a plaintext secret. orca owns/propagates the actual value."
)]
pub struct MediaCredentials {
    #[schemars(description = "The username orca manages for this user on this backend.")]
    pub username: String,
    #[serde(default)]
    #[schemars(
        description = "Reference to the password secret (resolved via the secrets domain), if the backend uses a password. Never a plaintext value on the wire."
    )]
    pub password_ref: Option<SecretRef>,
    #[schemars(description = "Reachable URL(s) to point the device at.")]
    pub url: MediaUrl,
}

pub use utils::secret::SecretRef;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[schemars(
    description = "One item in a media library / search result. Deliberately minimal + generic across types; type-specific detail rides `extra`."
)]
pub struct MediaItem {
    #[schemars(description = "Backend-local id (library item id, download id).")]
    pub id: String,
    #[schemars(description = "Display title.")]
    pub title: String,
    #[serde(default)]
    #[schemars(
        description = "Owning-backend-defined status (`downloaded`/`wanted`/`missing`/…), free text."
    )]
    pub status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Filesystem path the backend believes this item's media lives at, as the backend sees it.\n\nExists so a library row can be checked against the filesystem at all: a server whose DB points at a file that no longer exists reports the item as present and healthy right up until playback fails with `Error opening input: No such file or directory`. Without a path on the model there is nothing to compare, so that check was not expressible.\n\n`None` is normal and not a defect — plenty of backends address items by id and never expose a path (and [`Source`] carries a stream/share URL, which is not one). An absent path means \"unknown\", never \"missing\", so a consumer must skip such rows rather than report them broken. Paths are also backend-local: a container's `/media/x.mkv` need not resolve in orca's namespace, so only the owning backend can judge existence."
    )]
    pub path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[schemars(description = "Outcome of a library mutation (add/remove/fix-match).")]
pub struct MediaMutation {
    pub ok: bool,
    #[serde(default)]
    pub message: Option<String>,
}

// ── Path invalidation: the acquirer→server seam ──────────────────────────────
//
// An acquirer replacing a file with a PROPER/REPACK release leaves every library
// server pointing at the old name — the bytes are there, the row is stale, and
// playback dies with `Error opening input: No such file or directory`. The
// acquirer is the only component that knows the path changed, so it must say so;
// this is that message, travelling the `served_by` half of the capability graph.

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(
    description = "How an acquirer mutated the file — enough for a server to decide whether to re-read, re-locate, or forget the item."
)]
pub enum PathChange {
    #[schemars(description = "Upgraded in place under a new name (the PROPER/REPACK case).")]
    Replaced,
    #[schemars(description = "Same bytes, new name (a rename/organize pass).")]
    Renamed,
    #[schemars(description = "Gone with no successor — the library row is now orphaned.")]
    Deleted,
    #[schemars(description = "New file with no predecessor (a fresh import).")]
    Added,
}

impl PathChange {
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Replaced => "replaced",
            Self::Renamed => "renamed",
            Self::Deleted => "deleted",
            Self::Added => "added",
        }
    }
}

// Sent daemon -> plugin. Wire stays snake_case until every media plugin is
// re-released: an older plugin drops `externalIds`/`oldPath`/`newPath` and
// rescans nothing. camelCase is accepted.
#[derive::camel_aliases]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[schemars(
    description = "Which item to rescan, carrying BOTH locators because backends disagree on how they address an item: some refresh a path subtree, while identity-keyed servers only know external ids. Either locator alone is enough to act on — see [`RescanTarget::is_addressable`] — so an acquirer supplies whatever it has rather than the intersection."
)]
pub struct RescanTarget {
    #[schemars(description = "What changed. `Deleted` means \"drop/re-locate\", not \"re-read\".")]
    pub change: PathChange,
    #[serde(default)]
    #[schemars(description = "Identity locator: canonical external ids of the affected work.")]
    pub external_ids: Vec<ExternalId>,
    #[serde(default)]
    #[schemars(
        description = "Path locator, pre-mutation. Present for `Replaced`/`Renamed`/`Deleted` — this is the string a stale library row still holds, so it is what a path-keyed backend matches on."
    )]
    pub old_path: Option<String>,
    #[serde(default)]
    #[schemars(
        description = "Path locator, post-mutation. Present for `Replaced`/`Renamed`/`Added`."
    )]
    pub new_path: Option<String>,
    #[serde(default)]
    #[schemars(
        description = "Human-readable title, for logs and for backends that can only fuzzy-match. Never a locator on its own."
    )]
    pub title: Option<String>,
}

impl RescanTarget {
    /// True when at least one locator is present. A target with neither cannot
    /// name an item, so fanning it out would degrade into a full-library refresh
    /// on every backend — exactly what this seam exists to avoid.
    #[must_use]
    pub const fn is_addressable(&self) -> bool {
        !self.external_ids.is_empty() || self.old_path.is_some() || self.new_path.is_some()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(
    description = "Per-backend result of one path-invalidation fan-out. A backend that refused or was unreachable is a row here, not a failed call."
)]
pub struct RescanOutcome {
    #[schemars(description = "Backend app name that was asked.")]
    pub provider: String,
    #[schemars(description = "Whether that backend accepted and performed the rescan.")]
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Backend-supplied detail on success.")]
    pub message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Non-fatal failure from this one backend.")]
    pub error: Option<String>,
}

// ── Media unit: the convergence object ───────────────────────────────────────
//
// A MediaUnit is the canonical identity of a piece of media plus EVERYTHING about
// it: what it is (identity), its concrete variants (variants — resolutions,
// formats, subtitle/audio tracks), where the bytes live (locations), and who
// serves it and how (sources — an app stream and/or a raw file over SMB/NFS).
// This is the convergence of the media-server, storage, and series layers into
// one holistic object. A movie + its subtitles is ONE unit; a 4K + a 1080p copy
// is ONE unit; the same title served by Plex AND over NFS is ONE unit.

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[schemars(
    description = "One external identifier that canonicalizes the work. The MERGE KEY: two variants sharing any `(source, id)` are the same unit."
)]
pub struct ExternalId {
    #[schemars(
        description = "Id namespace (`tmdb` / `imdb` / `tvdb` / `musicbrainz` / `isbn` / `comicvine` / `audible_asin` / …)."
    )]
    pub source: String,
    pub id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[schemars(
    description = "A series/sequence position, tying a unit to the cross-format reading-order convergence (e.g. Stormlight #1). Kept generic across media types."
)]
pub struct SeriesRef {
    pub name: String,
    #[serde(default)]
    pub sequence: Option<String>,
}

#[derive::snake_aliases]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(description = "What a unit IS — the identity every variant resolves to.")]
pub struct MediaIdentity {
    pub title: String,
    #[serde(default)]
    pub year: Option<u16>,
    #[serde(default)]
    #[schemars(
        description = "Canonical external ids — the cross-server/\u{200B}cross-format merge keys."
    )]
    pub external_ids: Vec<ExternalId>,
    #[serde(default)]
    #[schemars(description = "Series/sequence position, when part of a series.")]
    pub series: Option<SeriesRef>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(description = "Kind of a media track within a variant.")]
pub enum TrackKind {
    Video,
    Audio,
    #[schemars(description = "Subtitles — part of the SAME unit as the video they accompany.")]
    Subtitle,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[schemars(description = "One track (video / audio / subtitle) of a variant.")]
pub struct Track {
    pub kind: TrackKind,
    #[serde(default)]
    #[schemars(description = "BCP-47/ISO language tag when known (`en`, `es`).")]
    pub language: Option<String>,
    #[serde(default)]
    #[schemars(
        description = "Embedded in the container vs a sidecar file (e.g. an external `.srt`)."
    )]
    pub embedded: bool,
    #[serde(default)]
    #[schemars(description = "Sidecar file location, when the track is a separate file.")]
    pub location: Option<Location>,
}

#[derive::snake_aliases]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(
    description = "Where bytes physically live — a reference into the storage domain. The same variant may exist in several locations (replicated across shares/hosts)."
)]
pub struct Location {
    #[serde(default)]
    #[schemars(
        description = "Storage-domain provider name backing this path (`nfs` / `smb`), when known."
    )]
    pub storage_backend: Option<String>,
    #[serde(default)]
    #[schemars(description = "Host the path is realized on, when known.")]
    pub host: Option<String>,
    #[schemars(description = "Absolute path to the file on that storage.")]
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[schemars(
    description = "One concrete manifestation of a unit: a quality/format variant plus its tracks and where it lives. A 4K copy and a 1080p copy are two variants of one unit."
)]
pub struct Variant {
    #[serde(default)]
    #[schemars(
        description = "Quality/edition marker (`2160p` / `1080p` / `FLAC` / `epub` / `cbz`)."
    )]
    pub quality: Option<String>,
    #[serde(default)]
    #[schemars(description = "Container/format (`mkv` / `m4b` / `epub`).")]
    pub container: Option<String>,
    #[serde(default)]
    #[schemars(
        description = "Tracks (video/audio/subtitle) — subtitles included here belong to this unit."
    )]
    pub tracks: Vec<Track>,
    #[serde(default)]
    #[schemars(description = "Physical location(s) of this variant's bytes.")]
    pub locations: Vec<Location>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(description = "How a unit is served.")]
pub enum SourceKind {
    #[schemars(
        description = "Streamed/transcoded by a media-server app (Plex/Jellyfin/Navidrome/ABS/…)."
    )]
    AppStream,
    #[schemars(
        description = "Served as a raw file over a storage protocol (SMB/NFS) — the file share is itself a way this unit is served."
    )]
    FileShare,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[schemars(
    description = "One way a unit is served: by which server/share, over which method, at what URL."
)]
pub struct Source {
    pub method: SourceKind,
    #[schemars(
        description = "The server app name (`plex`) or storage backend name (`smb`) doing the source."
    )]
    pub by: String,
    #[serde(default)]
    #[schemars(
        description = "Stream URL or share URL (`smb://host/share/path`, `nfs://host:/export/path`)."
    )]
    pub url: Option<String>,
}

#[derive::snake_aliases]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(
    description = "THE convergence object: a canonical piece of media with everything known about it — what it is, its variants (resolutions/formats/tracks), where the bytes live, and who serves it and how. Assembled by merging each backend's partial view (see [`merge_units`]) by [`MediaIdentity`] external ids."
)]
pub struct MediaUnit {
    pub media_type: MediaType,
    pub identity: MediaIdentity,
    #[serde(default)]
    pub variants: Vec<Variant>,
    #[serde(default)]
    pub sources: Vec<Source>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(
        description = "Acquirer app name(s) that actually contributed a view of THIS unit — the per-unit half of the relation, which the media-type registration cannot answer (\"sonarr can acquire tv\" ≠ \"sonarr got this episode\")."
    )]
    pub downloaded_by: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(
        description = "Server app name(s) that actually hold/serve THIS unit. Narrower than `sources`, which also carries method+url and raw file-share sourcing."
    )]
    pub served_by: Vec<String>,
}

#[must_use]
pub fn merge_units(partials: Vec<MediaUnit>) -> Vec<MediaUnit> {
    use std::collections::HashMap;
    let mut units: Vec<MediaUnit> = Vec::new();
    let mut by_ext: HashMap<(String, String), usize> = HashMap::new();
    let mut by_fallback: HashMap<(MediaType, String, Option<u16>), usize> = HashMap::new();

    for mut p in partials {
        p.identity.external_ids = canonical_ids(&p.identity.external_ids);
        let mut target = p
            .identity
            .external_ids
            .iter()
            .find_map(|e| by_ext.get(&(e.source.clone(), e.id.clone())).copied());
        let fb_key = (
            p.media_type,
            p.identity.title.to_lowercase(),
            p.identity.year,
        );
        if target.is_none()
            && p.identity.external_ids.is_empty()
            && let Some(&i) = by_fallback.get(&fb_key)
        {
            target = Some(i);
        }

        let idx = target.unwrap_or_else(|| {
            units.push(MediaUnit {
                media_type: p.media_type,
                identity: p.identity.clone(),
                variants: Vec::new(),
                sources: Vec::new(),
                downloaded_by: Vec::new(),
                served_by: Vec::new(),
            });
            units.len() - 1
        });

        for e in &p.identity.external_ids {
            by_ext.insert((e.source.clone(), e.id.clone()), idx);
        }
        by_fallback.entry(fb_key).or_insert(idx);

        if let Some(u) = units.get_mut(idx) {
            absorb(u, p);
        }
    }
    units
}

fn canonical_ids(ids: &[ExternalId]) -> Vec<ExternalId> {
    let mut seen: Vec<ExternalId> = Vec::with_capacity(ids.len());
    for e in ids {
        let c = identity::canonicalize(e);
        if !seen.contains(&c) {
            seen.push(c);
        }
    }
    seen
}

fn push_new<T: PartialEq>(into: &mut Vec<T>, from: Vec<T>) {
    for item in from {
        if !into.contains(&item) {
            into.push(item);
        }
    }
}

fn absorb(u: &mut MediaUnit, p: MediaUnit) {
    if u.identity.year.is_none() {
        u.identity.year = p.identity.year;
    }
    if u.identity.series.is_none() {
        u.identity.series.clone_from(&p.identity.series);
    }
    push_new(&mut u.identity.external_ids, p.identity.external_ids);
    push_new(&mut u.variants, p.variants);
    push_new(&mut u.sources, p.sources);
    push_new(&mut u.downloaded_by, p.downloaded_by);
    push_new(&mut u.served_by, p.served_by);
}

/// Errors a media backend op can produce.
#[derive(Debug, Error)]
pub enum MediaError {
    #[error("transport error: {0}")]
    Transport(String),
    #[error("capability not supported by backend `{0}`: {1:?}")]
    Unsupported(String, MediaCapability),
    #[error("not found: {0}")]
    NotFound(String),
    #[error("{0}")]
    Other(String),
}

// ── Adapter trait ─────────────────────────────────────────────────────────────

#[orca_async]
pub trait MediaBackend: Send + Sync {
    /// App identity (`audiobookshelf`). Registry key is `(name, media_type)`.
    fn name(&self) -> &str;
    /// The media type this registration handles.
    fn media_type(&self) -> MediaType;
    /// Capabilities advertised (includes the role markers).
    fn capabilities(&self) -> Vec<MediaCapability>;
    /// Non-secret base endpoint for display.
    fn endpoint(&self) -> String;

    /// Roles derived from capabilities (the role markers).
    fn roles(&self) -> Vec<MediaRole> {
        let mut r = Vec::new();
        let caps = self.capabilities();
        if caps.contains(&MediaCapability::DownloadedBy) {
            r.push(MediaRole::DownloadedBy);
        }
        if caps.contains(&MediaCapability::ServedBy) {
            r.push(MediaRole::ServedBy);
        }
        r
    }

    fn supports(&self, cap: MediaCapability) -> bool {
        self.capabilities().contains(&cap)
    }

    /// Descriptor row for the list view. Default builds it from the accessors.
    fn provider(&self) -> MediaProvider {
        MediaProvider {
            name: self.name().to_owned(),
            media_type: self.media_type(),
            roles: self.roles(),
            capabilities: self.capabilities(),
            endpoint: self.endpoint(),
        }
    }

    // ── served_by verbs ──
    /// Reachable URL(s) for device setup.
    async fn url(&self) -> Result<MediaUrl, MediaError> {
        Err(MediaError::Unsupported(
            self.name().into(),
            MediaCapability::Url,
        ))
    }
    /// Per-user credentials (orca-managed) for device setup.
    async fn credentials(&self, _user: &str) -> Result<MediaCredentials, MediaError> {
        Err(MediaError::Unsupported(
            self.name().into(),
            MediaCapability::Credentials,
        ))
    }

    // ── library / acquisition verbs ──
    async fn list(&self) -> Result<Vec<MediaItem>, MediaError> {
        Err(MediaError::Unsupported(
            self.name().into(),
            MediaCapability::List,
        ))
    }
    async fn search(&self, _query: &str) -> Result<Vec<MediaItem>, MediaError> {
        Err(MediaError::Unsupported(
            self.name().into(),
            MediaCapability::Search,
        ))
    }
    async fn library_add(&self, _item_ref: &str) -> Result<MediaMutation, MediaError> {
        Err(MediaError::Unsupported(
            self.name().into(),
            MediaCapability::LibraryAdd,
        ))
    }
    async fn library_remove(&self, _item_id: &str) -> Result<MediaMutation, MediaError> {
        Err(MediaError::Unsupported(
            self.name().into(),
            MediaCapability::LibraryRemove,
        ))
    }
    async fn fix_match(
        &self,
        _item_id: &str,
        _target_ref: &str,
    ) -> Result<MediaMutation, MediaError> {
        Err(MediaError::Unsupported(
            self.name().into(),
            MediaCapability::FixMatch,
        ))
    }

    /// This backend's partial [`MediaUnit`] view: the units it knows about, each
    /// carrying the identity, variants, and sources THIS backend can see.
    /// Core merges these across all backends (see [`merge_units`]) into canonical
    /// units. A media server contributes its stream sources + metadata identity;
    /// a storage backend would contribute file locations + a `FileShare` source.
    async fn units(&self) -> Result<Vec<MediaUnit>, MediaError> {
        Err(MediaError::Unsupported(
            self.name().into(),
            MediaCapability::Units,
        ))
    }

    /// Re-read ONE item whose path an acquirer just mutated. A `served_by` verb:
    /// the server locates the item by whichever locator in [`RescanTarget`] it
    /// understands and refreshes just that item, never the whole library.
    async fn rescan(&self, _target: &RescanTarget) -> Result<MediaMutation, MediaError> {
        Err(MediaError::Unsupported(
            self.name().into(),
            MediaCapability::Rescan,
        ))
    }

    async fn scan(&self, _req: &LibraryScanRequest) -> Result<MediaMutation, MediaError> {
        Err(MediaError::Unsupported(
            self.name().into(),
            MediaCapability::Scan,
        ))
    }
    async fn collection_get(
        &self,
        _query: &CollectionQuery,
    ) -> Result<Vec<Collection>, MediaError> {
        Err(MediaError::Unsupported(
            self.name().into(),
            MediaCapability::Collections,
        ))
    }
    async fn collection_set(&self, _req: &CollectionSet) -> Result<MediaMutation, MediaError> {
        Err(MediaError::Unsupported(
            self.name().into(),
            MediaCapability::Collections,
        ))
    }
    async fn metadata_get(&self, _identity: &MediaIdentity) -> Result<Metadata, MediaError> {
        Err(MediaError::Unsupported(
            self.name().into(),
            MediaCapability::Metadata,
        ))
    }
    async fn metadata_set(&self, _req: &MetadataSet) -> Result<MediaMutation, MediaError> {
        Err(MediaError::Unsupported(
            self.name().into(),
            MediaCapability::Metadata,
        ))
    }
    async fn library_state(&self, _scope: &Scope) -> Result<LibraryState, MediaError> {
        Err(MediaError::Unsupported(
            self.name().into(),
            MediaCapability::LibraryState,
        ))
    }
    async fn want(&self, _req: &AddRequest) -> Result<RequestStatus, MediaError> {
        Err(MediaError::Unsupported(
            self.name().into(),
            MediaCapability::Want,
        ))
    }
    async fn skip(&self, _req: &SkipRequest) -> Result<RequestStatus, MediaError> {
        Err(MediaError::Unsupported(
            self.name().into(),
            MediaCapability::Skip,
        ))
    }
    async fn wanted_list(&self) -> Result<Vec<RequestStatus>, MediaError> {
        Err(MediaError::Unsupported(
            self.name().into(),
            MediaCapability::WantedList,
        ))
    }
    async fn wanted_search(&self, _req: &WantedSearchRequest) -> Result<MediaMutation, MediaError> {
        Err(MediaError::Unsupported(
            self.name().into(),
            MediaCapability::WantedSearch,
        ))
    }
    async fn import_trigger(&self, _req: &ImportRequest) -> Result<MediaMutation, MediaError> {
        Err(MediaError::Unsupported(
            self.name().into(),
            MediaCapability::ImportTrigger,
        ))
    }
    async fn blocklist(&self, _req: &BlocklistRequest) -> Result<RequestStatus, MediaError> {
        Err(MediaError::Unsupported(
            self.name().into(),
            MediaCapability::Blocklist,
        ))
    }
    async fn series_audit(
        &self,
        req: &SeriesAuditRequest,
    ) -> Result<Vec<SeriesGapReport>, MediaError> {
        Ok(series_audit_from_units(&self.units().await?, req))
    }
    async fn dedupe(&self, _req: &DedupeRequest) -> Result<MaintenanceReport, MediaError> {
        Err(MediaError::Unsupported(
            self.name().into(),
            MediaCapability::Dedupe,
        ))
    }
    async fn renumber(&self, _req: &RenumberRequest) -> Result<MaintenanceReport, MediaError> {
        Err(MediaError::Unsupported(
            self.name().into(),
            MediaCapability::Renumber,
        ))
    }
    async fn parity(&self, _req: &ParityRequest) -> Result<Vec<ParityEntry>, MediaError> {
        Err(MediaError::Unsupported(
            self.name().into(),
            MediaCapability::Parity,
        ))
    }
}

// ── Process-global registry ─────────────────────────────────────────────────

static GLOBAL: LazyLock<RwLock<Vec<Arc<dyn MediaBackend>>>> =
    LazyLock::new(|| RwLock::new(Vec::new()));

/// Registry key: an app is identified per media type, so `(name, media_type)` is
/// the identity — plex registers separately for movies, tv, and music.
fn same_identity(a: &dyn MediaBackend, name: &str, ty: MediaType) -> bool {
    a.name() == name && a.media_type() == ty
}

/// Register a media backend. Re-registering the same `(name, media_type)`
/// replaces the entry so a reload doesn't duplicate providers.
pub fn register_backend(backend: Arc<dyn MediaBackend>) {
    let mut g = GLOBAL.write().unwrap_or_else(PoisonError::into_inner);
    let (name, ty) = (backend.name().to_owned(), backend.media_type());
    if let Some(slot) = g.iter_mut().find(|b| same_identity(b.as_ref(), &name, ty)) {
        *slot = backend;
    } else {
        g.push(backend);
    }
}

/// Snapshot of every registered backend.
pub fn backends() -> Vec<Arc<dyn MediaBackend>> {
    GLOBAL
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

/// Look up a single backend by `(name, media_type)`.
pub fn backend(name: &str, media_type: MediaType) -> Option<Arc<dyn MediaBackend>> {
    GLOBAL
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .find(|b| same_identity(b.as_ref(), name, media_type))
        .cloned()
}

/// Deregister every backend registered under `name` (across all media types),
/// the unload path a plugin's domain-registration needs. Returns count removed.
pub fn deregister_backend(name: &str) -> usize {
    let mut g = GLOBAL.write().unwrap_or_else(PoisonError::into_inner);
    let before = g.len();
    g.retain(|b| b.name() != name);
    before - g.len()
}

/// Descriptor rows for every registered provider — the `media.list` view.
#[must_use]
pub fn providers() -> Vec<MediaProvider> {
    backends().iter().map(|b| b.provider()).collect()
}

/// Backends that DOWNLOAD `media_type` — the `downloadedBy` half of `media.detail`.
#[must_use]
pub fn downloaders_for(media_type: MediaType) -> Vec<Arc<dyn MediaBackend>> {
    backends()
        .into_iter()
        .filter(|b| b.media_type() == media_type && b.roles().contains(&MediaRole::DownloadedBy))
        .collect()
}

/// Backends that SERVE `media_type` — the `servedBy` half of `media.detail`.
#[must_use]
pub fn servers_for(media_type: MediaType) -> Vec<Arc<dyn MediaBackend>> {
    backends()
        .into_iter()
        .filter(|b| b.media_type() == media_type && b.roles().contains(&MediaRole::ServedBy))
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[schemars(
    description = "A library row whose media file is gone — the item a server still advertises as playable but cannot open."
)]
pub struct StaleRow {
    #[schemars(description = "Backend-local item id, for addressing the fix.")]
    pub id: String,
    pub title: String,
    #[schemars(description = "The path the backend's DB holds, which does not exist.")]
    pub path: String,
}

impl StaleRow {
    /// The [`RescanTarget`] that repairs this row, for feeding straight into
    /// [`notify_path_invalidated`]. `Deleted` rather than `Replaced`: the file is
    /// gone with no successor known, so the server must drop or re-locate the
    /// item, not re-read a path that will fail again.
    #[must_use]
    pub fn as_rescan_target(&self) -> RescanTarget {
        RescanTarget {
            change: PathChange::Deleted,
            external_ids: Vec::new(),
            old_path: Some(self.path.clone()),
            new_path: None,
            title: Some(self.title.clone()),
        }
    }
}

/// Find library rows pointing at files that no longer exist.
///
/// The counterpart to [`notify_path_invalidated`]: that one is *pushed* by an
/// acquirer at the moment it mutates a file, which catches everything going
/// forward but nothing already broken. This is the *sweep* for the backlog, and
/// for the cases no acquirer ever announced — a hand-deleted file, a failed
/// import, a share that vanished mid-write.
///
/// `exists` is injected rather than calling the filesystem, because paths here
/// are **backend-local**: a containerised server's `/media/x.mkv` need not
/// resolve in orca's namespace, so only the owning backend can judge existence.
/// It also makes the classification testable without a filesystem.
///
/// Rows with no path are skipped, never reported. [`MediaItem::path`] is `None`
/// for every backend that addresses items by id, and treating unknown as missing
/// would flag an entire healthy library.
pub fn stale_library_rows(items: &[MediaItem], exists: impl Fn(&str) -> bool) -> Vec<StaleRow> {
    items
        .iter()
        .filter_map(|i| {
            let path = i.path.as_deref()?;
            // A blank path is malformed data, not a missing file. Reporting it as
            // stale would send an operator hunting for a file that was never named.
            if path.trim().is_empty() || exists(path) {
                return None;
            }
            Some(StaleRow {
                id: i.id.clone(),
                title: i.title.clone(),
                path: path.to_owned(),
            })
        })
        .collect()
}

/// THE path-invalidation event: an acquirer mutated a file, so tell everyone who
/// serves this media type to re-read that one item.
///
/// This is deliberately a fan-out over the capability graph rather than per-app
/// webhook wiring — `served_by` ∧ [`MediaCapability::Rescan`] already names exactly the
/// set that needs telling, so a new library server opts in by advertising the
/// capability and no acquirer changes. `downloaded_by`-only backends are never
/// asked: an acquirer holds no library rows to invalidate.
///
/// Failures are collected, never propagated. One unreachable server must not stop
/// the others from being told, and an empty result (nothing registered, or nothing
/// advertising `Rescan`) is a legitimate success.
pub async fn notify_path_invalidated(
    media_type: MediaType,
    target: &RescanTarget,
) -> Vec<RescanOutcome> {
    let mut out = Vec::new();
    for b in servers_for(media_type) {
        if !b.supports(MediaCapability::Rescan) {
            continue;
        }
        out.push(match b.rescan(target).await {
            Ok(m) => RescanOutcome {
                provider: b.name().to_owned(),
                ok: m.ok,
                message: m.message,
                error: None,
            },
            Err(e) => RescanOutcome {
                provider: b.name().to_owned(),
                ok: false,
                message: None,
                error: Some(e.to_string()),
            },
        });
    }
    out
}

// ── Host-side loaded-plugin proxy + FFI seam (in-process only) ────────────────

#[cfg(feature = "in-process")]
pub type InvokeThunk = Arc<
    dyn Fn(&str, String, Option<utils::invocation_scope::BackendCall>) -> Result<String, MediaError>
        + Send
        + Sync
        + 'static,
>;

#[cfg(feature = "in-process")]
pub fn register_from_def(
    name: String,
    kind: &str,
    endpoint: String,
    capabilities: &[String],
    invoke: InvokeThunk,
) -> Result<(), MediaError> {
    let media_type = parse_media_type(kind)?;
    let capabilities = capabilities
        .iter()
        .map(|c| parse_capability(c))
        .collect::<Result<Vec<_>, _>>()?;
    register_backend(Arc::new(MediaProxy {
        name,
        media_type,
        endpoint,
        capabilities,
        invoke,
    }));
    Ok(())
}

#[cfg(feature = "in-process")]
fn parse_media_type(s: &str) -> Result<MediaType, MediaError> {
    match s {
        "movies" => Ok(MediaType::Movies),
        "tv" => Ok(MediaType::Tv),
        "music" => Ok(MediaType::Music),
        "podcasts" => Ok(MediaType::Podcasts),
        "audiobooks" => Ok(MediaType::Audiobooks),
        "ebooks" => Ok(MediaType::Ebooks),
        "comics" => Ok(MediaType::Comics),
        other => Err(MediaError::Other(format!("unknown media type `{other}`"))),
    }
}

#[cfg(feature = "in-process")]
fn parse_capability(s: &str) -> Result<MediaCapability, MediaError> {
    match s {
        "downloaded_by" => Ok(MediaCapability::DownloadedBy),
        "served_by" => Ok(MediaCapability::ServedBy),
        "url" => Ok(MediaCapability::Url),
        "credentials" => Ok(MediaCapability::Credentials),
        "list" => Ok(MediaCapability::List),
        "search" => Ok(MediaCapability::Search),
        "library_add" => Ok(MediaCapability::LibraryAdd),
        "library_remove" => Ok(MediaCapability::LibraryRemove),
        "fix_match" => Ok(MediaCapability::FixMatch),
        "status" => Ok(MediaCapability::Status),
        "units" => Ok(MediaCapability::Units),
        "rescan" => Ok(MediaCapability::Rescan),
        "scan" => Ok(MediaCapability::Scan),
        "collections" => Ok(MediaCapability::Collections),
        "metadata" => Ok(MediaCapability::Metadata),
        "library_state" => Ok(MediaCapability::LibraryState),
        "want" => Ok(MediaCapability::Want),
        "skip" => Ok(MediaCapability::Skip),
        "wanted_list" => Ok(MediaCapability::WantedList),
        "wanted_search" => Ok(MediaCapability::WantedSearch),
        "import_trigger" => Ok(MediaCapability::ImportTrigger),
        "blocklist" => Ok(MediaCapability::Blocklist),
        "series_audit" => Ok(MediaCapability::SeriesAudit),
        "dedupe" => Ok(MediaCapability::Dedupe),
        "renumber" => Ok(MediaCapability::Renumber),
        "parity" => Ok(MediaCapability::Parity),
        other => Err(MediaError::Other(format!(
            "unknown media capability `{other}` — this plugin declares a capability \
             orca {orca} does not implement, which normally means it was built \
             against a newer orca than this host runs. Install a plugin release built \
             for this orca, or update orca first (#605).",
            orca = utils::build_info::version()
        ))),
    }
}

/// A [`MediaBackend`] backed by a subprocess plugin reached over the JSON-proxy
/// wire. Each async trait method serializes its args, offloads the synchronous
/// [`InvokeThunk`] onto `spawn_blocking`, and deserializes the JSON result.
#[cfg(feature = "in-process")]
struct MediaProxy {
    name: String,
    media_type: MediaType,
    endpoint: String,
    capabilities: Vec<MediaCapability>,
    invoke: InvokeThunk,
}

#[cfg(feature = "in-process")]
impl MediaProxy {
    async fn call<A, R>(&self, op: &'static str, args: A) -> Result<R, MediaError>
    where
        A: Serialize,
        R: serde::de::DeserializeOwned,
    {
        let args_json = serde_json::to_string(&args)
            .map_err(|e| MediaError::Other(format!("encode `{op}` args: {e}")))?;
        let invoke = Arc::clone(&self.invoke);
        let call = utils::invocation_scope::capture("media", &self.name);
        let out = tokio::task::spawn_blocking(move || invoke(op, args_json, call))
            .await
            .map_err(|e| MediaError::Transport(format!("`{op}` proxy task failed: {e}")))??;
        serde_json::from_str(&out)
            .map_err(|e| MediaError::Other(format!("decode `{op}` result: {e}")))
    }
}

#[cfg(feature = "in-process")]
#[orca_async]
impl MediaBackend for MediaProxy {
    fn name(&self) -> &str {
        &self.name
    }
    fn media_type(&self) -> MediaType {
        self.media_type
    }
    fn capabilities(&self) -> Vec<MediaCapability> {
        self.capabilities.clone()
    }
    fn endpoint(&self) -> String {
        self.endpoint.clone()
    }

    async fn url(&self) -> Result<MediaUrl, MediaError> {
        self.call("url", ()).await
    }
    async fn credentials(&self, user: &str) -> Result<MediaCredentials, MediaError> {
        self.call(
            "credentials",
            CredentialsArgs {
                user: user.to_owned(),
            },
        )
        .await
    }
    async fn list(&self) -> Result<Vec<MediaItem>, MediaError> {
        self.call("list", ()).await
    }
    async fn search(&self, query: &str) -> Result<Vec<MediaItem>, MediaError> {
        self.call(
            "search",
            SearchArgs {
                query: query.to_owned(),
            },
        )
        .await
    }
    async fn library_add(&self, item_ref: &str) -> Result<MediaMutation, MediaError> {
        self.call(
            "library_add",
            ItemRefArg {
                item_ref: item_ref.to_owned(),
            },
        )
        .await
    }
    async fn library_remove(&self, item_id: &str) -> Result<MediaMutation, MediaError> {
        self.call(
            "library_remove",
            ItemIdArg {
                item_id: item_id.to_owned(),
            },
        )
        .await
    }
    async fn fix_match(
        &self,
        item_id: &str,
        target_ref: &str,
    ) -> Result<MediaMutation, MediaError> {
        self.call(
            "fix_match",
            FixMatchArgs {
                item_id: item_id.to_owned(),
                target_ref: target_ref.to_owned(),
            },
        )
        .await
    }
    async fn units(&self) -> Result<Vec<MediaUnit>, MediaError> {
        self.call("units", ()).await
    }
    async fn rescan(&self, target: &RescanTarget) -> Result<MediaMutation, MediaError> {
        self.call(
            "rescan",
            RescanArgs {
                target: target.clone(),
            },
        )
        .await
    }
    async fn scan(&self, req: &LibraryScanRequest) -> Result<MediaMutation, MediaError> {
        self.call("scan", req).await
    }
    async fn collection_get(&self, query: &CollectionQuery) -> Result<Vec<Collection>, MediaError> {
        self.call("collection_get", query).await
    }
    async fn collection_set(&self, req: &CollectionSet) -> Result<MediaMutation, MediaError> {
        self.call("collection_set", req).await
    }
    async fn metadata_get(&self, identity: &MediaIdentity) -> Result<Metadata, MediaError> {
        self.call(
            "metadata_get",
            IdentityArg {
                identity: identity.clone(),
            },
        )
        .await
    }
    async fn metadata_set(&self, req: &MetadataSet) -> Result<MediaMutation, MediaError> {
        self.call("metadata_set", req).await
    }
    async fn library_state(&self, scope: &Scope) -> Result<LibraryState, MediaError> {
        self.call(
            "library_state",
            ScopeArg {
                scope: scope.clone(),
            },
        )
        .await
    }
    async fn want(&self, req: &AddRequest) -> Result<RequestStatus, MediaError> {
        self.call("want", req).await
    }
    async fn skip(&self, req: &SkipRequest) -> Result<RequestStatus, MediaError> {
        self.call("skip", req).await
    }
    async fn wanted_list(&self) -> Result<Vec<RequestStatus>, MediaError> {
        self.call("wanted_list", ()).await
    }
    async fn wanted_search(&self, req: &WantedSearchRequest) -> Result<MediaMutation, MediaError> {
        self.call("wanted_search", req).await
    }
    async fn import_trigger(&self, req: &ImportRequest) -> Result<MediaMutation, MediaError> {
        self.call("import_trigger", req).await
    }
    async fn blocklist(&self, req: &BlocklistRequest) -> Result<RequestStatus, MediaError> {
        self.call("blocklist", req).await
    }
    async fn dedupe(&self, req: &DedupeRequest) -> Result<MaintenanceReport, MediaError> {
        self.call("dedupe", req).await
    }
    async fn renumber(&self, req: &RenumberRequest) -> Result<MaintenanceReport, MediaError> {
        self.call("renumber", req).await
    }
    async fn parity(&self, req: &ParityRequest) -> Result<Vec<ParityEntry>, MediaError> {
        self.call("parity", req).await
    }
    async fn series_audit(
        &self,
        req: &SeriesAuditRequest,
    ) -> Result<Vec<SeriesGapReport>, MediaError> {
        if self.supports(MediaCapability::SeriesAudit) {
            return self.call("series_audit", req).await;
        }
        Ok(series_audit_from_units(&self.units().await?, req))
    }
}

// ── Wire-arg structs (shared by proxy encode + dispatch decode) ───────────────

#[derive(Serialize, Deserialize)]
struct CredentialsArgs {
    user: String,
}
#[derive(Serialize, Deserialize)]
struct SearchArgs {
    query: String,
}
#[derive(Serialize, Deserialize)]
struct ItemRefArg {
    item_ref: String,
}
#[derive(Serialize, Deserialize)]
struct ItemIdArg {
    item_id: String,
}
#[derive(Serialize, Deserialize)]
struct FixMatchArgs {
    item_id: String,
    target_ref: String,
}
/// Wrapped rather than passed bare so the op can grow siblings (e.g. a `reason`)
/// without breaking already-deployed plugins.
#[derive(Serialize, Deserialize)]
struct RescanArgs {
    target: RescanTarget,
}
#[derive(Serialize, Deserialize)]
struct IdentityArg {
    identity: MediaIdentity,
}
#[derive(Serialize, Deserialize)]
struct ScopeArg {
    scope: Scope,
}

#[expect(
    clippy::disallowed_types,
    reason = "erased-invoke dispatch seam: plugin wire JSON in and out"
)]
pub async fn dispatch_op(
    backend: &dyn MediaBackend,
    op: &str,
    args: serde_json::Value,
) -> Result<serde_json::Value, serde_json::Value> {
    fn enc<T: Serialize>(value: &T) -> Result<serde_json::Value, serde_json::Value> {
        serde_json::to_value(value)
            .map_err(|e| serde_json::Value::String(format!("failed to encode result: {e}")))
    }
    fn dec<T: serde::de::DeserializeOwned>(
        op: &str,
        args: serde_json::Value,
    ) -> Result<T, serde_json::Value> {
        serde_json::from_value(args)
            .map_err(|e| serde_json::Value::String(format!("invalid `{op}` args: {e}")))
    }
    fn err<E: std::fmt::Display>(e: E) -> serde_json::Value {
        serde_json::Value::String(e.to_string())
    }
    macro_rules! req {
        ($method:ident, $args:ty) => {{
            let a: $args = dec(op, args)?;
            enc(&backend.$method(&a).await.map_err(err)?)
        }};
    }

    match op {
        "url" => enc(&backend.url().await.map_err(err)?),
        "credentials" => {
            let a: CredentialsArgs = dec(op, args)?;
            enc(&backend.credentials(&a.user).await.map_err(err)?)
        }
        "list" => enc(&backend.list().await.map_err(err)?),
        "search" => {
            let a: SearchArgs = dec(op, args)?;
            enc(&backend.search(&a.query).await.map_err(err)?)
        }
        "library_add" => {
            let a: ItemRefArg = dec(op, args)?;
            enc(&backend.library_add(&a.item_ref).await.map_err(err)?)
        }
        "library_remove" => {
            let a: ItemIdArg = dec(op, args)?;
            enc(&backend.library_remove(&a.item_id).await.map_err(err)?)
        }
        "fix_match" => {
            let a: FixMatchArgs = dec(op, args)?;
            enc(&backend
                .fix_match(&a.item_id, &a.target_ref)
                .await
                .map_err(err)?)
        }
        "units" => enc(&backend.units().await.map_err(err)?),
        "rescan" => {
            let a: RescanArgs = dec(op, args)?;
            enc(&backend.rescan(&a.target).await.map_err(err)?)
        }
        "scan" => req!(scan, LibraryScanRequest),
        "collection_get" => req!(collection_get, CollectionQuery),
        "collection_set" => req!(collection_set, CollectionSet),
        "metadata_get" => {
            let a: IdentityArg = dec(op, args)?;
            enc(&backend.metadata_get(&a.identity).await.map_err(err)?)
        }
        "metadata_set" => req!(metadata_set, MetadataSet),
        "library_state" => {
            let a: ScopeArg = dec(op, args)?;
            enc(&backend.library_state(&a.scope).await.map_err(err)?)
        }
        "want" => req!(want, AddRequest),
        "skip" => req!(skip, SkipRequest),
        "wanted_list" => enc(&backend.wanted_list().await.map_err(err)?),
        "wanted_search" => req!(wanted_search, WantedSearchRequest),
        "import_trigger" => req!(import_trigger, ImportRequest),
        "blocklist" => req!(blocklist, BlocklistRequest),
        "dedupe" => req!(dedupe, DedupeRequest),
        "renumber" => req!(renumber, RenumberRequest),
        "parity" => req!(parity, ParityRequest),
        "series_audit" => req!(series_audit, SeriesAuditRequest),
        other => Err(serde_json::Value::String(format!(
            "backend has no operation '{other}'"
        ))),
    }
}

#[cfg(test)]
mod merge_tests {
    use super::*;

    #[test]
    fn non_canonical_password_ref_is_rejected() {
        let v = |r: &str| serde_json::json!({"username": "u", "passwordRef": r, "url": {"primary": "http://m"}});
        assert!(serde_json::from_value::<MediaCredentials>(v("a.b")).is_ok());
        assert!(serde_json::from_value::<MediaCredentials>(v("github_token")).is_err());
    }

    /// `source_by` doubles as the contributing server name, mirroring how the
    /// unit fan-out tags each partial with the backend that produced it.
    fn unit(title: &str, src: &str, id: &str, source_by: &str) -> MediaUnit {
        MediaUnit {
            media_type: MediaType::Movies,
            identity: MediaIdentity {
                title: title.into(),
                year: Some(1999),
                external_ids: vec![ExternalId {
                    source: src.into(),
                    id: id.into(),
                }],
                series: None,
            },
            variants: Vec::new(),
            sources: vec![Source {
                method: SourceKind::AppStream,
                by: source_by.into(),
                url: None,
            }],
            downloaded_by: Vec::new(),
            served_by: vec![source_by.into()],
        }
    }

    #[test]
    fn a_snake_case_unit_from_an_older_plugin_still_decodes() {
        let u: MediaUnit = serde_json::from_str(
            r#"{"media_type":"movies","identity":{"title":"The Matrix","year":1999,
                "external_ids":[{"source":"imdb","id":"tt0133093"}]},
                "downloaded_by":["radarr"],"served_by":["plex"]}"#,
        )
        .unwrap();
        assert_eq!(u.media_type, MediaType::Movies);
        assert_eq!(u.identity.external_ids.len(), 1);
        assert_eq!(u.downloaded_by, ["radarr"]);
        assert_eq!(u.served_by, ["plex"]);
    }

    #[test]
    fn divergent_id_formats_converge_to_one_unit() {
        // Same movie, two backends: `IMDB`/bare digits vs `imdb`/tt-prefixed.
        // Pre-#409 these keyed differently and fragmented into two units; now
        // they canonicalize to the same key and merge, unioning both sources.
        let merged = merge_units(vec![
            unit("The Matrix", "IMDB", "0133093", "plex"),
            unit("the matrix", "imdb", "tt0133093", "jellyfin"),
        ]);
        assert_eq!(merged.len(), 1, "expected one converged unit");
        assert_eq!(merged[0].sources.len(), 2);
        assert_eq!(merged[0].identity.external_ids.len(), 1);
        assert_eq!(merged[0].identity.external_ids[0].id, "tt0133093");
    }

    #[test]
    fn role_contributors_union_across_backends() {
        // Level 2 of the served-by/downloaded-by relation: multi-provider per role
        // is normal, so contributors union rather than first-wins — and a repeated
        // contributor must not duplicate.
        let mut acquired = unit("The Matrix", "imdb", "tt0133093", "plex");
        acquired.served_by.clear();
        acquired.downloaded_by = vec!["radarr".into()];
        let merged = merge_units(vec![
            unit("The Matrix", "IMDB", "0133093", "plex"),
            unit("the matrix", "imdb", "tt0133093", "jellyfin"),
            unit("the matrix", "imdb", "tt0133093", "plex"),
            acquired,
        ]);
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].served_by, vec!["plex", "jellyfin"]);
        assert_eq!(merged[0].downloaded_by, vec!["radarr"]);
    }

    #[test]
    fn contributors_stay_empty_when_untagged() {
        // Empty is a legitimate answer (nothing holds it yet) — never an error,
        // and the fields are skipped on the wire rather than emitted as `[]`.
        let mut u = unit("Nobody's Copy", "imdb", "tt0000001", "plex");
        u.served_by.clear();
        let merged = merge_units(vec![u]);
        assert!(merged[0].served_by.is_empty());
        assert!(merged[0].downloaded_by.is_empty());
        let json = serde_json::to_value(&merged[0]).expect("serialize unit");
        assert!(json.get("served_by").is_none());
        assert!(json.get("downloaded_by").is_none());
    }
}

#[cfg(test)]
mod rescan_tests {
    use super::*;
    use std::sync::Mutex;

    /// Records whether `rescan` was called, so a test can assert a backend was
    /// SKIPPED rather than merely that it returned nothing.
    struct Spy {
        name: &'static str,
        media_type: MediaType,
        caps: Vec<MediaCapability>,
        fail: bool,
        called: Mutex<u32>,
    }

    impl Spy {
        fn new(
            name: &'static str,
            media_type: MediaType,
            caps: Vec<MediaCapability>,
            fail: bool,
        ) -> Arc<Self> {
            Arc::new(Self {
                name,
                media_type,
                caps,
                fail,
                called: Mutex::new(0),
            })
        }
        fn calls(&self) -> u32 {
            *self.called.lock().expect("spy poisoned")
        }
    }

    #[orca_async]
    impl MediaBackend for Spy {
        fn name(&self) -> &str {
            self.name
        }
        fn media_type(&self) -> MediaType {
            self.media_type
        }
        fn capabilities(&self) -> Vec<MediaCapability> {
            self.caps.clone()
        }
        fn endpoint(&self) -> String {
            "http://10.0.0.5:8096".into()
        }
        async fn rescan(&self, _target: &RescanTarget) -> Result<MediaMutation, MediaError> {
            *self.called.lock().expect("spy poisoned") += 1;
            if self.fail {
                return Err(MediaError::Transport("connection refused".into()));
            }
            Ok(MediaMutation {
                ok: true,
                message: Some(format!("{} rescanned 1 item", self.name)),
            })
        }
    }

    /// The incident verbatim: Sonarr swapped in a PROPER and deleted the old file.
    fn proper_upgrade() -> RescanTarget {
        RescanTarget {
            change: PathChange::Replaced,
            external_ids: vec![ExternalId {
                source: "tvdb".into(),
                id: "121361".into(),
            }],
            old_path: Some("/data/tv/Show/S01E01.WEBDL-1080p.mkv".into()),
            new_path: Some("/data/tv/Show/S01E01.PROPER.WEBDL-1080p.mkv".into()),
            title: Some("Show".into()),
        }
    }

    // The registry is process-global and tests share a process, so each case owns a
    // DISTINCT media type and provider names. No lock, no teardown, and the
    // isolation doubles as coverage that the fan-out is type-scoped.

    #[tokio::test]
    async fn every_capable_server_is_told_and_one_failure_is_non_fatal() {
        let caps = vec![MediaCapability::ServedBy, MediaCapability::Rescan];
        let ok_a = Spy::new("t1-jellyfin", MediaType::Tv, caps.clone(), false);
        let dead = Spy::new("t1-plex", MediaType::Tv, caps.clone(), true);
        let ok_b = Spy::new("t1-emby", MediaType::Tv, caps, false);
        register_backend(Arc::<Spy>::clone(&ok_a));
        register_backend(Arc::<Spy>::clone(&dead));
        register_backend(Arc::<Spy>::clone(&ok_b));

        let out = notify_path_invalidated(MediaType::Tv, &proper_upgrade()).await;

        assert_eq!(out.len(), 3, "every capable server gets a row: {out:?}");
        // The unreachable server sits BETWEEN two healthy ones, so short-circuiting
        // on its error would silently skip `t1-emby`.
        assert_eq!(ok_a.calls(), 1);
        assert_eq!(dead.calls(), 1);
        assert_eq!(ok_b.calls(), 1, "a failure must not stop later backends");

        let failed: Vec<&RescanOutcome> = out.iter().filter(|r| !r.ok).collect();
        assert_eq!(failed.len(), 1);
        assert_eq!(failed[0].provider, "t1-plex");
        assert_eq!(
            failed[0].error.as_deref(),
            Some("transport error: connection refused"),
            "the failure must surface, not vanish"
        );
        assert_eq!(out.iter().filter(|r| r.ok).count(), 2);
    }

    #[tokio::test]
    async fn server_without_rescan_is_skipped_not_errored() {
        // Advertises the role but not the verb — a server that cannot rescan is not
        // a failure, it just has nothing to contribute.
        let no_verb = Spy::new(
            "t2-navidrome",
            MediaType::Music,
            vec![MediaCapability::ServedBy, MediaCapability::Url],
            false,
        );
        register_backend(Arc::<Spy>::clone(&no_verb));

        let out = notify_path_invalidated(MediaType::Music, &proper_upgrade()).await;

        assert_eq!(no_verb.calls(), 0, "must not be asked");
        assert!(out.is_empty(), "skipped, so no row at all: {out:?}");
    }

    #[tokio::test]
    async fn downloaded_by_only_backend_is_never_asked() {
        // An acquirer holds no library rows to invalidate. It is the SOURCE of this
        // event, so asking it to rescan would be a loop.
        let acquirer = Spy::new(
            "t3-sonarr",
            MediaType::Movies,
            vec![MediaCapability::DownloadedBy, MediaCapability::Rescan],
            false,
        );
        register_backend(Arc::<Spy>::clone(&acquirer));

        let out = notify_path_invalidated(MediaType::Movies, &proper_upgrade()).await;

        assert_eq!(acquirer.calls(), 0);
        assert!(out.is_empty());
    }

    #[tokio::test]
    async fn no_capable_backends_is_success_not_error() {
        // Nothing registered for this type: the event is still delivered
        // successfully to the empty set. The signature cannot fail, which is the
        // point — an acquirer fires this before any library server has opted in.
        let out = notify_path_invalidated(MediaType::Podcasts, &proper_upgrade()).await;
        assert!(out.is_empty(), "expected no rows, got {out:?}");
    }

    #[tokio::test]
    async fn fan_out_ignores_servers_of_other_media_types() {
        // A comics server must not be woken by a tv upgrade.
        let comics = Spy::new(
            "t5-komga",
            MediaType::Comics,
            vec![MediaCapability::ServedBy, MediaCapability::Rescan],
            false,
        );
        register_backend(Arc::<Spy>::clone(&comics));

        let out = notify_path_invalidated(MediaType::Audiobooks, &proper_upgrade()).await;

        assert_eq!(comics.calls(), 0);
        assert!(out.is_empty());
    }

    #[tokio::test]
    async fn default_rescan_is_unsupported_so_existing_backends_do_not_break() {
        struct Bare;
        #[orca_async]
        impl MediaBackend for Bare {
            fn name(&self) -> &'static str {
                "bare"
            }
            fn media_type(&self) -> MediaType {
                MediaType::Tv
            }
            fn capabilities(&self) -> Vec<MediaCapability> {
                vec![MediaCapability::ServedBy]
            }
            fn endpoint(&self) -> String {
                String::new()
            }
        }
        let e = Bare
            .rescan(&proper_upgrade())
            .await
            .expect_err("default impl must refuse");
        assert!(matches!(
            e,
            MediaError::Unsupported(_, MediaCapability::Rescan)
        ));
    }

    #[cfg(feature = "in-process")]
    #[test]
    fn capability_string_round_trips() {
        // `as_str` and `parse_capability` are separate exhaustive matches; without
        // this a new variant can be spelled two different ways on the wire.
        for c in [
            MediaCapability::DownloadedBy,
            MediaCapability::ServedBy,
            MediaCapability::Url,
            MediaCapability::Credentials,
            MediaCapability::List,
            MediaCapability::Search,
            MediaCapability::LibraryAdd,
            MediaCapability::LibraryRemove,
            MediaCapability::FixMatch,
            MediaCapability::Status,
            MediaCapability::Units,
            MediaCapability::Rescan,
            MediaCapability::Scan,
            MediaCapability::Collections,
            MediaCapability::Metadata,
            MediaCapability::LibraryState,
            MediaCapability::Want,
            MediaCapability::Skip,
            MediaCapability::WantedList,
            MediaCapability::WantedSearch,
            MediaCapability::ImportTrigger,
            MediaCapability::Blocklist,
            MediaCapability::SeriesAudit,
            MediaCapability::Dedupe,
            MediaCapability::Renumber,
            MediaCapability::Parity,
        ] {
            assert_eq!(
                parse_capability(c.as_str()).expect("parse own as_str"),
                c,
                "round-trip failed for {c:?}"
            );
            // The serde rename must agree with `as_str`, or the BackendDef a plugin
            // ships and the enum a caller deserializes disagree.
            assert_eq!(
                serde_json::to_value(c).expect("serialize capability"),
                serde_json::Value::String(c.as_str().to_owned())
            );
        }
    }

    #[test]
    fn either_locator_alone_addresses_a_target() {
        let mut t = proper_upgrade();
        assert!(t.is_addressable());
        t.external_ids.clear();
        assert!(t.is_addressable(), "paths alone are a valid locator");
        t.old_path = None;
        assert!(t.is_addressable(), "new path alone is a valid locator");
        t.new_path = None;
        assert!(!t.is_addressable(), "no locator at all must be rejected");
        // ...and identity alone, with no path, is equally sufficient.
        t.external_ids.push(ExternalId {
            source: "tvdb".into(),
            id: "121361".into(),
        });
        assert!(t.is_addressable(), "external id alone is a valid locator");
    }
}

#[cfg(test)]
mod stale_row_tests {
    use super::*;

    fn item(id: &str, title: &str, path: Option<&str>) -> MediaItem {
        MediaItem {
            id: id.into(),
            title: title.into(),
            status: Some("downloaded".into()),
            path: path.map(str::to_owned),
        }
    }

    /// The defect this exists for: the row says playable, the file is gone.
    #[test]
    fn a_row_whose_file_is_gone_is_reported() {
        let items = vec![item(
            "1",
            "Andor S01E01",
            Some("/media/tv/andor/s01e01.mkv"),
        )];
        let got = stale_library_rows(&items, |_| false);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].id, "1");
        assert_eq!(got[0].path, "/media/tv/andor/s01e01.mkv");
    }

    #[test]
    fn a_row_whose_file_exists_is_not_reported() {
        let items = vec![item("1", "Andor S01E01", Some("/media/tv/a.mkv"))];
        assert_eq!(stale_library_rows(&items, |_| true), vec![]);
    }

    /// The false-positive guard that makes this safe to run fleet-wide: most
    /// backends address by id and expose no path at all. Treating unknown as
    /// missing would flag an entire healthy library.
    #[test]
    fn rows_without_a_path_are_skipped_not_flagged() {
        let items = vec![item("1", "No path", None), item("2", "Also none", None)];
        assert_eq!(
            stale_library_rows(&items, |_| false),
            vec![],
            "None means unknown, never missing"
        );
    }

    #[test]
    fn a_blank_path_is_malformed_data_not_a_missing_file() {
        let items = vec![item("1", "Blank", Some("   "))];
        assert_eq!(stale_library_rows(&items, |_| false), vec![]);
    }

    /// Existence is judged per path, so a partly-broken library reports only the
    /// broken rows.
    #[test]
    fn only_the_missing_rows_of_a_mixed_library_are_reported() {
        let items = vec![
            item("1", "Present", Some("/media/ok.mkv")),
            item("2", "Gone", Some("/media/gone.mkv")),
            item("3", "Idless", None),
            item("4", "Also gone", Some("/media/gone2.mkv")),
        ];
        let got = stale_library_rows(&items, |p| p == "/media/ok.mkv");
        let ids: Vec<&str> = got.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(ids, vec!["2", "4"]);
    }

    /// The sweep must hand straight to the push seam, so a detected stale row is
    /// actionable rather than just reported.
    #[test]
    fn a_stale_row_converts_to_an_addressable_deleted_rescan_target() {
        let items = vec![item("1", "Andor S01E01", Some("/media/tv/a.mkv"))];
        let t = stale_library_rows(&items, |_| false)[0].as_rescan_target();
        assert_eq!(t.change, PathChange::Deleted, "no successor is known");
        assert_eq!(t.old_path.as_deref(), Some("/media/tv/a.mkv"));
        assert_eq!(t.new_path, None);
        assert!(
            t.is_addressable(),
            "must be usable by notify_path_invalidated"
        );
    }

    #[test]
    fn an_empty_library_is_not_a_finding() {
        assert_eq!(stale_library_rows(&[], |_| false), vec![]);
    }

    /// `path` must be optional on the wire so deployed plugins that never send it
    /// keep deserializing.
    #[test]
    fn media_item_without_path_still_deserializes() {
        let m: MediaItem =
            serde_json::from_str(r#"{"id":"1","title":"T","status":"downloaded"}"#).unwrap();
        assert_eq!(m.path, None);
        // And an absent path is omitted rather than serialized as null.
        let s = serde_json::to_string(&m).unwrap();
        assert!(!s.contains("path"), "serialized as {s}");
    }
}

#[cfg(test)]
mod seam_verb_tests {
    use super::*;

    struct Bare;
    #[orca_async]
    impl MediaBackend for Bare {
        fn name(&self) -> &'static str {
            "bare"
        }
        fn media_type(&self) -> MediaType {
            MediaType::Comics
        }
        fn capabilities(&self) -> Vec<MediaCapability> {
            vec![MediaCapability::ServedBy]
        }
        fn endpoint(&self) -> String {
            String::new()
        }
    }

    fn ident(title: &str) -> MediaIdentity {
        MediaIdentity {
            title: title.into(),
            year: None,
            external_ids: Vec::new(),
            series: None,
        }
    }

    fn numbered(title: &str, series: &str, seq: Option<&str>) -> MediaUnit {
        MediaUnit {
            media_type: MediaType::Comics,
            identity: MediaIdentity {
                series: Some(SeriesRef {
                    name: series.into(),
                    sequence: seq.map(str::to_owned),
                }),
                ..ident(title)
            },
            variants: Vec::new(),
            sources: Vec::new(),
            downloaded_by: Vec::new(),
            served_by: Vec::new(),
        }
    }

    struct Library;
    #[orca_async]
    impl MediaBackend for Library {
        fn name(&self) -> &'static str {
            "library"
        }
        fn media_type(&self) -> MediaType {
            MediaType::Comics
        }
        fn capabilities(&self) -> Vec<MediaCapability> {
            vec![
                MediaCapability::ServedBy,
                MediaCapability::Units,
                MediaCapability::Want,
            ]
        }
        fn endpoint(&self) -> String {
            String::new()
        }
        async fn units(&self) -> Result<Vec<MediaUnit>, MediaError> {
            Ok(vec![
                numbered("A1", "Alpha", Some("1")),
                numbered("A2", "Alpha", Some("2")),
                numbered("A5", "Alpha", Some("5")),
                numbered("A?", "alpha", None),
                numbered("B1", "Beta", Some("1")),
                numbered("B2", "Beta", Some("2")),
                numbered("Loose", "Gamma", Some("x")),
            ])
        }
        async fn want(&self, req: &AddRequest) -> Result<RequestStatus, MediaError> {
            Ok(RequestStatus {
                identity: req.identity.clone(),
                state: if req.dry_run {
                    RequestState::Unknown
                } else {
                    RequestState::Wanted
                },
                active_release: None,
                detail: None,
            })
        }
    }

    #[tokio::test]
    async fn server_verbs_default_to_unsupported() {
        use MediaCapability as C;
        let scope = Scope::All;
        let checks: Vec<(C, MediaError)> = vec![
            (
                C::Scan,
                Bare.scan(&LibraryScanRequest {
                    scope: scope.clone(),
                    dry_run: false,
                })
                .await
                .unwrap_err(),
            ),
            (
                C::Collections,
                Bare.collection_get(&CollectionQuery::default())
                    .await
                    .unwrap_err(),
            ),
            (
                C::Collections,
                Bare.collection_set(&CollectionSet {
                    collection: Collection {
                        id: String::new(),
                        name: "n".into(),
                        kind: CollectionKind::Readlist,
                        items: Vec::new(),
                    },
                    dry_run: true,
                })
                .await
                .unwrap_err(),
            ),
            (
                C::Metadata,
                Bare.metadata_get(&ident("x")).await.unwrap_err(),
            ),
            (
                C::Metadata,
                Bare.metadata_set(&MetadataSet {
                    metadata: Metadata {
                        identity: ident("x"),
                        fields: std::collections::BTreeMap::new(),
                    },
                    dry_run: false,
                })
                .await
                .unwrap_err(),
            ),
            (
                C::LibraryState,
                Bare.library_state(&scope).await.unwrap_err(),
            ),
        ];
        assert_all_unsupported(checks);
    }

    #[tokio::test]
    async fn acquirer_and_analysis_verbs_default_to_unsupported() {
        use MediaCapability as C;
        let scope = Scope::All;
        let checks: Vec<(C, MediaError)> = vec![
            (
                C::Want,
                Bare.want(&AddRequest {
                    identity: ident("x"),
                    quality: QualityPolicy::default(),
                    search_now: false,
                    dry_run: false,
                })
                .await
                .unwrap_err(),
            ),
            (
                C::Skip,
                Bare.skip(&SkipRequest {
                    identity: ident("x"),
                    dry_run: false,
                })
                .await
                .unwrap_err(),
            ),
            (C::WantedList, Bare.wanted_list().await.unwrap_err()),
            (
                C::WantedSearch,
                Bare.wanted_search(&WantedSearchRequest::default())
                    .await
                    .unwrap_err(),
            ),
            (
                C::ImportTrigger,
                Bare.import_trigger(&ImportRequest::default())
                    .await
                    .unwrap_err(),
            ),
            (
                C::Blocklist,
                Bare.blocklist(&BlocklistRequest {
                    identity: ident("x"),
                    release: ReleaseRef {
                        id: "r".into(),
                        title: None,
                        source: None,
                    },
                    dry_run: false,
                })
                .await
                .unwrap_err(),
            ),
            (
                C::Units,
                Bare.series_audit(&SeriesAuditRequest::default())
                    .await
                    .unwrap_err(),
            ),
            (
                C::Dedupe,
                Bare.dedupe(&DedupeRequest {
                    scope: scope.clone(),
                    dry_run: true,
                })
                .await
                .unwrap_err(),
            ),
            (
                C::Renumber,
                Bare.renumber(&RenumberRequest {
                    series: "s".into(),
                    dry_run: true,
                })
                .await
                .unwrap_err(),
            ),
            (
                C::Parity,
                Bare.parity(&ParityRequest::default()).await.unwrap_err(),
            ),
        ];
        assert_all_unsupported(checks);
    }

    fn assert_all_unsupported(checks: Vec<(MediaCapability, MediaError)>) {
        for (want, e) in checks {
            assert!(
                matches!(&e, MediaError::Unsupported(_, got) if *got == want),
                "expected Unsupported({want:?}), got {e:?}"
            );
        }
    }

    #[tokio::test]
    async fn default_series_audit_reports_gaps_from_units() {
        let got = Library
            .series_audit(&SeriesAuditRequest::default())
            .await
            .expect("default audit");
        let names: Vec<&str> = got.iter().map(|r| r.series.as_str()).collect();
        assert_eq!(names, ["Alpha", "Beta", "Gamma"]);

        let alpha = &got[0];
        assert_eq!(alpha.entries, 4, "series name match is case-insensitive");
        assert_eq!(alpha.missing, vec![NumberRange { from: 3, to: 4 }]);
        assert_eq!(alpha.missing_count, 2);
        assert_eq!(alpha.unnumbered, ["A?"]);
        assert!(!alpha.complete);

        assert!(got[1].complete);
        assert_eq!(got[1].missing_count, 0);
        assert_eq!(got[2].unnumbered, ["Loose"]);

        let only = Library
            .series_audit(&SeriesAuditRequest {
                series: Some("BETA".into()),
            })
            .await
            .expect("filtered audit");
        assert_eq!(only.len(), 1);
        assert_eq!(only[0].series, "Beta");
    }

    #[tokio::test]
    async fn new_verbs_dispatch_over_the_wire() {
        let audit = dispatch_op(&Library, "series_audit", serde_json::json!({}))
            .await
            .expect("series_audit dispatches");
        assert_eq!(
            audit.pointer("/0/series"),
            Some(&serde_json::json!("Alpha"))
        );
        assert_eq!(
            audit.pointer("/0/missingCount"),
            Some(&serde_json::json!(2))
        );

        let want = dispatch_op(
            &Library,
            "want",
            serde_json::json!({"identity": {"title": "A3"}, "dryRun": true}),
        )
        .await
        .expect("want dispatches");
        assert_eq!(want.pointer("/state"), Some(&serde_json::json!("unknown")));

        let refused = dispatch_op(
            &Library,
            "dedupe",
            serde_json::json!({"scope": {"kind": "all"}}),
        )
        .await
        .expect_err("dedupe is not implemented");
        assert!(
            refused.as_str().is_some_and(|m| m.contains("Dedupe")),
            "{refused}"
        );
        let bad = dispatch_op(&Library, "skip", serde_json::json!({}))
            .await
            .expect_err("missing identity");
        assert!(
            bad.as_str()
                .is_some_and(|m| m.contains("invalid `skip` args"))
        );
    }

    #[cfg(feature = "in-process")]
    #[expect(
        clippy::disallowed_types,
        reason = "test thunk records the plugin wire JSON"
    )]
    type WireLog = Arc<std::sync::Mutex<Vec<(String, serde_json::Value)>>>;

    #[cfg(feature = "in-process")]
    #[expect(
        clippy::disallowed_types,
        reason = "test thunk speaks the plugin wire JSON"
    )]
    fn wire_proxy(
        backend: Arc<dyn MediaBackend>,
        capabilities: Vec<MediaCapability>,
    ) -> (MediaProxy, WireLog) {
        let log = Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = Arc::clone(&log);
        let rt = tokio::runtime::Handle::current();
        let invoke: InvokeThunk = Arc::new(move |op, args, _| {
            let args: serde_json::Value = serde_json::from_str(&args).expect("proxy sent JSON");
            seen.lock()
                .expect("log lock")
                .push((op.to_owned(), args.clone()));
            rt.block_on(dispatch_op(backend.as_ref(), op, args))
                .map(|v| v.to_string())
                .map_err(|e| MediaError::Other(e.as_str().unwrap_or_default().to_owned()))
        });
        let proxy = MediaProxy {
            name: "wired".into(),
            media_type: MediaType::Comics,
            endpoint: String::new(),
            capabilities,
            invoke,
        };
        (proxy, log)
    }

    #[cfg(feature = "in-process")]
    #[tokio::test(flavor = "multi_thread")]
    #[expect(
        clippy::too_many_lines,
        reason = "one call per forwarded verb, checked as a table"
    )]
    async fn proxy_forwards_every_new_verb_to_its_dispatch_arm() {
        let (proxy, log) = wire_proxy(Arc::new(Bare), vec![MediaCapability::SeriesAudit]);
        let scope = Scope::All;
        let release = ReleaseRef {
            id: "r".into(),
            title: None,
            source: None,
        };
        let errors = vec![
            (
                "scan",
                proxy
                    .scan(&LibraryScanRequest {
                        scope: scope.clone(),
                        dry_run: true,
                    })
                    .await
                    .err(),
            ),
            (
                "collection_get",
                proxy
                    .collection_get(&CollectionQuery::default())
                    .await
                    .err(),
            ),
            (
                "collection_set",
                proxy
                    .collection_set(&CollectionSet {
                        collection: Collection {
                            id: String::new(),
                            name: "n".into(),
                            kind: CollectionKind::Readlist,
                            items: Vec::new(),
                        },
                        dry_run: true,
                    })
                    .await
                    .err(),
            ),
            ("metadata_get", proxy.metadata_get(&ident("x")).await.err()),
            (
                "metadata_set",
                proxy
                    .metadata_set(&MetadataSet {
                        metadata: Metadata {
                            identity: ident("x"),
                            fields: std::collections::BTreeMap::new(),
                        },
                        dry_run: true,
                    })
                    .await
                    .err(),
            ),
            ("library_state", proxy.library_state(&scope).await.err()),
            (
                "want",
                proxy
                    .want(&AddRequest {
                        identity: ident("x"),
                        quality: QualityPolicy::default(),
                        search_now: false,
                        dry_run: true,
                    })
                    .await
                    .err(),
            ),
            (
                "skip",
                proxy
                    .skip(&SkipRequest {
                        identity: ident("x"),
                        dry_run: true,
                    })
                    .await
                    .err(),
            ),
            ("wanted_list", proxy.wanted_list().await.err()),
            (
                "wanted_search",
                proxy
                    .wanted_search(&WantedSearchRequest {
                        identities: Vec::new(),
                        dry_run: true,
                    })
                    .await
                    .err(),
            ),
            (
                "import_trigger",
                proxy
                    .import_trigger(&ImportRequest {
                        identity: None,
                        dry_run: true,
                    })
                    .await
                    .err(),
            ),
            (
                "blocklist",
                proxy
                    .blocklist(&BlocklistRequest {
                        identity: ident("x"),
                        release,
                        dry_run: true,
                    })
                    .await
                    .err(),
            ),
            (
                "dedupe",
                proxy
                    .dedupe(&DedupeRequest {
                        scope: scope.clone(),
                        dry_run: true,
                    })
                    .await
                    .err(),
            ),
            (
                "renumber",
                proxy
                    .renumber(&RenumberRequest {
                        series: "s".into(),
                        dry_run: true,
                    })
                    .await
                    .err(),
            ),
            (
                "parity",
                proxy.parity(&ParityRequest::default()).await.err(),
            ),
            (
                "series_audit",
                proxy
                    .series_audit(&SeriesAuditRequest::default())
                    .await
                    .err(),
            ),
        ];
        let log = log.lock().expect("log lock");
        assert_eq!(log.len(), errors.len());
        for ((op, e), (sent, args)) in errors.iter().zip(log.iter()) {
            assert_eq!(op, sent, "proxy op name");
            let msg = e.as_ref().map_or_else(String::new, ToString::to_string);
            assert!(
                msg.contains("capability not supported"),
                "`{op}` must reach a dispatch arm and the backend default, got `{msg}`"
            );
            if let Some(dry) = args.get("dryRun") {
                assert_eq!(dry, &serde_json::json!(true), "`{op}` carries dry-run");
            }
        }
    }

    #[cfg(feature = "in-process")]
    #[tokio::test(flavor = "multi_thread")]
    async fn proxy_round_trips_results_and_audits_from_units_when_not_advertised() {
        let (proxy, log) = wire_proxy(
            Arc::new(Library),
            vec![MediaCapability::Units, MediaCapability::Want],
        );
        let want = proxy
            .want(&AddRequest {
                identity: ident("A3"),
                quality: QualityPolicy::default(),
                search_now: false,
                dry_run: true,
            })
            .await
            .expect("want round-trips");
        assert_eq!(want.state, RequestState::Unknown);

        let audit = proxy
            .series_audit(&SeriesAuditRequest::default())
            .await
            .expect("audit from units");
        assert_eq!(audit[0].series, "Alpha");
        let ops: Vec<String> = log
            .lock()
            .expect("log lock")
            .iter()
            .map(|(o, _)| o.clone())
            .collect();
        assert_eq!(ops, ["want", "units"]);
    }
}
