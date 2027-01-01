use plugin_toolkit::media::{self, MediaCredentials, MediaProvider, MediaUrl};

pub(crate) fn parse_external_id(raw: &str) -> anyhow::Result<media::ExternalId> {
    let (source, id) = raw.split_once(':').ok_or_else(|| {
        anyhow::anyhow!("`--id` must be `<source>:<id>` (e.g. `tvdb:121361`), got `{raw}`")
    })?;
    Ok(media::identity::canonicalize(&media::ExternalId {
        source: source.to_owned(),
        id: id.to_owned(),
    }))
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
