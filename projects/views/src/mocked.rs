use std::sync::OnceLock;

use contract::{ErrorKind, OrcaError, ToolCtx};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::value::RawValue;

use crate::args::DraftValuesArgs;
use crate::model::{Draft, DraftMove};

const ISSUES: &str = "https://gitea.scottkey.me/argyle-labs/orca/issues/";
const ADMIN_ROLES: [&str; 2] = ["admin", "super-admin"];

#[derive(Debug, Clone, Copy)]
pub struct MockedOperation {
    pub operation: &'static str,
    pub issue: u32,
}

inventory::collect!(MockedOperation);

#[must_use]
pub fn mocked_operations() -> Vec<MockedOperation> {
    let mut all: Vec<MockedOperation> = inventory::iter::<MockedOperation>().copied().collect();
    all.sort_by_key(|op| op.operation);
    all
}

#[must_use]
pub fn mocked_operations_doc() -> String {
    let ops = mocked_operations();
    let rows: String = ops.iter().fold(String::new(), |mut out, op| {
        out.push_str("| `");
        out.push_str(op.operation);
        out.push_str("` | [orca#");
        out.push_str(&op.issue.to_string());
        out.push_str("](");
        out.push_str(ISSUES);
        out.push_str(&op.issue.to_string());
        out.push_str(") |\n");
        out
    });
    format!(
        "# Mocked operations\n\norca serves these view models as loud mocks until the linked issue lands. Each call logs `MOCKED: <operation> is not implemented; serving mock data. Fix: <issue>`, answers with an `X-Orca-Mocked` header, and the spec marks the operation `x-orca-mocked`. The list is checked by `cargo test -p orca-views`; it only shrinks.\n\n| Operation | Issue |\n| --- | --- |\n{rows}\n{} mocked operations.\n",
        ops.len()
    )
}

#[must_use]
pub fn mocked_issue(operation: &str) -> Option<String> {
    inventory::iter::<MockedOperation>()
        .find(|op| op.operation == operation)
        .map(|op| format!("{ISSUES}{}", op.issue))
}

pub(crate) trait Matches: PartialEq + Sized {
    fn matches(&self, recorded: &Self, _operation: &str) -> bool {
        self == recorded
    }

    fn into_draft(self) -> Option<DraftValuesArgs> {
        None
    }
}

impl Matches for DraftValuesArgs {
    fn matches(&self, recorded: &Self, operation: &str) -> bool {
        self.draft_id == recorded.draft_id
            && (operation != "draft.update" || self.step == recorded.step)
    }

