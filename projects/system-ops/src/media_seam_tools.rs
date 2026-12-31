use std::sync::Arc;

use plugin_toolkit::media::{
    self, MediaBackend, MediaCapability, ParityEntry, ParityRequest, SeriesAuditRequest,
};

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
mod tests {}
