use crate::api::SortDir;
use crate::resource::{Filterable, Query, Resource, Sortable};

pub const DEFAULT_LIMIT: u32 = 50;
pub const MAX_LIMIT: u32 = 200;

#[derive::orca_struct(
    eq,
    default,
    description = "Pagination request, embedded in any `*.list` args struct.\n\nBoth fields are optional: omit-all = first page at [`DEFAULT_LIMIT`]."
)]
#[orca(default)]
pub struct PageParams {
    #[orca(
        skip_if_none,
        description = "Max items to return this page. Clamped to `[1, MAX_LIMIT]`; defaults to [`DEFAULT_LIMIT`] when unset."
    )]
    pub limit: Option<u32>,
    #[orca(
        skip_if_none,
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

#[derive::orca_struct(
    description = "One page of a `list` response. `items` holds the thin rows; `next_cursor` is `Some` when more rows remain (pass it back to fetch the next page) and `None` on the last page."
)]
pub struct Page<T> {
    #[orca(description = "Rows for this page (already limited to the effective page size).")]
    pub items: Vec<T>,
    #[orca(
        skip_if_none,
        description = "Opaque cursor for the next page, or `None` if this is the last page."
    )]
    pub next_cursor: Option<String>,
    #[orca(
        skip_if_none,
        description = "Total number of rows across all pages, when cheap to compute (in-memory lists). `None` when the source can't count without scanning."
    )]
    pub total: Option<u64>,
    #[orca(
        default,
        skip_if = "Vec::is_empty",
        description = "Findings about the collection as a whole, such as a provider that could not be read; per-item findings stay on each item."
    )]
    pub findings: Vec<crate::api::Finding>,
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
            findings: Vec::new(),
        }
    }

    #[must_use]
    pub const fn keyset(items: Vec<T>, next_cursor: Option<String>, total: Option<u64>) -> Self {
        Self {
            items,
            next_cursor,
            total,
            findings: Vec::new(),
        }
    }

    #[must_use]
    pub fn with_findings(mut self, findings: Vec<crate::api::Finding>) -> Self {
        self.findings = findings;
        self
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ListQuery {
    pub search: Option<String>,
    pub page: PageParams,
}

impl ListQuery {
    #[must_use]
    pub fn matches<'a>(&self, fields: impl IntoIterator<Item = &'a str>) -> bool {
        let Some(needle) = self
            .search
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return true;
        };
        let needle = needle.to_lowercase();
        fields
            .into_iter()
            .any(|f| f.to_lowercase().contains(&needle))
    }

    #[must_use]
    pub fn apply<T, const N: usize>(
        &self,
        all: Vec<T>,
        fields: impl Fn(&T) -> [&str; N],
    ) -> Page<T> {
        let wanted: Vec<T> = all
            .into_iter()
            .filter(|t| self.matches(fields(t)))
            .collect();
        Page::from_slice(wanted, &self.page)
    }
}

#[must_use]
pub fn paged<R: Resource>(mut items: Vec<R::Item>, query: &Query<R>) -> Page<R::Item> {
    let search = ListQuery {
        search: query.q.clone(),
        page: query.page_params(),
    };
    let searching = search
        .search
        .as_deref()
        .is_some_and(|q| !q.trim().is_empty());
    items.retain(|item| {
        query.filter.matches(item)
            && (!searching || search.matches(<R::Filter as Filterable<R::Item>>::searched(item)))
    });
    let (key, dir) = query.sort.as_ref().map_or(
        (<R::SortKey as Sortable<R::Item>>::DEFAULT, SortDir::Asc),
        |sort| (Some(sort.key), sort.dir),
    );
    items.sort_by(|a, b| {
        dir.apply(key.map_or_else(
            || <R::SortKey as Sortable<R::Item>>::by_id(a, b),
            |key| key.compare(a, b),
        ))
    });
    Page::from_slice(items, &search.page)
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
    fn list_query_searches_case_insensitively_then_pages() {
        let query = ListQuery {
            search: Some("FLEET".into()),
            page: PageParams::default(),
        };
        let page = query.apply(vec!["fleet-a", "other", "Fleet-b"], |s| [*s]);
        assert_eq!(page.items, ["fleet-a", "Fleet-b"]);
        assert_eq!(page.total, Some(2));
        assert_eq!(
            ListQuery::default().apply(vec![1, 2], |_| [""]).items,
            [1, 2]
        );
    }

    #[test]
    fn page_findings_are_omitted_when_empty_and_kept_when_set() {
        let bare = serde_json::to_value(Page::from_slice(vec![1], &PageParams::default()));
        assert!(bare.is_ok_and(|v| v.get("findings").is_none()));
        let finding = crate::api::Finding {
            id: "network.unlisted".into(),
            cause: "a provider could not be read".into(),
            remediation: Vec::new(),
            dismissed: false,
        };
        let page = Page::from_slice(vec![1], &PageParams::default()).with_findings(vec![finding]);
        let shown = serde_json::to_value(&page);
        assert!(shown.is_ok_and(|v| v["findings"][0]["id"] == "network.unlisted"));
    }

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