    fn into_draft(self) -> Option<DraftValuesArgs> {
        Some(self)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Audience {
    Admin,
    Viewer,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Recorded {
    verb: String,
    audience: Audience,
    args: Box<RawValue>,
    status: u16,
    body: Box<RawValue>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Recording {
    records: Vec<Recorded>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RecordedError {
    kind: ErrorKind,
    message: String,
    #[serde(default)]
    code: Option<String>,
    #[serde(default)]
    field: Option<String>,
}

impl RecordedError {
    fn into_error(self) -> anyhow::Error {
        let mut err = OrcaError::new(self.kind, self.message);
        if let Some(code) = self.code {
            err = err.with_code(code);
        }
        if let Some(f) = self.field {
            err = err.with_field(f);
        }
        err.into()
    }
}

#[derive(Debug)]
pub(crate) struct Fixtures {
    seam: &'static str,
    raw: &'static str,
    parsed: OnceLock<Result<Vec<Recorded>, String>>,
}

impl Fixtures {
    pub(crate) const fn new(seam: &'static str, raw: &'static str) -> Self {
        Self {
            seam,
            raw,
            parsed: OnceLock::new(),
        }
    }

    fn records(&self) -> anyhow::Result<&[Recorded]> {
        self.parsed
            .get_or_init(|| {
                serde_json::from_str::<Recording>(self.raw)
                    .map(|r| r.records)
                    .map_err(|e| format!("mock fixtures for {}: {e}", self.seam))
            })
            .as_deref()
            .map_err(|e| OrcaError::internal(e.clone()).into())
    }
}

#[cfg(test)]
pub(crate) fn assert_typed<A, O>(fixtures: &Fixtures, operation: &str)
where
    A: DeserializeOwned + std::fmt::Debug,
    O: DeserializeOwned + std::fmt::Debug,
{
    let records = fixtures.records();
    assert!(records.is_ok(), "{operation}: {records:?}");
    let mut seen = 0_usize;
    for r in records
        .into_iter()
        .flatten()
        .filter(|r| r.verb == operation)
    {
        seen += 1;
        let args = serde_json::from_str::<A>(r.args.get());
        assert!(args.is_ok(), "{operation} args {}: {args:?}", r.args.get());
        if r.status >= 400 {
            let parsed = serde_json::from_str::<RecordedError>(r.body.get());
            assert!(parsed.is_ok(), "{operation} {}: {parsed:?}", r.args.get());
        } else {
            let parsed = serde_json::from_str::<O>(r.body.get());
            assert!(parsed.is_ok(), "{operation} {}: {parsed:?}", r.args.get());
        }
    }
    assert!(seen > 0, "{operation} has no fixture");
}

pub(crate) fn json<T: DeserializeOwned>(raw: &str) -> Result<T, String> {
    serde_json::from_str(raw).map_err(|e| e.to_string())
}

fn moved(mut draft: Draft, request: &DraftValuesArgs) -> Draft {
    let sequential = draft.next.is_some() || draft.back.is_some();
    let index = draft
        .steps
        .iter()
        .position(|s| s.id == request.step)
        .unwrap_or_default();
    let move_to = |i: usize, label: &str| {
        draft.steps.get(i).map(|s| DraftMove {
            step: s.id.clone(),
            label: label.to_owned(),
        })
    };
    let next = if sequential {
        move_to(index + 1, "Next")
    } else {
        None
    };
    let back = if sequential {
        index.checked_sub(1).and_then(|i| move_to(i, "Back"))
    } else {
        None
    };
    draft.preview = next.is_none().then(|| "Preview plan".to_owned());
    draft.next = next;
    draft.back = back;
    if draft.steps.iter().any(|s| s.id == request.step) {
        draft.step.clone_from(&request.step);
    }
    for s in &mut draft.steps {
        s.reachable = true;
    }
    draft.values.clone_from(&request.values);
    draft.problems = Vec::new();
    draft
}

fn reopened(records: &[Recorded], request: &DraftValuesArgs) -> anyhow::Result<Draft> {
    let opened = records
        .iter()
        .filter(|r| r.verb == "draft.open" && r.status < 400)
        .map(|r| serde_json::from_str::<Draft>(r.body.get()))
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .find(|d| d.id == request.draft_id)
        .ok_or_else(|| {
            OrcaError::new(ErrorKind::Conflict, "This editor expired. Open it again.")
                .with_code("plan.expired")
        })?;
    Ok(moved(opened, request))
}

fn unrecorded(operation: &str) -> anyhow::Error {
    match operation {
        "plan.apply" => OrcaError::new(
            ErrorKind::Conflict,
            "This mock has no recorded result for this plan. Preview it again.",
        )
        .with_code("plan.expired")
        .into(),
        _ => OrcaError::not_found(format!("This mock has no recorded answer for {operation}."))
            .with_code("view.not_found")
            .into(),
    }
}

fn answer<O: DeserializeOwned>(r: &Recorded) -> anyhow::Result<O> {
    if r.status >= 400 {
        return Err(serde_json::from_str::<RecordedError>(r.body.get())?.into_error());
    }
    Ok(serde_json::from_str(r.body.get())?)
}

pub(crate) fn serve<A, O>(
    fixtures: &Fixtures,
    operation: &str,
    args: A,
    ctx: &ToolCtx,
) -> anyhow::Result<O>
where
    A: DeserializeOwned + Matches,
    O: DeserializeOwned,
{
    let issue = mocked_issue(operation).unwrap_or_default();
    tracing::warn!(
        operation,
        issue = %issue,
        "MOCKED: {operation} is not implemented; serving mock data. Fix: {issue}"
    );
    let audience = if ctx
        .caller()
        .is_some_and(|c| ADMIN_ROLES.contains(&c.role.as_str()))
    {
        Audience::Admin
    } else {
        Audience::Viewer
    };
    let records = fixtures.records()?;
    let mut of_verb = records
        .iter()
        .filter(|r| r.verb == operation && r.audience == audience)
        .peekable();
    if of_verb.peek().is_none() {
        return Err(OrcaError::new(ErrorKind::Forbidden, "Needs admin")
            .with_code("auth.forbidden")
            .into());
    }
    let mut first = None;
    for r in of_verb {
        let recorded: A = serde_json::from_str(r.args.get())?;
        if args.matches(&recorded, operation) {
            return answer(r);
        }
        if first.is_none() && r.status < 400 {
            first = Some(r);
        }
    }
    match operation {
        "action.plan" | "draft.plan" | "plan.apply" => Err(unrecorded(operation)),
        "draft.update" => {
            let request = args.into_draft().ok_or_else(|| unrecorded(operation))?;
            Ok(serde_json::from_str(&serde_json::to_string(&reopened(
                records, &request,
            )?)?)?)
        }
        _ => {
            tracing::warn!(
                operation,
                "MOCKED: no fixture for these arguments; serving the first one"
            );
            first.map_or_else(|| Err(unrecorded(operation)), answer)
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_mocked_operations_list_is_current() {
        assert_eq!(
            super::mocked_operations_doc(),
            include_str!("../../../docs/mocked-operations.md")
        );
    }
}
