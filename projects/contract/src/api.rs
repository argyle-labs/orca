use crate::channel::Channel;
use crate::error::ErrorKind;
use crate::paging::{DEFAULT_LIMIT, MAX_LIMIT, PageParams};
use crate::plan::{ExecutionPlan, PlannedChange};
use crate::remediation::Remediation;

#[orca_macros::object(args, copy, eq, default, description = "Order of a sorted list.")]
pub enum SortDir {
    #[default]
    Asc,
    Desc,
}

impl SortDir {
    #[must_use]
    pub const fn apply(self, ordering: std::cmp::Ordering) -> std::cmp::Ordering {
        match self {
            Self::Asc => ordering,
            Self::Desc => ordering.reverse(),
        }
    }
}

#[orca_macros::object(
    args,
    eq,
    description = "How a list is ordered: one of the resource's sort keys, and a direction."
)]
#[schemars(rename = "Sort_for_{S}")]
pub struct Sort<S: clap::ValueEnum + Clone + Send + Sync + 'static> {
    #[arg(id = "sort", long = "sort", required = false)]
    #[orca(description = "The resource's sort key.")]
    pub key: S,
    #[arg(long, default_value = "asc")]
    #[orca(default)]
    pub dir: SortDir,
}

#[orca_macros::object(
    args,
    eq,
    description = "The request of every list: paging, search, the resource's typed filter and its sort."
)]
#[schemars(rename = "ListQuery_for_{F}_and_{S}")]
pub struct ListQuery<F, S>
where
    F: clap::Args + Default,
    S: clap::ValueEnum + Clone + Send + Sync + 'static,
{
    #[arg(long)]
    #[orca(
        optional,
        description = "Cursor from the previous page's `nextCursor`; omit for the first page."
    )]
    pub cursor: Option<String>,
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..=i64::from(MAX_LIMIT)))]
    #[orca(optional, description = "Rows per page, 1 to 200; 50 when omitted.")]
    pub limit: Option<u32>,
    #[arg(long)]
    #[orca(optional, description = "Server-side search text.")]
    pub q: Option<String>,
    #[command(flatten)]
    #[orca(default, description = "The resource's typed filter.")]
    pub filter: F,
    #[command(flatten)]
    #[orca(skip_if_none)]
    pub sort: Option<Sort<S>>,
}

impl<F, S> ListQuery<F, S>
where
    F: clap::Args + Default,
    S: clap::ValueEnum + Clone + Send + Sync + 'static,
{
    #[must_use]
    pub fn effective_limit(&self) -> u32 {
        self.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT)
    }

    #[must_use]
    pub fn page_params(&self) -> PageParams {
        PageParams {
            limit: Some(self.effective_limit()),
            cursor: self.cursor.clone(),
        }
    }
}

#[orca_macros::object(
    description = "The result of a write: the change was applied and here is the new value, or it was a dry run and here is the plan."
)]
#[orca(tag = "kind")]
#[schemars(rename = "Mutation_for_{T}")]
pub enum Mutation<T> {
    #[orca(description = "The change was made; `value` is the resource after it.")]
    Applied { value: T },
    #[orca(description = "Nothing was changed; `plan` is what applying would do.")]
    Plan { plan: Box<ExecutionPlan> },
    #[orca(other, description = "A kind of result this client does not know.")]
    Unknown,
}

impl<T> Mutation<T> {
    #[must_use]
    pub fn unchanged(tool: &str, value: T, ctx: &crate::ToolCtx) -> Self {
        if !ctx.dry_run() {
            return Self::Applied { value };
        }
        let plan = ExecutionPlan::generic(tool, serde_json::json!({}).into())
            .detailed("nothing would change".to_owned(), Vec::new());
        Self::Plan {
            plan: Box::new(plan),
        }
    }

    #[must_use]
    pub fn planned(tool: &str, resource: &str, id: &str, summary: String, action: &str) -> Self {
        let plan = ExecutionPlan::generic(tool, serde_json::json!({ "id": id }).into()).detailed(
            summary,
            vec![PlannedChange::new(format!("{resource}/{id}"), action)],
        );
        Self::Plan {
            plan: Box::new(plan),
        }
    }
}

#[orca_macros::object(
    description = "Every failure: a stable code, a message, and the actions that resolve it."
)]
#[schemars(rename = "Error")]
pub struct ApiError {
    pub code: ErrorKind,
    pub message: String,
    #[orca(
        optional,
        description = "The field the failure is about, as a dotted path spelled as the API spells it."
    )]
    pub field: Option<String>,
    #[orca(
        default,
        description = "The steps that fix it. Callers other than admins get them only on a refusal."
    )]
    pub remediation: Vec<Remediation>,
    #[orca(
        optional,
        description = "Why a refusal was made. Present only for admins and super-admins."
    )]
    pub detail: Option<String>,
}

