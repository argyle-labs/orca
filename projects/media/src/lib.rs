//! Generic media domain. One model, one adapter trait, one registry — many
//! backends across many media types.
//!
//! Media is NOT a single plugin. It is a generic capability domain: every media
//! app is, per media *type* (movies / tv / music / podcasts / audiobooks /
//! ebooks / comics), either an **acquirer** (`downloaded_by` — sonarr, radarr,
//! lidarr, lazylibrarian, kapowarr) or a **server/player-backend** (`served_by`
//! — jellyfin, plex, navidrome, audiobookshelf, calibre, komga), or both. A
//! plugin registers what it downloads/serves and orca abstracts the two
//! capability shapes generically, so devices/users/controls are configured from
//! ONE place instead of per-app.
//!
//! Follows the same plug-in shape as `storage` / `containers`: a [`MediaBackend`]
//! trait + a process-global registry each adapter registers against at bootstrap.
//! A plugin declares one [`plugin_abi::BackendDef`] per (media_type) it handles
//! with `domain = "media"`, `kind` = the media type, and `capabilities` carrying
//! role markers (`downloaded_by` / `served_by`) plus the verbs it supports.

use derive::orca_async;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::sync::{Arc, LazyLock, RwLock};
use thiserror::Error;

pub mod identity;
pub use identity::{
    ComicVineIdError, IdSource, canonical_external_id, comicvine_volume_id, comicvine_volume_ids,
    normalize_id, parse_guid,
};

pub mod reconcile;
pub use reconcile::{GapAction, ReconcileOutcome, SkipReason, compute_gaps, reconcile_series};

pub mod seam;
pub use seam::{
    AddRequest, Collection, CollectionKind, LibraryEntry, LibraryServer, LibraryState, Metadata,
    QualityPolicy, ReleaseRef, RequestState, RequestStatus, Requester, Scope, SearchHit,
};

pub mod status;
pub use status::{RawStatusRow, best_state};

