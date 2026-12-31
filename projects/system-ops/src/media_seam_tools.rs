use std::sync::Arc;

use plugin_toolkit::media::{
    self, DedupeRequest, LibraryState, MaintenanceReport, MediaBackend, MediaCapability,
    MediaError, MediaIdentity, MediaMutation, MediaScanRequest, ParityEntry, ParityRequest,
    RenumberRequest, Scope, SeriesAuditRequest,
};

use crate::media_tools::{parse_external_id, parse_media_type};

#[orca::object(
    omit_empty,
    no_clone,
    description = "One backend's answer to a fanned-out media verb."
)]
#[schemars(rename = "MediaBackendResult_{T}")]
pub struct MediaBackendResult<T> {
    pub provider: String,
    pub result: Option<T>,
    #[orca(optional, description = "Non-fatal failure from this one backend.")]
    pub error: Option<String>,
}

#[orca::object(no_clone)]
#[schemars(rename = "MediaFanOut_{T}")]
pub struct MediaFanOut<T> {
    pub media_type: String,
    #[orca(
        description = "One row per backend asked. Empty is a legitimate answer: no backend of this type advertises the verb."
    )]
    pub results: Vec<MediaBackendResult<T>>,
}

fn targets(
    ty: media::MediaType,
    backend: Option<&str>,
    caps: &[MediaCapability],
) -> anyhow::Result<Vec<Arc<dyn MediaBackend>>> {
    let capable = |b: &Arc<dyn MediaBackend>| caps.iter().any(|c| b.supports(*c));
    if let Some(name) = backend {
        let b = media::backend(name, ty).ok_or_else(|| {
            anyhow::anyhow!(
                "no media backend `{name}` is registered for `{}`",
                ty.as_str()
            )
        })?;
        anyhow::ensure!(
            capable(&b),
            "`{name}` does not advertise `{}` for `{}`",
            caps.first().copied().map_or("", MediaCapability::as_str),
            ty.as_str()
        );
        return Ok(vec![b]);
    }
    Ok(media::backends()
        .into_iter()
        .filter(|b| b.media_type() == ty && capable(b))
        .collect())
}

fn row<T>(b: &dyn MediaBackend, out: Result<T, MediaError>) -> MediaBackendResult<T> {
    let (result, error) = match out {
        Ok(r) => (Some(r), None),
        Err(e) => (None, Some(e.to_string())),
    };
    MediaBackendResult {
        provider: b.name().to_owned(),
        result,
        error,
    }
}

macro_rules! fan_out {
    ($args:expr, [$($cap:ident),+], |$b:ident| $call:expr) => {{
        let ty = parse_media_type(&$args.media_type)?;
        let mut results = Vec::new();
        for backend in targets(ty, $args.backend.as_deref(), &[$(MediaCapability::$cap),+])? {
            let $b = backend.as_ref();
            results.push(row($b, $call.await));
        }
        Ok(MediaFanOut {
            media_type: ty.as_str().to_owned(),
            results,
        })
    }};
}

fn identity(ids: &[String], title: Option<String>) -> anyhow::Result<MediaIdentity> {
    anyhow::ensure!(
        !ids.is_empty() || title.is_some(),
        "name the item with at least one `--id <source>:<id>` or a `--title`"
    );
    Ok(MediaIdentity {
        title: title.unwrap_or_default(),
        year: None,
        external_ids: ids
            .iter()
            .map(|raw| parse_external_id(raw))
            .collect::<anyhow::Result<_>>()?,
        series: None,
    })
}

fn scope(
    library: Option<String>,
    path: Option<String>,
    ids: &[String],
    title: Option<String>,
) -> anyhow::Result<Scope> {
    Ok(match (library, path) {
        (Some(_), Some(_)) => anyhow::bail!("give `--library` or `--path`, not both"),
        (Some(l), None) => Scope::Library(l),
        (None, Some(p)) => Scope::Path(p),
        (None, None) if ids.is_empty() && title.is_none() => Scope::All,
        (None, None) => Scope::Item(identity(ids, title)?),
    })
}

#[orca::object(args, no_clone)]
#[orca(default)]
pub struct MediaScopeArgs {
    #[arg(long)]
    #[orca(description = "Media type whose backends are asked.")]
    pub media_type: String,
    #[arg(long)]
    #[orca(description = "Ask only this backend. Omit to fan out to every capable backend.")]
    pub backend: Option<String>,
    #[arg(long)]
    #[orca(description = "Scope to one backend-local library/section.")]
    pub library: Option<String>,
    #[arg(long)]
    #[orca(description = "Scope to one filesystem path.")]
    pub path: Option<String>,
    #[arg(long = "id")]
    #[orca(description = "Scope to one item by external id `<source>:<id>`. Repeatable.")]
    pub ids: Vec<String>,
    #[arg(long)]
    #[orca(description = "Scope to one item by title.")]
    pub title: Option<String>,
}