impl ApiError {
    #[must_use]
    pub fn for_role(mut self, role: Option<&str>) -> Self {
        if !matches!(role, Some("admin" | "super-admin")) {
            self.detail = None;
            if self.code != ErrorKind::Forbidden {
                self.remediation = Vec::new();
            }
        }
        self
    }
}

impl From<&anyhow::Error> for ApiError {
    fn from(err: &anyhow::Error) -> Self {
        let Some(known) = err
            .chain()
            .find_map(|c| c.downcast_ref::<crate::OrcaError>())
        else {
            return Self {
                code: ErrorKind::Internal,
                message: err.to_string(),
                field: None,
                remediation: Vec::new(),
                detail: None,
            };
        };
        Self {
            code: known.kind,
            message: known.message.clone(),
            field: known.field.clone(),
            remediation: known.remediation.as_deref().cloned().into_iter().collect(),
            detail: known.detail.as_deref().map(str::to_owned),
        }
    }
}

pub fn parse_json<T: serde::de::DeserializeOwned>(raw: &str) -> Result<T, String> {
    serde_json::from_str(raw).map_err(|e| e.to_string())
}

#[orca_macros::object(
    args,
    default,
    description = "Which rows a bulk PATCH matches: the resource's typed filter, or every row with `all`."
)]
#[schemars(rename = "BulkFilter_for_{F}")]
pub struct BulkFilter<F: clap::Args> {
    #[command(flatten)]
    #[orca(flatten)]
    pub fields: F,
    #[arg(long = "all")]
    #[orca(
        default,
        description = "Match every row; required when no filter field is set."
    )]
    pub all: bool,
}

pub trait IsEmpty {
    fn is_empty(&self) -> bool;
}

impl<F: clap::Args + IsEmpty> IsEmpty for BulkFilter<F> {
    fn is_empty(&self) -> bool {
        self.fields.is_empty()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BulkWave {
    pub ids: Vec<String>,
    pub limit: Option<u32>,
}

#[orca_macros::object(description = "What a bulk PATCH did to one row.")]
#[orca(tag = "kind")]
#[schemars(rename = "BulkOutcome_for_{T}")]
pub enum BulkOutcome<T> {
    #[orca(description = "The change was made; `value` is the row after it.")]
    Applied { value: T },
    #[orca(description = "The change failed on this row.")]
    Failed { error: ApiError },
    #[orca(description = "Not attempted because the row `causedBy` failed first.")]
    Skipped { reason: String, caused_by: String },
    #[orca(other, description = "A kind of result this client does not know.")]
    Unknown,
}

#[orca_macros::object(description = "One row of a bulk PATCH and what happened to it.")]
#[schemars(rename = "BulkItem_for_{T}")]
pub struct BulkItem<T> {
    pub id: String,
    pub result: BulkOutcome<T>,
}

#[orca_macros::object(
    description = "The result of applying a bulk PATCH plan: every frozen row, in the order it ran."
)]
#[schemars(rename = "BulkResult_for_{T}")]
pub struct BulkResult<T> {
    pub items: Vec<BulkItem<T>>,
}

#[orca_macros::object(
    args,
    copy,
    eq,
    ord,
    default,
    description = "Overall health of a resource."
)]
pub enum HealthState {
    Ok,
    Degraded,
    Down,
    #[default]
    #[orca(other)]
    Unknown,
}

pub use crate::diagnostics::Finding;

#[orca_macros::object(
    default,
    description = "The health carried by every resource: its state and its findings."
)]
pub struct Health {
    pub state: HealthState,
    #[orca(default)]
    pub findings: Vec<Finding>,
}

impl Health {
    #[must_use]
    pub fn of(findings: Vec<Finding>) -> Self {
        use crate::diagnostics::Severity;
        let has = |wanted: Severity| findings.iter().any(|f| f.severity == wanted);
        let state = if has(Severity::Crit) {
            HealthState::Down
        } else if has(Severity::Warn) {
            HealthState::Degraded
        } else {
            HealthState::Ok
        };
        Self { state, findings }
    }
}

#[orca_macros::object(
    eq,
    description = "The version of anything orca updates: what runs, what is available, the channel it follows and its pin."
)]
pub struct Versioned {
    pub version: String,
    #[orca(optional)]
    pub available: Option<String>,
    pub channel: Channel,
    #[orca(
        optional,
        description = "The version it is held at; `null` follows the channel."
    )]
    pub pin: Option<String>,
}

#[orca_macros::object(
    eq,
    description = "An opaque position in a stream or a list; pass it back unchanged to resume."
)]
#[orca(transparent)]
pub struct Cursor(pub String);

