use plugin_toolkit::media::{
    self, MediaCapability, MediaCredentials, MediaProvider, MediaRole, MediaType, MediaUrl,
};

pub(crate) fn parse_media_type(s: &str) -> anyhow::Result<MediaType> {
    match s {
        "movies" => Ok(MediaType::Movies),
        "tv" => Ok(MediaType::Tv),
        "music" => Ok(MediaType::Music),
        "podcasts" => Ok(MediaType::Podcasts),
        "audiobooks" => Ok(MediaType::Audiobooks),
        "ebooks" => Ok(MediaType::Ebooks),
        "comics" => Ok(MediaType::Comics),
        other => Err(anyhow::anyhow!(
            "unknown media type `{other}` (expected one of: movies, tv, music, podcasts, audiobooks, ebooks, comics)"
        )),
    }
}

pub(crate) fn parse_external_id(raw: &str) -> anyhow::Result<media::ExternalId> {
    let (source, id) = raw.split_once(':').ok_or_else(|| {
        anyhow::anyhow!("`--id` must be `<source>:<id>` (e.g. `tvdb:121361`), got `{raw}`")
    })?;
    Ok(media::identity::canonicalize(&media::ExternalId {
        source: source.to_owned(),
        id: id.to_owned(),
    }))
}

#[orca::object(args, no_clone)]
#[orca(default)]
pub struct MediaListArgs {
    #[arg(long)]
    #[orca(
        description = "Filter to one media type (movies/tv/music/podcasts/audiobooks/ebooks/comics)."
    )]
    pub media_type: Option<String>,
    #[arg(long)]
    #[orca(description = "Filter to one role (`downloaded_by` / `served_by`).")]
    pub role: Option<String>,
    #[arg(long)]
    #[orca(description = "Max items to return this page (clamped to [1, 200]; default 50).")]
    pub limit: Option<u32>,
    #[arg(long)]
    #[orca(
        description = "Opaque cursor from a previous page's `nextCursor`. Omit for the first page."
    )]
    pub cursor: Option<String>,
}

#[orca::object(no_clone)]
pub struct MediaListOutput {
    pub providers: Vec<MediaProvider>,
    #[orca(skip_if_none)]
    pub next_cursor: Option<String>,
    #[orca(skip_if_none)]
    pub total: Option<u64>,
}

#[orca::object(args, no_clone)]
#[orca(default)]
pub struct MediaDetailArgs {
    #[arg(long)]
    #[orca(description = "Media type to resolve the relation for.")]
    pub media_type: String,
    #[arg(long)]
    #[orca(
        description = "Resolve reachable URL + orca-managed credentials for this user, so a device can be set up. Omit to just list the servers."
    )]
    pub user: Option<String>,
}

#[orca::object(
    omit_empty,
    no_clone,
    description = "One server for a media type, with the reachable URL and (when `--user` was given) that user's orca-managed credentials for device setup."
)]
pub struct ServedByEntry {
    pub provider: MediaProvider,
    #[orca(
        description = "Reachable URL(s), resolved when the backend supports the `url` capability."
    )]
    pub url: Option<MediaUrl>,
    #[orca(
        description = "Per-user credentials, resolved when `--user` was given and the backend supports the `credentials` capability."
    )]
    pub credentials: Option<MediaCredentials>,
    #[orca(
        description = "Non-fatal per-backend resolution error, if url/credentials couldn't resolve."
    )]
    pub error: Option<String>,
}

#[orca::object(no_clone)]
pub struct MediaDetailOutput {
    pub media_type: String,
    #[orca(
        description = "Acquirers registered for this type — capability, not fact. Empty is a legitimate answer (nothing registered yet), never an error."
    )]
    pub downloaded_by: Vec<MediaProvider>,
    #[orca(
        description = "Servers registered for this type. Multi-provider is normal (tv is served by BOTH plex and jellyfin)."
    )]
    pub served_by: Vec<ServedByEntry>,
}