#[orca::object(args, no_clone)]
#[orca(default)]
pub struct MediaSeriesArgs {
    #[arg(long)]
    #[orca(description = "Media type whose backends are asked.")]
    pub media_type: String,
    #[arg(long)]
    #[orca(description = "Ask only this backend. Omit to fan out to every capable backend.")]
    pub backend: Option<String>,
    #[arg(long)]
    #[orca(description = "Series name (case-insensitive).")]
    pub series: Option<String>,
}

pub const SERIES_AUDIT: &str = contract::diagnostics::audits::MEDIA_SERIES;
pub const PARITY_AUDIT: &str = contract::diagnostics::audits::MEDIA_PARITY;

fn capable(caps: &[MediaCapability]) -> Vec<Arc<dyn MediaBackend>> {
    media::backends()
        .into_iter()
        .filter(|b| caps.iter().any(|c| b.supports(*c)))
        .collect()
}

#[must_use]
pub fn identity_key(id: &media::ExternalId) -> String {
    format!("{}:{}", id.source, id.id)
}

fn series_findings()
-> utils::BoxFuture<'static, anyhow::Result<Vec<contract::diagnostics::Finding>>> {
    Box::pin(async {
        let req = SeriesAuditRequest { series: None };
        let mut out = Vec::new();
        for b in capable(&[MediaCapability::SeriesAudit, MediaCapability::Units]) {
            let reports = b
                .series_audit(&req)
                .await
                .map_err(|e| anyhow::anyhow!("{}: {e}", b.name()))?;
            out.extend(reports.into_iter().filter(|r| !r.complete).map(|r| {
                contract::diagnostics::finding(
                    SERIES_AUDIT,
                    format!("{}/{}", r.series.to_lowercase(), b.name()),
                    contract::diagnostics::Severity::Warn,
                    format!(
                        "{} misses {} entries on {}",
                        r.series,
                        r.missing_count,
                        b.name()
                    ),
                    format!("{} held, {} unnumbered", r.entries, r.unnumbered.len()),
                )
            }));
        }
        Ok(out)
    })
}

fn parity_findings()
-> utils::BoxFuture<'static, anyhow::Result<Vec<contract::diagnostics::Finding>>> {
    Box::pin(async {
        let req = ParityRequest {
            formats: Vec::new(),
        };
        let mut out = Vec::new();
        for b in capable(&[MediaCapability::Parity]) {
            let entries: Vec<ParityEntry> = b
                .parity(&req)
                .await
                .map_err(|e| anyhow::anyhow!("{}: {e}", b.name()))?;
            out.extend(
                entries
                    .into_iter()
                    .filter(|e| !e.missing.is_empty())
                    .filter_map(|e| {
                        let key = e.identity.external_ids.first().map(identity_key)?;
                        Some(contract::diagnostics::finding(
                            PARITY_AUDIT,
                            format!("{key}/{}", b.name()),
                            contract::diagnostics::Severity::Warn,
                            format!(
                                "{} lacks {} on {}",
                                e.identity.title,
                                e.missing.join(", "),
                                b.name()
                            ),
                            format!("held: {}", e.held.join(", ")),
                        ))
                    }),
            );
        }
        Ok(out)
    })
}

pub fn register_audits() {
    contract::diagnostics::register_audit(SERIES_AUDIT, series_findings);
    contract::diagnostics::register_audit(PARITY_AUDIT, parity_findings);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scope_follows_the_locator_given() {
        assert_eq!(scope(None, None, &[], None).unwrap(), Scope::All);
        assert_eq!(
            scope(Some("7".into()), None, &[], None).unwrap(),
            Scope::Library("7".into())
        );
        assert_eq!(
            scope(None, Some("/m".into()), &[], None).unwrap(),
            Scope::Path("/m".into())
        );
        assert!(matches!(
            scope(None, None, &["isbn:1".into()], None).unwrap(),
            Scope::Item(i) if i.external_ids.len() == 1
        ));
        assert!(scope(Some("7".into()), Some("/m".into()), &[], None).is_err());
    }

    #[test]
    fn identity_needs_a_locator() {
        assert!(identity(&[], None).is_err());
        assert!(identity(&["bad".into()], None).is_err());
        assert_eq!(identity(&[], Some("T".into())).unwrap().title, "T");
    }
}
