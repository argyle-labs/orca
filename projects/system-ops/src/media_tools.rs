use derive_tool::orca_tool;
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

#[derive::orca_struct(args, no_clone)]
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

#[derive::orca_struct(no_clone)]
pub struct MediaListOutput {
    pub providers: Vec<MediaProvider>,
    #[orca(skip_if_none)]
    pub next_cursor: Option<String>,
    #[orca(skip_if_none)]
    pub total: Option<u64>,
}

#[orca_tool(
    id = "2f2d1282-886e-7fdf-bea5-fa4fab5cda4c",
    domain = "media",
    verb = "list",
    description = "Every registered media provider (app × media-type × role) and its capabilities. Empty before any media plugin has bootstrapped."
)]
fn media_list(args: MediaListArgs, _ctx: &contract::ToolCtx) -> anyhow::Result<MediaListOutput> {
    let want_type = match args.media_type.as_deref() {
        Some(s) => Some(parse_media_type(s)?),
        None => None,
    };
    let want_role = match args.role.as_deref() {
        Some("downloaded_by") => Some(MediaRole::DownloadedBy),
        Some("served_by") => Some(MediaRole::ServedBy),
        Some(other) => {
            return Err(anyhow::anyhow!(
                "unknown role `{other}` (expected `downloaded_by` or `served_by`)"
            ));
        }
        None => None,
    };
    let mut providers: Vec<MediaProvider> = media::providers()
        .into_iter()
        .filter(|p| want_type.is_none_or(|t| p.media_type == t))
        .filter(|p| want_role.is_none_or(|r| p.roles.contains(&r)))
        .collect();
    providers.sort_by(|a, b| {
        a.media_type
            .as_str()
            .cmp(b.media_type.as_str())
            .then_with(|| a.name.cmp(&b.name))
    });
    let params = contract::paging::PageParams {
        limit: args.limit,
        cursor: args.cursor,
    };
    let page = contract::paging::Page::from_slice(providers, &params);
    Ok(MediaListOutput {
        providers: page.items,
        next_cursor: page.next_cursor,
        total: page.total,
    })
}

#[derive::orca_struct(args, no_clone)]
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

#[derive::orca_struct(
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

#[derive::orca_struct(no_clone)]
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

#[orca_tool(
    id = "1b1ca2c5-2599-7f36-ac0a-6cc305b458d5",
    domain = "media",
    verb = "detail",
    description = "The media TYPE as an entity: both halves of the served-by/downloaded-by relation at the registration level — what *can* acquire and what *can* serve it, each server with its reachable URL and, with `--user`, the orca-managed per-user credentials to set up a device. `media detail --media-type audiobooks --user skey` returns skey's username + URL for Audiobookshelf alongside the acquirers that feed it."
)]
async fn media_detail(
    args: MediaDetailArgs,
    _ctx: &contract::ToolCtx,
) -> anyhow::Result<MediaDetailOutput> {
    let ty = parse_media_type(&args.media_type)?;
    let downloaded_by = media::downloaders_for(ty)
        .iter()
        .map(|b| b.provider())
        .collect();
    let mut servers = Vec::new();
    for b in media::servers_for(ty) {
        let mut entry = ServedByEntry {
            provider: b.provider(),
            url: None,
            credentials: None,
            error: None,
        };
        if b.supports(MediaCapability::Url) {
            match b.url().await {
                Ok(u) => entry.url = Some(u),
                Err(e) => entry.error = Some(e.to_string()),
            }
        }
        if let Some(user) = args.user.as_deref()
            && b.supports(MediaCapability::Credentials)
        {
            match b.credentials(user).await {
                Ok(c) => entry.credentials = Some(c),
                Err(e) => {
                    entry.error = Some(
                        entry
                            .error
                            .map_or_else(|| e.to_string(), |p| format!("{p}; {e}")),
                    );
                }
            }
        }
        servers.push(entry);
    }
    Ok(MediaDetailOutput {
        media_type: ty.as_str().to_owned(),
        downloaded_by,
        served_by: servers,
    })
}
