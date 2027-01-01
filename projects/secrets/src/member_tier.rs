use anyhow::Result;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemberTier {
    Unjoined,
    Secure,
    Insecure,
}

#[derive(Debug, Clone, Copy)]
pub struct MemberTierSource(pub fn(db::table::Tx<'_>) -> Result<MemberTier>);

inventory::collect!(MemberTierSource);

#[cfg(any(test, feature = "test-util"))]
static PINNED: std::sync::RwLock<Option<MemberTier>> = std::sync::RwLock::new(None);

#[cfg(any(test, feature = "test-util"))]
pub fn pin_member_tier(tier: Option<MemberTier>) {
    if let Ok(mut pinned) = PINNED.write() {
        *pinned = tier;
    }
}

pub(crate) fn member_tier(conn: &rusqlite::Connection) -> Result<MemberTier> {
    #[cfg(any(test, feature = "test-util"))]
    if let Some(tier) = PINNED.read().ok().and_then(|pinned| *pinned) {
        return Ok(tier);
    }
    inventory::iter::<MemberTierSource>()
        .next()
        .map_or(Ok(MemberTier::Unjoined), |source| {
            db::table::on_connection(conn, source.0)
        })
}