pub mod matching;
pub use matching::{MatchCandidate, MatchPolicy, MatchResult, MatchTarget, RejectReason, Verdict};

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
    StatusCount, decimal, parse_number, select, wantable,
};
pub mod series_add;
pub use series_add::{
    Pending, Poll, SeriesAddPlan, SeriesAddReport, SeriesManager, SeriesRow, SeriesView, add_series,
};
pub mod filename;
pub use filename::{
    ComicFilename, ComicKey, NumberEdge, NumberKind, ParsedNumber, SourceRank, comic_key,
    digital_tier, is_generic, is_mobile, is_release_tag, name_numbers, normalize_series,
    prefix_key, same_comic, similarity, split_year, tag_year,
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
    pub fn as_str(&self) -> &'static str {
        match self {
            MediaType::Movies => "movies",
            MediaType::Tv => "tv",
            MediaType::Music => "music",
            MediaType::Podcasts => "podcasts",
            MediaType::Audiobooks => "audiobooks",
            MediaType::Ebooks => "ebooks",
            MediaType::Comics => "comics",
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
    pub fn as_str(&self) -> &'static str {
        match self {
            MediaRole::DownloadedBy => "downloaded_by",
            MediaRole::ServedBy => "served_by",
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
}

/// Previous name of [`MediaCapability`], kept until every out-of-tree plugin
/// has been rebuilt against the new name.
pub type Capability = MediaCapability;

impl MediaCapability {
    pub fn as_str(&self) -> &'static str {
        match self {
            MediaCapability::DownloadedBy => "downloaded_by",
            MediaCapability::ServedBy => "served_by",
            MediaCapability::Url => "url",
            MediaCapability::Credentials => "credentials",
            MediaCapability::List => "list",
            MediaCapability::Search => "search",
            MediaCapability::LibraryAdd => "library_add",
            MediaCapability::LibraryRemove => "library_remove",
            MediaCapability::FixMatch => "fix_match",
            MediaCapability::Status => "status",
            MediaCapability::Units => "units",
            MediaCapability::Rescan => "rescan",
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
    pub fn as_str(&self) -> &'static str {
        match self {
            PathChange::Replaced => "replaced",
            PathChange::Renamed => "renamed",
            PathChange::Deleted => "deleted",
            PathChange::Added => "added",
        }
    }
}

// Sent daemon -> plugin. Wire stays snake_case until every media plugin is
// re-released: an older plugin drops `externalIds`/`oldPath`/`newPath` and
// rescans nothing. camelCase is accepted.
#[derive::camel_aliases]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[schemars(
    description = "Which item to rescan, carrying BOTH locators because backends disagree on how they address an item: Plex/Jellyfin can refresh a path subtree, while identity-keyed servers (ABS, komga) only know external ids. Either locator alone is enough to act on — see [`RescanTarget::is_addressable`] — so an acquirer supplies whatever it has rather than the intersection."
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
    pub fn is_addressable(&self) -> bool {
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

/// Merge a flat list of partial units (each backend contributes its own view) into
/// canonical units. Two partials merge when they share ANY `(source, id)` external
/// id; variants, sources and the `downloaded_by` / `served_by` contributors union
/// (multi-provider per role is normal — one audiobook can sit on ABS *and* plex).
/// Falls back to `(media_type, title,
/// year)` when a partial carries no external id, so an un-matched item still forms
/// its own unit rather than vanishing. This is the aggregation seam the
/// `media.unit.*` tools and the topology view build on.
pub fn merge_units(partials: Vec<MediaUnit>) -> Vec<MediaUnit> {
    // Union-find over partials keyed by shared external ids, with a title/year
    // fallback bucket. Kept simple + allocation-light for typical library sizes.
    let mut units: Vec<MediaUnit> = Vec::new();
    // Index: external-id key -> unit index; and fallback key -> unit index.
    use std::collections::HashMap;
    let mut by_ext: HashMap<(String, String), usize> = HashMap::new();
    let mut by_fallback: HashMap<(MediaType, String, Option<u16>), usize> = HashMap::new();

    for mut p in partials {
        // Canonicalize every external id up front (normalize source aliases +
        // id form) so two backends' views of the same work key identically —
        // this is what makes cross-backend convergence actually merge.
        p.identity.external_ids = {
            let mut seen: Vec<ExternalId> = Vec::with_capacity(p.identity.external_ids.len());
            for e in &p.identity.external_ids {
                let c = identity::canonicalize(e);
                if !seen.contains(&c) {
                    seen.push(c);
                }
            }
            seen
        };
        // Find an existing unit this partial belongs to.
        let mut target: Option<usize> = None;
        for e in &p.identity.external_ids {
            if let Some(&i) = by_ext.get(&(e.source.clone(), e.id.clone())) {
                target = Some(i);
                break;
            }
        }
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

        let idx = match target {
            Some(i) => i,
            None => {
                units.push(MediaUnit {
                    media_type: p.media_type,
                    identity: p.identity.clone(),
                    variants: Vec::new(),
                    sources: Vec::new(),
                    downloaded_by: Vec::new(),
                    served_by: Vec::new(),
                });
                units.len() - 1
            }
        };

        // Register this partial's keys against the chosen unit.
        for e in &p.identity.external_ids {
            by_ext.insert((e.source.clone(), e.id.clone()), idx);
        }
        by_fallback.entry(fb_key).or_insert(idx);

        // Union content into the unit.
        let u = &mut units[idx];
        // Enrich identity: keep the richer title/year, union external ids + series.
        if u.identity.year.is_none() {
            u.identity.year = p.identity.year;
        }
        if u.identity.series.is_none() {
            u.identity.series = p.identity.series.clone();
        }
        for e in p.identity.external_ids {
            if !u.identity.external_ids.contains(&e) {
                u.identity.external_ids.push(e);
            }
        }
        for r in p.variants {
            if !u.variants.contains(&r) {
                u.variants.push(r);
            }
        }
        for s in p.sources {
            if !u.sources.contains(&s) {
                u.sources.push(s);
            }
        }
        for d in p.downloaded_by {
            if !u.downloaded_by.contains(&d) {
                u.downloaded_by.push(d);
            }
        }
        for s in p.served_by {
            if !u.served_by.contains(&s) {
                u.served_by.push(s);
            }
        }
    }
    units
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

/// A media backend: one app's registration for one media type. Required
/// identity/descriptor accessors + capability-gated verb defaults that return
/// [`MediaError::Unsupported`] until a backend overrides them.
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
            name: self.name().to_string(),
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
    let mut g = GLOBAL.write().expect("media registry poisoned");
    let (name, ty) = (backend.name().to_string(), backend.media_type());
    if let Some(slot) = g.iter_mut().find(|b| same_identity(b.as_ref(), &name, ty)) {
        *slot = backend;
    } else {
        g.push(backend);
    }
}

/// Snapshot of every registered backend.
pub fn backends() -> Vec<Arc<dyn MediaBackend>> {
    GLOBAL.read().expect("media registry poisoned").clone()
}

/// Look up a single backend by `(name, media_type)`.
pub fn backend(name: &str, media_type: MediaType) -> Option<Arc<dyn MediaBackend>> {
    GLOBAL
        .read()
        .expect("media registry poisoned")
        .iter()
        .find(|b| same_identity(b.as_ref(), name, media_type))
        .cloned()
}

/// Deregister every backend registered under `name` (across all media types),
/// the unload path a plugin's domain-registration needs. Returns count removed.
pub fn deregister_backend(name: &str) -> usize {
    let mut g = GLOBAL.write().expect("media registry poisoned");
    let before = g.len();
    g.retain(|b| b.name() != name);
    before - g.len()
}

/// Descriptor rows for every registered provider — the `media.list` view.
pub fn providers() -> Vec<MediaProvider> {
    backends().iter().map(|b| b.provider()).collect()
}

/// Backends that DOWNLOAD `media_type` — the `downloadedBy` half of `media.detail`.
pub fn downloaders_for(media_type: MediaType) -> Vec<Arc<dyn MediaBackend>> {
    backends()
        .into_iter()
        .filter(|b| b.media_type() == media_type && b.roles().contains(&MediaRole::DownloadedBy))
        .collect()
}

/// Backends that SERVE `media_type` — the `servedBy` half of `media.detail`.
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
                path: path.to_string(),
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
                provider: b.name().to_string(),
                ok: m.ok,
                message: m.message,
                error: None,
            },
            Err(e) => RescanOutcome {
                provider: b.name().to_string(),
                ok: false,
                message: None,
                error: Some(e.to_string()),
            },
        });
    }
    out
}

