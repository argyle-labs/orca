use contract::remediation::{ManualStep, ManualSteps, Remediation, Remedy};
use contract::{JsonAny, ToolCtx};
use uuid::Uuid;

use crate::model::{
    ActionIntent, ActionOpens, AllowedAction, Attention, Block, ChartSlice, ChartUnit,
    DestinationKind, Fact, HealthLevel, ItemKey, LinkTarget, Ref, RemediationView, RichText, Row,
    SeamPage, Segment, SegmentAddr, SegmentRef, SegmentText, SegmentTime, Status, StepView, Tile,
    Tone,
};

pub(crate) const TOP_ATTENTION: usize = 2;

#[must_use]
pub(crate) fn txt(text: &str) -> RichText {
    vec![word(text)]
}

#[must_use]
pub(crate) fn of_ref(r: &Ref) -> Segment {
    Segment::Ref(SegmentRef { r#ref: r.clone() })
}

#[must_use]
pub(crate) fn word(text: &str) -> Segment {
    Segment::Text(SegmentText {
        text: text.to_owned(),
    })
}

#[must_use]
pub(crate) fn addr(value: &str) -> Segment {
    Segment::Addr(SegmentAddr {
        addr: value.to_owned(),
    })
}

#[must_use]
pub(crate) const fn at(time: utils::time::Timestamp) -> Segment {
    Segment::Time(SegmentTime { time })
}

#[must_use]
pub(crate) fn named(r: Option<&Ref>, fallback: &str) -> Segment {
    r.map_or_else(|| word(fallback), of_ref)
}

#[must_use]
pub(crate) fn count(n: usize, one: &str, many: &str) -> String {
    match n {
        1 => format!("1 {one}"),
        n => format!("{n} {many}"),
    }
}

#[must_use]
pub(crate) fn status(label: &str, tone: Tone) -> Status {
    Status {
        label: label.to_owned(),
        tone,
    }
}

#[must_use]
pub(crate) const fn target(kind: DestinationKind, id: Option<Uuid>) -> LinkTarget {
    LinkTarget {
        kind,
        id,
        name: None,
    }
}

#[must_use]
pub(crate) fn fact(key: &str, label: &str, value: RichText) -> Fact {
    Fact {
        key: ItemKey::of(&[key]),
        label: label.to_owned(),
        value,
    }
}

#[must_use]
pub(crate) fn tile(key: &str, label: &str, value: usize, health: HealthLevel) -> Tile {
    Tile {
        key: ItemKey::of(&[key]),
        label: label.to_owned(),
        value: txt(&value.to_string()),
        health,
        target: None,
    }
}

#[derive(Debug, Default)]
pub(crate) struct RowParts {
    pub(crate) status: Option<Status>,
    pub(crate) badges: Vec<Status>,
    pub(crate) progress: Option<crate::model::Progress>,
    pub(crate) link: Option<LinkTarget>,
    pub(crate) actions: Vec<AllowedAction>,
}

#[must_use]
pub(crate) fn row(key: ItemKey, name: RichText, summary: RichText, parts: RowParts) -> Row {
    Row {
        key,
        name,
        summary,
        status: parts.status,
        badges: parts.badges,
        progress: parts.progress,
        link: parts.link,
        remediation: None,
        actions: parts.actions,
    }
}

#[must_use]
pub(crate) fn rows(key: &str, title: &str, items: Vec<Row>, empty: &str) -> Block {
    Block::Rows {
        key: ItemKey::of(&[key]),
        title: title.to_owned(),
        total: items.len(),
        rows: items,
        empty: txt(empty),
    }
}

#[must_use]
pub(crate) fn facts(key: &str, title: &str, items: Vec<Fact>) -> Block {
    Block::Facts {
        key: ItemKey::of(&[key]),
        title: title.to_owned(),
        facts: items,
    }
}

#[must_use]
pub(crate) fn link(key: ItemKey, label: &str, aria: RichText, to: LinkTarget) -> AllowedAction {
    AllowedAction {
        key,
        label: txt(label),
        aria_label: aria,
        intent: ActionIntent::Secondary,
        available: true,
        reason: None,
        opens: ActionOpens::Link { target: to },
    }
}

#[derive(Debug)]
pub(crate) struct Concern {
    pub(crate) key: ItemKey,
    pub(crate) health: HealthLevel,
    pub(crate) title: RichText,
    pub(crate) remedy: Remedy,
}

#[must_use]
pub(crate) fn automatic<A: serde::Serialize>(
    label: &str,
    cause: &str,
    tool: &str,
    args: &A,
) -> Remedy {
    Remedy {
        id: tool.to_owned(),
        title: label.to_owned(),
        cause: Some(cause.to_owned()),
        actions: serde_json::to_value(args)
            .map(|args| Remediation::Automatic {
                tool: tool.to_owned(),
                args: JsonAny(args),
            })
            .into_iter()
            .collect(),
    }
}

#[must_use]
pub(crate) fn manual(label: &str, cause: &str, steps: &[(&str, &str)]) -> Remedy {
    let mut manual = ManualSteps::new(cause);
    manual.steps = steps
        .iter()
        .map(|(title, detail)| ManualStep {
            title: (*title).to_owned(),
            detail: (*detail).to_owned(),
            command: None,
            file: None,
            verify: None,
            host: None,
            run_as: None,
        })
        .collect();
    Remedy {
        id: label.to_owned(),
        title: label.to_owned(),
        cause: Some(cause.to_owned()),
        actions: vec![Remediation::Manual(manual)],
    }
}

fn remedy_actions(key: &ItemKey, remedy: &Remedy, ctx: &ToolCtx) -> Vec<AllowedAction> {
    remedy
        .actions
        .iter()
        .map(|action| match action {
            Remediation::Automatic { tool, args } => crate::actions::offer(
                ctx,
                crate::actions::Offered {
                    key: key.under("fix"),
                    verb: tool,
                    label: &remedy.title,
                    intent: ActionIntent::Primary,
                },
                args,
            ),
            Remediation::Manual(steps) => AllowedAction {
                key: key.under("steps"),
                label: txt(&remedy.title),
                aria_label: txt(&remedy.title),
                intent: ActionIntent::Secondary,
                available: true,
                reason: None,
                opens: ActionOpens::Steps {
                    reason: steps.reason.clone(),
                    steps: steps
                        .steps
                        .iter()
                        .map(|s| StepView {
                            title: s.title.clone(),
                            detail: s.detail.clone(),
                            command: s.command.clone(),
                        })
                        .collect(),
                },
            },
        })
        .collect()
}

#[must_use]
pub(crate) fn remediation(finding: &Concern, ctx: &ToolCtx) -> RemediationView {
    RemediationView {
        key: finding.key.clone(),
        health: finding.health,
        title: finding.title.clone(),
        cause: txt(finding.remedy.cause.as_deref().unwrap_or("")),
        actions: remedy_actions(&finding.key, &finding.remedy, ctx),
    }
}

#[must_use]
pub(crate) fn attention(finding: &Concern, to: LinkTarget, ctx: &ToolCtx) -> Attention {
    Attention {
        remedy: remediation(finding, ctx),
        target: to,
    }
}

#[must_use]
pub(crate) fn slice(key: &str, label: &str, value: usize, tone: Tone) -> ChartSlice {
    ChartSlice {
        key: ItemKey::of(&[key]),
        label: txt(label),
        value: f64::from(u32::try_from(value).unwrap_or(u32::MAX)),
        tone,
        target: None,
    }
}

#[must_use]
pub(crate) fn breakdown(key: &str, title: &str, slices: Vec<ChartSlice>) -> Block {
    Block::Breakdown {
        key: ItemKey::of(&[key]),
        title: title.to_owned(),
        unit: ChartUnit::Count,
        total: slices.iter().map(|s| s.value).sum(),
        slices: slices.into_iter().filter(|s| s.value > 0.0).collect(),
    }
}

#[must_use]
pub(crate) fn grouped<'a>(
    key: &str,
    title: &str,
    labels: impl IntoIterator<Item = &'a str>,
) -> Block {
    let mut counted: std::collections::BTreeMap<&str, usize> = std::collections::BTreeMap::new();
    for label in labels {
        *counted.entry(label).or_default() += 1;
    }
    breakdown(
        key,
        title,
        counted
            .into_iter()
            .map(|(label, n)| slice(label, label, n, Tone::Info))
            .collect(),
    )
}

#[must_use]
pub(crate) fn worst(levels: impl IntoIterator<Item = HealthLevel>) -> HealthLevel {
    levels.into_iter().max().unwrap_or(HealthLevel::Ok)
}

#[must_use]
pub(crate) fn headline(attention: usize, healthy: &str) -> RichText {
    match attention {
        0 => txt(healthy),
        1 => txt("1 item needs attention"),
        n => txt(&format!("{n} items need attention")),
    }
}

#[must_use]
pub(crate) fn page(
    title: &str,
    subtitle: &str,
    mut attention: Vec<Attention>,
    healthy: &str,
) -> SeamPage {
    let health = worst(attention.iter().map(|a| a.remedy.health));
    let found = attention.len();
    attention.truncate(TOP_ATTENTION);
    SeamPage {
        title: txt(title),
        subtitle: Some(txt(subtitle)),
        health,
        headline: headline(found, healthy),
        tiles: Vec::new(),
        attention,
        blocks: Vec::new(),
        actions: Vec::new(),
    }
}

#[must_use]
pub(crate) fn health_of(attention: &[Attention]) -> HealthLevel {
    worst(attention.iter().map(|a| a.remedy.health))
}