#[orca_macros::object(copy, eq, description = "What a change did to a watched query.")]
pub enum ChangeOp {
    #[orca(description = "The row was created or changed.")]
    Upsert,
    #[orca(description = "The row was deleted.")]
    Delete,
    #[orca(description = "The row no longer matches the query.")]
    Leave,
    #[orca(description = "The cursor can no longer resume; refetch the query.")]
    Resync,
    #[orca(other, description = "An operation this client does not know.")]
    Unknown,
}

#[orca_macros::object(
    description = "One message of a `watch=true` stream: the cursor to resume from, what happened, and the row."
)]
#[schemars(rename = "Change_for_{T}")]
pub struct Change<T> {
    pub cursor: Cursor,
    pub op: ChangeOp,
    pub value: T,
}

#[orca_macros::object(
    args,
    copy,
    eq,
    default,
    description = "The filter of a resource that has nothing to filter."
)]
pub struct NoFilter {}

impl IsEmpty for NoFilter {
    fn is_empty(&self) -> bool {
        true
    }
}

impl<T> crate::resource::Filterable<T> for NoFilter {
    fn matches(&self, _item: &T) -> bool {
        true
    }
}

#[orca_macros::object(
    args,
    copy,
    eq,
    description = "The sort key of a resource whose list has one fixed order."
)]
pub enum NoSortKey {}

impl<T> crate::resource::Sortable<T> for NoSortKey {
    fn compare(self, _a: &T, _b: &T) -> std::cmp::Ordering {
        match self {}
    }

    fn by_id(_a: &T, _b: &T) -> std::cmp::Ordering {
        std::cmp::Ordering::Equal
    }

    fn id_of(_item: &T) -> String {
        String::new()
    }

    fn sort_values(self, _item: &T) -> anyhow::Result<Vec<crate::paging::SortValue>> {
        match self {}
    }

    fn compare_values(
        self,
        _item: &T,
        _values: &[crate::paging::SortValue],
    ) -> Option<std::cmp::Ordering> {
        match self {}
    }

    fn id_value(_item: &T) -> anyhow::Result<crate::paging::SortValue> {
        crate::paging::sort_value(&())
    }

    fn compare_id(_item: &T, _id: &crate::paging::SortValue) -> Option<std::cmp::Ordering> {
        Some(std::cmp::Ordering::Equal)
    }
}

#[orca_macros::object(
    args,
    copy,
    eq,
    default,
    description = "The address of a singleton resource: there is only one, so nothing names it."
)]
pub struct Singleton {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mutation_is_discriminated_on_kind() {
        let applied: Mutation<u32> = Mutation::Applied { value: 7 };
        let json = serde_json::to_string(&applied).unwrap_or_default();
        assert_eq!(json, r#"{"kind":"applied","value":7}"#);
    }

    #[test]
    fn everyone_sees_how_to_resolve_a_refusal_and_which_field_failed() {
        let fix = || crate::ManualSteps::new("why").step("do", "this");
        let shown = |error: crate::OrcaError, role| {
            ApiError::from(&error.with_field("a.b").into()).for_role(role)
        };
        let refused = shown(
            crate::OrcaError::forbidden("no").with_remediation(fix()),
            None,
        );
        assert_eq!(refused.remediation.len(), 1);
        assert_eq!(refused.field.as_deref(), Some("a.b"));
        let broken = || crate::OrcaError::conflict("no").with_remediation(fix());
        assert!(shown(broken(), Some("read")).remediation.is_empty());
        assert_eq!(shown(broken(), Some("admin")).remediation.len(), 1);
    }

    #[orca_macros::object(args, default, description = "A filter with one field.")]
    pub(super) struct NameFilter {
        #[arg(long)]
        #[orca(optional)]
        pub(super) name: Option<String>,
    }

    impl IsEmpty for NameFilter {
        fn is_empty(&self) -> bool {
            self.name.is_none()
        }
    }

    #[test]
    fn bulk_filter_is_empty_until_a_field_is_set() {
        let mut filter = BulkFilter::<NameFilter>::default();
        assert!(filter.is_empty());
        filter.fields.name = Some("plex".to_owned());
        assert!(!filter.is_empty());
    }

    #[test]
    fn list_query_limit_defaults_and_clamps() {
        let mut query = ListQuery::<NoFilter, NoSortKey> {
            cursor: None,
            limit: None,
            q: None,
            filter: NoFilter {},
            sort: None,
        };
        assert_eq!(query.effective_limit(), DEFAULT_LIMIT);
        query.limit = Some(9_999);
        assert_eq!(query.effective_limit(), MAX_LIMIT);
    }
}