// ── Host-side loaded-plugin proxy + FFI seam (in-process only) ────────────────

/// The synchronous `(op, args_json) -> result_json` closure the loader supplies,
/// bridging to the subprocess wire. A thin subprocess plugin links no loader path
/// and no tokio, so the whole proxy surface is gated out on thin builds.
#[cfg(feature = "in-process")]
pub type InvokeThunk = Arc<
    dyn Fn(&str, String, Option<utils::invocation_scope::BackendCall>) -> Result<String, MediaError>
        + Send
        + Sync
        + 'static,
>;

/// Build and register a [`MediaBackend`] from a plugin's backend descriptor plus
/// an [`InvokeThunk`]. The loader calls this from its domain dispatch table; it
/// parses `kind`/`capabilities` into the domain enums and wires every advertised
/// operation back through `invoke`. Unknown values are rejected at load so a typo
/// surfaces then, not at first use.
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
        let invoke = self.invoke.clone();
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
                user: user.to_string(),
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
                query: query.to_string(),
            },
        )
        .await
    }
    async fn library_add(&self, item_ref: &str) -> Result<MediaMutation, MediaError> {
        self.call(
            "library_add",
            ItemRefArg {
                item_ref: item_ref.to_string(),
            },
        )
        .await
    }
    async fn library_remove(&self, item_id: &str) -> Result<MediaMutation, MediaError> {
        self.call(
            "library_remove",
            ItemIdArg {
                item_id: item_id.to_string(),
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
                item_id: item_id.to_string(),
                target_ref: target_ref.to_string(),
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

/// Plugin-side inverse of [`MediaProxy`]: decode a proxied op's JSON args and
/// route it to an in-process [`MediaBackend`], returning the op's JSON result (or
/// an error string). Both halves of the FFI boundary live here so the wire
/// contract has a single source of truth — a backend plugin's `invoke` is one
/// call to this function. `op` is the bare operation name (the loader's thunk
/// strips the invoke prefix first). Always compiled (a thin plugin needs it).
#[allow(clippy::disallowed_types)] // erased-invoke dispatch seam — Value in/out.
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
            Arc::new(Spy {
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
        register_backend(ok_a.clone());
        register_backend(dead.clone());
        register_backend(ok_b.clone());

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
        register_backend(no_verb.clone());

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
        register_backend(acquirer.clone());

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
        register_backend(comics.clone());

        let out = notify_path_invalidated(MediaType::Audiobooks, &proper_upgrade()).await;

        assert_eq!(comics.calls(), 0);
        assert!(out.is_empty());
    }

    #[tokio::test]
    async fn default_rescan_is_unsupported_so_existing_backends_do_not_break() {
        struct Bare;
        #[orca_async]
        impl MediaBackend for Bare {
            fn name(&self) -> &str {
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
                serde_json::Value::String(c.as_str().to_string())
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
            path: path.map(str::to_string),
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
