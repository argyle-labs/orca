use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub const DEFAULT_LIMIT: u32 = 50;
pub const MAX_LIMIT: u32 = 200;

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase", default)]
#[schemars(
    description = "Pagination request, embedded in any `*.list` args struct.\n\nBoth fields are optional: omit-all = first page at [`DEFAULT_LIMIT`]."
)]
pub struct PageParams {
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Max items to return this page. Clamped to `[1, MAX_LIMIT]`; defaults to [`DEFAULT_LIMIT`] when unset."
    )]
    pub limit: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Opaque cursor from a previous page's `next_cursor`. Omit for the first page. Treat as a blob — its contents are an implementation detail."
    )]
    pub cursor: Option<String>,
}

impl PageParams {
    #[must_use]
    pub fn effective_limit(&self) -> usize {
        usize::try_from(self.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT))
            .unwrap_or(usize::MAX)
    }

    pub fn start_offset(&self) -> usize {
        self.cursor
            .as_deref()
            .and_then(decode_offset_cursor)
            .unwrap_or(0)
    }
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone)]
#[serde(rename_all = "camelCase")]
#[schemars(
    description = "One page of a `list` response. `items` holds the thin rows; `next_cursor` is `Some` when more rows remain (pass it back to fetch the next page) and `None` on the last page."
)]
pub struct Page<T> {
    #[schemars(description = "Rows for this page (already limited to the effective page size).")]
    pub items: Vec<T>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Opaque cursor for the next page, or `None` if this is the last page."
    )]
    pub next_cursor: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Total number of rows across all pages, when cheap to compute (in-memory lists). `None` when the source can't count without scanning."
    )]
    pub total: Option<u64>,
}

impl<T> Page<T> {
    #[must_use]
    pub fn from_slice(all: Vec<T>, params: &PageParams) -> Self {
        let total = u64::try_from(all.len()).unwrap_or(u64::MAX);
        let start = params.start_offset().min(all.len());
        let limit = params.effective_limit();
        let end = start.saturating_add(limit).min(all.len());
        let has_more = end < all.len();
        let items: Vec<T> = all.into_iter().skip(start).take(limit).collect();
        Self {
            items,
            next_cursor: has_more.then(|| encode_offset_cursor(end)),
            total: Some(total),
        }
    }

    #[must_use]
    pub const fn keyset(items: Vec<T>, next_cursor: Option<String>, total: Option<u64>) -> Self {
        Self {
            items,
            next_cursor,
            total,
        }
    }
}

#[must_use]
pub fn encode_offset_cursor(offset: usize) -> String {
    utils::encoding::base64url_encode(format!("off:{offset}").as_bytes())
}

#[must_use]
pub fn decode_offset_cursor(cursor: &str) -> Option<usize> {
    let raw = utils::encoding::base64url_decode(cursor).ok()?;
    let s = std::str::from_utf8(&raw).ok()?;
    s.strip_prefix("off:")?.parse::<usize>().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn effective_limit_clamps() -> anyhow::Result<()> {
        assert_eq!(
            PageParams::default().effective_limit(),
            usize::try_from(DEFAULT_LIMIT)?
        );
        assert_eq!(
            PageParams {
                limit: Some(0),
                cursor: None
            }
            .effective_limit(),
            1
        );
        assert_eq!(
            PageParams {
                limit: Some(9999),
                cursor: None
            }
            .effective_limit(),
            usize::try_from(MAX_LIMIT)?
        );
        Ok(())
    }

    #[test]
    fn cursor_roundtrip() {
        let c = encode_offset_cursor(50);
        assert_eq!(decode_offset_cursor(&c), Some(50));
        assert_eq!(decode_offset_cursor("garbage"), None);
    }

    #[test]
    fn paginate_slice_walks_all_pages() {
        let all: Vec<u32> = (0..125).collect();
        let p1 = Page::from_slice(
            all.clone(),
            &PageParams {
                limit: Some(50),
                cursor: None,
            },
        );
        assert_eq!(p1.items.len(), 50);
        assert_eq!(p1.total, Some(125));
        assert!(p1.next_cursor.is_some());

        let p2 = Page::from_slice(
            all.clone(),
            &PageParams {
                limit: Some(50),
                cursor: p1.next_cursor,
            },
        );
        assert_eq!(p2.items, (50..100).collect::<Vec<_>>());
        assert!(p2.next_cursor.is_some());

        let p3 = Page::from_slice(
            all,
            &PageParams {
                limit: Some(50),
                cursor: p2.next_cursor,
            },
        );
        assert_eq!(p3.items, (100..125).collect::<Vec<_>>());
        assert_eq!(p3.next_cursor, None);
    }
}
