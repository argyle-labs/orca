use uuid::Uuid;

use crate::model::{
    ActionIntent, ActionOpens, AllowedAction, Attention, Block, ChartSlice, ChartUnit,
    DestinationKind, Fact, HealthLevel, LinkTarget, Progress, Ref, RefKind, RemediationView, Row,
    SeamPage, Segment, SegmentAddr, SegmentRef, SegmentText, Status, Tile, Tone, Wording,
};

pub(crate) const TOP_ATTENTION: usize = 2;

#[must_use]
pub(crate) fn id_of(raw: &str) -> Uuid {
    crate::keys::id_for(raw)
}

#[must_use]
pub(crate) fn reference(kind: RefKind, raw_id: &str, name: &str) -> Ref {
    Ref {
        id: id_of(raw_id),
        kind,
        name: name.to_owned(),
    }
}

#[must_use]
pub(crate) fn txt(text: &str) -> Wording {
    vec![Segment::Text(SegmentText {
        text: text.to_owned(),
    })]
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
pub(crate) fn status(label: &str, tone: Tone) -> Status {
    Status {
        label: label.to_owned(),
        tone,
    }
}

#[must_use]
pub(crate) const fn target(kind: DestinationKind, id: Option<Uuid>) -> LinkTarget {
    LinkTarget { kind, id }
}

#[must_use]
pub(crate) fn fact(id: &str, label: &str, value: Wording) -> Fact {
    Fact {
        id: id.to_owned(),
        label: label.to_owned(),
        value,
    }
}

#[must_use]
pub(crate) fn tile(id: &str, label: &str, value: usize, health: HealthLevel) -> Tile {
    Tile {
        id: id.to_owned(),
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
    pub(crate) progress: Option<Progress>,
    pub(crate) link: Option<LinkTarget>,
}

#[must_use]
pub(crate) fn row(key: &str, name: Wording, summary: Wording, parts: RowParts) -> Row {
    Row {
        id: id_of(key),
        name,
        summary,
        status: parts.status,
        badges: parts.badges,
        progress: parts.progress,
        link: parts.link,
        source: None,
        remediation: None,
        actions: Vec::new(),
    }
}

#[must_use]
pub(crate) fn rows(id: &str, title: &str, items: Vec<Row>, empty: &str) -> Block {
    Block::Rows {
        id: id.to_owned(),
        title: title.to_owned(),
        rows: items,
        empty: txt(empty),
        actions: Vec::new(),
    }
}

#[must_use]
pub(crate) fn facts(id: &str, title: &str, items: Vec<Fact>) -> Block {
    Block::Facts {
        id: id.to_owned(),
        title: title.to_owned(),
        facts: items,
        actions: Vec::new(),
    }
}

#[must_use]
pub(crate) fn link(id: &str, label: &str, aria: Wording, to: LinkTarget) -> AllowedAction {
    AllowedAction {
        id: id.to_owned(),
        label: txt(label),
        aria_label: aria,
        intent: ActionIntent::Secondary,
        available: true,
        reason: None,
        opens: ActionOpens::Link { target: to },
    }
}

#[derive(Debug)]
pub(crate) struct Trouble {
    pub(crate) health: HealthLevel,
    pub(crate) title: Wording,
    pub(crate) cause: Wording,
    pub(crate) remedies: Vec<AllowedAction>,
}

#[must_use]
pub(crate) fn attention(key: &str, finding: Trouble, to: LinkTarget) -> Attention {
    Attention {
        id: key.to_owned(),
        health: finding.health,
        title: finding.title,
        cause: Some(finding.cause),
        actions: finding.remedies,
        target: to,
    }
}

#[must_use]
pub(crate) fn remediation(key: &str, finding: Trouble) -> RemediationView {
    RemediationView {
        id: key.to_owned(),
        health: finding.health,
        title: finding.title,
        cause: Some(finding.cause),
        actions: finding.remedies,
    }
}

#[must_use]
pub(crate) fn slice(id: &str, label: &str, value: usize, tone: Tone) -> ChartSlice {
    ChartSlice {
        id: id.to_owned(),
        label: txt(label),
        value: f64::from(u32::try_from(value).unwrap_or(u32::MAX)),
        tone,
        target: None,
    }
}

#[must_use]
pub(crate) fn breakdown(id: &str, title: &str, slices: Vec<ChartSlice>) -> Block {
    Block::Breakdown {
        id: id.to_owned(),
        title: title.to_owned(),
        unit: ChartUnit::Count,
        total: slices.iter().map(|s| s.value).sum(),
        slices: slices.into_iter().filter(|s| s.value > 0.0).collect(),
    }
}

#[must_use]
pub(crate) fn worst(levels: impl IntoIterator<Item = HealthLevel>) -> HealthLevel {
    levels
        .into_iter()
        .fold(HealthLevel::Ok, |acc, h| match (acc, h) {
            (HealthLevel::Critical, _) | (_, HealthLevel::Critical) => HealthLevel::Critical,
            (HealthLevel::Warn, _) | (_, HealthLevel::Warn) => HealthLevel::Warn,
            (HealthLevel::Unknown, _) | (_, HealthLevel::Unknown) => HealthLevel::Unknown,
            (HealthLevel::Ok, HealthLevel::Ok) => HealthLevel::Ok,
        })
}

#[must_use]
pub(crate) fn headline(attention: usize, healthy: &str) -> Wording {
    match attention {
        0 => txt(healthy),
        1 => txt("1 needs attention"),
        n => txt(&format!("{n} need attention")),
    }
}

#[must_use]
pub(crate) fn page(
    title: &str,
    subtitle: &str,
    mut attention: Vec<Attention>,
    healthy: &str,
) -> SeamPage {
    let health = worst(attention.iter().map(|a| a.health));
    let count = attention.len();
    attention.truncate(TOP_ATTENTION);
    SeamPage {
        title: txt(title),
        subtitle: Some(txt(subtitle)),
        health,
        headline: headline(count, healthy),
        tiles: Vec::new(),
        attention,
        blocks: Vec::new(),
        actions: Vec::new(),
    }
}
