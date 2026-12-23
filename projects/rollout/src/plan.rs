use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use system::system_id::SystemId;
use system::update_state::Channel;
use system_lifecycle::target_roll::at_or_past;
use utils::id::Id;

use crate::policy::{
    CONTROLLER_RING, Effective, FLEET_RING, MaintenanceWindow, RolloutPolicy, UpdateMode,
};
use crate::release::{Artifact, SignatureCheck, Verification, toolkit_compatible};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(description = "Where a roll plan is in its life.")]
pub enum PlanState {
    #[schemars(
        description = "Recorded; the current ring rolls when its UTC maintenance window opens and the previous ring has soaked."
    )]
    Scheduled,
    #[schemars(description = "A ring is being applied right now.")]
    Rolling,
    #[schemars(description = "An operator paused it; nothing rolls until it is resumed.")]
    Paused,
    #[schemars(
        description = "A system failed; it was rolled back where possible and nothing further rolls until an operator resumes or skips."
    )]
    Halted,
    #[schemars(description = "Every automatic target is done.")]
    Completed,
    #[schemars(description = "An operator skipped this release; it will not roll.")]
    Skipped,
    #[schemars(
        description = "A newer release on the same channel, or a new policy revision, replaced it before any ring started."
    )]
    Superseded,
}

impl PlanState {
    pub const ALL: [Self; 7] = [
        Self::Scheduled,
        Self::Rolling,
        Self::Paused,
        Self::Halted,
        Self::Completed,
        Self::Skipped,
        Self::Superseded,
    ];

    #[must_use]
    pub const fn is_terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Skipped | Self::Superseded)
    }

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Scheduled => "scheduled",
            Self::Rolling => "rolling",
            Self::Paused => "paused",
            Self::Halted => "halted",
            Self::Completed => "completed",
            Self::Skipped => "skipped",
            Self::Superseded => "superseded",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RollTargetStatus {
    Pending,
    #[schemars(description = "The update was sent; its health gate has not answered yet.")]
    Applying,
    #[schemars(description = "Updated and confirmed running the release.")]
    Healthy,
    #[schemars(
        description = "Not applied after all: the current policy no longer rolls it automatically, or it already runs this release or newer."
    )]
    Withdrawn,
    #[schemars(description = "The update or its health gate failed; no rollback was possible.")]
    Failed,
    #[schemars(description = "Failed, then restored to the version it ran before.")]
    RolledBack,
    #[schemars(description = "Failed, and restoring the previous version failed too.")]
    RollbackFailed,
}

impl RollTargetStatus {
    #[must_use]
    pub const fn is_failure(self) -> bool {
        matches!(self, Self::Failed | Self::RolledBack | Self::RollbackFailed)
    }

    #[must_use]
    pub const fn is_done(self) -> bool {
        matches!(self, Self::Healthy | Self::Withdrawn)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PlanTarget {
    pub system_id: SystemId,
    pub host: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "The version it ran when planned, and the rollback target. Absent for a plugin the system does not have yet."
    )]
    pub from: Option<String>,
    #[schemars(description = "The UTC window that gates this system.")]
    pub window: MaintenanceWindow,
    pub status: RollTargetStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PlanRing {
    pub name: String,
    #[schemars(description = "Minutes this ring must stay healthy before the next ring starts.")]
    pub soak_minutes: u32,
    pub targets: Vec<PlanTarget>,
}

impl PlanRing {
    #[must_use]
    pub fn is_done(&self) -> bool {
        self.targets.iter().all(|t| t.status.is_done())
    }

    #[must_use]
    pub fn finished_at(&self) -> Option<i64> {
        self.targets
            .iter()
            .filter_map(|t| t.updated_at.as_deref())
            .filter_map(|at| utils::time::Timestamp::parse_rfc3339(at).ok())
            .map(|t| t.unix_seconds())
            .max()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(description = "Why a system in scope is not rolled automatically by this plan.")]
pub enum PlanHold {
    #[schemars(
        description = "The policy sets it to `manual` or does not name it: orca asks, an operator applies."
    )]
    Manual,
    #[schemars(description = "The policy marks it `protected`: orca never applies anything to it.")]
    Protected,
    #[schemars(description = "It already runs this release or a newer one.")]
    AlreadyCurrent,
    #[schemars(description = "The policy names it but the fleet roster does not know it.")]
    NotInFleet,
    #[schemars(description = "It did not answer when the plan was made; the watcher retries it.")]
    Unreachable,
    #[schemars(description = "The plugin was built for a toolkit its orca version cannot load.")]
    Incompatible,
    #[schemars(description = "The release is not fully signed, so nothing rolls automatically.")]
    Unsigned,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HeldSystem {
    pub system_id: SystemId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    pub reason: PlanHold,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(
    description = "A recorded roll of one verified release to the systems that follow its channel, ring by ring."
)]
pub struct RolloutPlan {
    pub id: Id,
    pub artifact: Artifact,
    pub channel: Channel,
    pub version: String,
    pub verification: Verification,
    #[schemars(description = "Revision of the policy the plan was computed from.")]
    pub policy_revision: String,
    pub state: PlanState,
    #[serde(default)]
    #[schemars(
        description = "Set by a confirmed `force`: the current ring ignores maintenance windows and soak time."
    )]
    pub forced: bool,
    pub created_at: String,
    pub updated_at: String,
    #[schemars(
        description = "Rings in roll order: the canary first, then named rings, `fleet`, and `controller` last."
    )]
    pub rings: Vec<PlanRing>,
    pub held: Vec<HeldSystem>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub halt_reason: Option<String>,
}

impl RolloutPlan {
    #[must_use]
    pub fn current_ring(&self) -> Option<usize> {
        self.rings.iter().position(|r| !r.is_done())
    }

    #[must_use]
    pub fn target_count(&self) -> usize {
        self.rings.iter().map(|r| r.targets.len()).sum()
    }

    pub fn targets(&self) -> impl Iterator<Item = &PlanTarget> {
        self.rings.iter().flat_map(|r| r.targets.iter())
    }

    #[must_use]
    pub fn count(&self, status: RollTargetStatus) -> usize {
        self.targets().filter(|t| t.status == status).count()
    }

    #[must_use]
    pub fn has_started(&self) -> bool {
        self.targets()
            .any(|t| t.status != RollTargetStatus::Pending)
    }

    #[must_use]
    pub fn soaked(&self, ring: usize, now: i64) -> bool {
        if self.forced || ring == 0 {
            return true;
        }
        let Some(previous) = ring.checked_sub(1).and_then(|i| self.rings.get(i)) else {
            return true;
        };
        let soak = i64::from(previous.soak_minutes) * 60;
        previous.finished_at().is_none_or(|done| now >= done + soak)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Observed {
    Version(String),
    NotInstalled,
    Unreachable(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObservedSystem {
    pub id: SystemId,
    pub host: String,
    pub artifact: Observed,
    pub orca_version: Option<String>,
}

#[derive(Debug, Clone)]
pub struct PlannedRelease<'a> {
    pub artifact: &'a Artifact,
    pub channel: Channel,
    pub version: &'a str,
    pub verification: &'a Verification,
}

enum PlanPlacement<'a> {
    Target { ring: &'a str, target: PlanTarget },
    Held(HeldSystem),
}

#[must_use]
pub fn build_plan(
    policy: &RolloutPolicy,
    release: &PlannedRelease<'_>,
    fleet: &[ObservedSystem],
) -> Option<RolloutPlan> {
    let placements = placements(policy, release, fleet, |_| true);
    if placements.is_empty() {
        return None;
    }
    let mut rings: Vec<PlanRing> = policy
        .rings()
        .iter()
        .map(|r| (r.name, r.soak_minutes))
        .chain([
            (FLEET_RING, policy.document().defaults.soak_minutes),
            (CONTROLLER_RING, 0),
        ])
        .map(|(name, soak_minutes)| PlanRing {
            name: name.to_owned(),
            soak_minutes,
            targets: Vec::new(),
        })
        .collect();
    let mut held = Vec::new();
    for placement in placements {
        match placement {
            PlanPlacement::Held(h) => held.push(h),
            PlanPlacement::Target { ring, target } => {
                if let Some(r) = rings.iter_mut().find(|r| r.name == ring) {
                    r.targets.push(target);
                }
            }
        }
    }
    rings.retain(|r| !r.targets.is_empty());
    for ring in &mut rings {
        ring.targets.sort_by(|a, b| a.host.cmp(&b.host));
    }
    let now = utils::time::now_rfc3339();
    Some(RolloutPlan {
        id: utils::id::new().parse().ok()?,
        artifact: release.artifact.clone(),
        channel: release.channel,
        version: release.version.to_owned(),
        verification: release.verification.clone(),
        policy_revision: policy.revision().to_owned(),
        state: if rings.is_empty() {
            PlanState::Completed
        } else {
            PlanState::Scheduled
        },
        forced: false,
        created_at: now.clone(),
        updated_at: now,
        rings,
        held,
        halt_reason: None,
    })
}

pub fn retry_unreachable(
    plan: &mut RolloutPlan,
    policy: &RolloutPolicy,
    fleet: &[ObservedSystem],
) -> usize {
    let retry: Vec<SystemId> = plan
        .held
        .iter()
        .filter(|h| h.reason == PlanHold::Unreachable)
        .map(|h| h.system_id.clone())
        .collect();
    if retry.is_empty() || plan.policy_revision != policy.revision() {
        return 0;
    }
    let verification = plan.verification.clone();
    let release = PlannedRelease {
        artifact: &plan.artifact,
        channel: plan.channel,
        version: &plan.version,
        verification: &verification,
    };
    let mut moved = 0;
    for placement in placements(policy, &release, fleet, |id| retry.contains(id)) {
        let (id, placed) = match placement {
            PlanPlacement::Held(h) if h.reason == PlanHold::Unreachable => continue,
            PlanPlacement::Held(h) => (h.system_id.clone(), Err(h)),
            PlanPlacement::Target { ring, target } => {
                (target.system_id.clone(), Ok((ring, target)))
            }
        };
        plan.held.retain(|h| h.system_id != id);
        match placed {
            Err(h) => plan.held.push(h),
            Ok((ring, target)) => {
                let open = plan.current_ring().unwrap_or(plan.rings.len());
                match plan.rings.iter().position(|r| r.name == ring) {
                    Some(i) if i >= open => {
                        if let Some(r) = plan.rings.get_mut(i) {
                            r.targets.push(target);
                        }
                    }
                    _ => plan.rings.push(PlanRing {
                        name: ring.to_owned(),
                        soak_minutes: 0,
                        targets: vec![target],
                    }),
                }
                moved += 1;
            }
        }
    }
    if moved > 0 && plan.state == PlanState::Completed {
        plan.state = PlanState::Scheduled;
    }
    moved
}

fn placements<'a>(
    policy: &'a RolloutPolicy,
    release: &PlannedRelease<'_>,
    fleet: &'a [ObservedSystem],
    only: impl Fn(&SystemId) -> bool,
) -> Vec<PlanPlacement<'a>> {
    scope(policy, release.artifact, fleet)
        .into_iter()
        .filter(|(id, effective)| effective.channel == release.channel && only(id))
        .map(|(id, effective)| {
            let observed = fleet.iter().find(|o| &o.id == id);
            let ring = if id == &policy.document().controller {
                CONTROLLER_RING
            } else {
                effective.ring
            };
            place(release, id, observed, Effective { ring, ..effective })
        })
        .collect()
}

fn scope<'a>(
    policy: &'a RolloutPolicy,
    artifact: &Artifact,
    fleet: &'a [ObservedSystem],
) -> Vec<(&'a SystemId, Effective<'a>)> {
    match artifact {
        Artifact::Orca => {
            let mut ids: Vec<&SystemId> = fleet.iter().map(|o| &o.id).collect();
            for id in policy.named_systems() {
                if !ids.contains(&id) {
                    ids.push(id);
                }
            }
            ids.into_iter()
                .map(|id| (id, policy.effective(id)))
                .collect()
        }
        Artifact::Plugin { name } => policy
            .document()
            .plugins
            .iter()
            .filter(|p| &p.name == name)
            .flat_map(|p| {
                p.systems
                    .iter()
                    .map(move |id| (id, policy.plugin_effective(p, id)))
            })
            .collect(),
    }
}

fn place<'a>(
    release: &PlannedRelease<'_>,
    id: &SystemId,
    observed: Option<&ObservedSystem>,
    effective: Effective<'a>,
) -> PlanPlacement<'a> {
    let hold = |reason, host: Option<String>, detail: Option<String>| {
        PlanPlacement::Held(HeldSystem {
            system_id: id.clone(),
            host,
            reason,
            detail,
        })
    };
    let Some(observed) = observed else {
        return hold(PlanHold::NotInFleet, None, None);
    };
    let host = Some(observed.host.clone());
    match effective.update {
        UpdateMode::Protected => return hold(PlanHold::Protected, host, None),
        UpdateMode::Manual => return hold(PlanHold::Manual, host, None),
        UpdateMode::Auto => {}
    }
    let from = match &observed.artifact {
        Observed::Unreachable(why) => return hold(PlanHold::Unreachable, host, Some(why.clone())),
        Observed::Version(current) if at_or_past(current, release.version) => {
            return hold(PlanHold::AlreadyCurrent, host, Some(current.clone()));
        }
        Observed::Version(current) => Some(current.clone()),
        Observed::NotInstalled => None,
    };
    if release.verification.signature != SignatureCheck::Verified {
        return hold(
            PlanHold::Unsigned,
            host,
            Some(
                "every binary must carry a verified minisign signature for an automatic roll"
                    .to_owned(),
            ),
        );
    }
    if let (Some(toolkit), Artifact::Plugin { .. }) =
        (release.verification.toolkit.as_deref(), release.artifact)
    {
        match observed.orca_version.as_deref() {
            Some(orca) if toolkit_compatible(toolkit, orca) => {}
            orca => {
                return hold(
                    PlanHold::Incompatible,
                    host,
                    Some(format!(
                        "built on toolkit {toolkit}; the system runs orca {}",
                        orca.unwrap_or("of unknown version")
                    )),
                );
            }
        }
    }
    let Some(window) = effective.window.cloned() else {
        return hold(
            PlanHold::Manual,
            host,
            Some("no maintenance window applies".to_owned()),
        );
    };
    PlanPlacement::Target {
        ring: effective.ring,
        target: PlanTarget {
            system_id: id.clone(),
            host: observed.host.clone(),
            from,
            window,
            status: RollTargetStatus::Pending,
            reason: None,
            updated_at: None,
        },
    }
}
#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use system::update::AssetDigest;

    pub(crate) const CONTROLLER: &str = "01a2a399-c9fa-7eb9-9860-a3fbd13b3c9a";
    pub(crate) const GATEWAY: &str = "01a2a399-c9fc-7657-ae21-c232e0ff7bae";
    pub(crate) const NAS: &str = "01a2a399-c9ff-7c4f-acc3-6f0aba71b0b7";
    pub(crate) const DESK: &str = "01a2a399-ca01-7ff5-bcdb-c2baf59568cd";
    pub(crate) const GHOST: &str = "01a2a399-ca04-7ed8-a669-1dc9a491f7cd";
    pub(crate) const MEDIA: &str = "01a2a399-ca06-7ad6-a284-a23c318451a6";

    pub(crate) fn id(raw: &str) -> SystemId {
        raw.parse().unwrap()
    }

    pub(crate) fn policy_source() -> String {
        format!(
            r#"
controller = "{CONTROLLER}"

[defaults]
update = "auto"
channel = "beta"
window = "always"
soakMinutes = 0

[[window]]
name = "always"
days = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"]
start = "00:00"
end = "23:59"

[[window]]
name = "nightly"
days = ["mon"]
start = "02:00"
end = "05:00"

[canary]
systems = ["{DESK}"]

[[ring]]
name = "servers"
systems = ["{CONTROLLER}", "{NAS}", "{MEDIA}", "{GHOST}"]
window = "nightly"
soakMinutes = 30

[[system]]
id = "{GATEWAY}"
update = "protected"

[[plugin]]
name = "caddy"
systems = ["{GATEWAY}", "{NAS}", "{DESK}"]
"#
        )
    }

    pub(crate) fn policy() -> RolloutPolicy {
        RolloutPolicy::parse(&policy_source()).unwrap()
    }

    pub(crate) fn verification(toolkit: Option<&str>) -> Verification {
        Verification {
            digests: vec![AssetDigest {
                asset: "orca-0.2.9-rc.2-x86_64-unknown-linux-gnu".to_owned(),
                sha256: "ab".to_owned(),
            }],
            signature: SignatureCheck::Verified,
            toolkit: toolkit.map(str::to_owned),
            verified_at: "t".to_owned(),
        }
    }

    pub(crate) fn seen(raw: &str, host: &str, artifact: Observed) -> ObservedSystem {
        ObservedSystem {
            id: id(raw),
            host: host.to_owned(),
            artifact,
            orca_version: Some("0.2.9".to_owned()),
        }
    }

    fn on(v: &str) -> Observed {
        Observed::Version(v.to_owned())
    }

    pub(crate) fn fleet() -> Vec<ObservedSystem> {
        vec![
            seen(CONTROLLER, "controller", on("0.2.9-rc.1")),
            seen(GATEWAY, "gateway", on("0.2.9-rc.1")),
            seen(NAS, "nas", on("0.2.9-rc.1")),
            seen(MEDIA, "media", on("0.2.9-rc.1")),
            seen(DESK, "desk", on("0.2.9-rc.2")),
        ]
    }

    pub(crate) fn release<'a>(version: &'a str, v: &'a Verification) -> PlannedRelease<'a> {
        PlannedRelease {
            artifact: &Artifact::Orca,
            channel: Channel::Beta,
            version,
            verification: v,
        }
    }

    pub(crate) fn orca_plan() -> RolloutPlan {
        let v = verification(None);
        build_plan(&policy(), &release("0.2.9-rc.2", &v), &fleet()).unwrap()
    }

    #[test]
    fn the_controller_rolls_last_on_its_own() {
        let plan = orca_plan();
        assert_eq!(plan.state, PlanState::Scheduled);
        let rings: Vec<(&str, Vec<&str>)> = plan
            .rings
            .iter()
            .map(|r| {
                (
                    r.name.as_str(),
                    r.targets.iter().map(|t| t.host.as_str()).collect(),
                )
            })
            .collect();
        assert_eq!(
            rings,
            [
                ("servers", vec!["media", "nas"]),
                ("controller", vec!["controller"])
            ]
        );
        let nas = &plan.rings[0].targets[1];
        assert_eq!(nas.from.as_deref(), Some("0.2.9-rc.1"));
        assert_eq!(nas.window.name, "nightly");
        assert_eq!(plan.rings[0].soak_minutes, 30);
        let reasons: Vec<(Option<&str>, PlanHold)> = plan
            .held
            .iter()
            .map(|h| (h.host.as_deref(), h.reason))
            .collect();
        assert!(
            reasons.contains(&(Some("gateway"), PlanHold::Protected)),
            "{reasons:?}"
        );
        assert!(
            reasons.contains(&(Some("desk"), PlanHold::AlreadyCurrent)),
            "{reasons:?}"
        );
        assert!(
            reasons.contains(&(None, PlanHold::NotInFleet)),
            "{reasons:?}"
        );
        assert_eq!(plan.policy_revision, policy().revision());
    }

    #[test]
    fn a_system_the_policy_does_not_name_stays_manual() {
        let v = verification(None);
        let mut fleet = fleet();
        fleet.push(seen(
            "01a2a399-ca0b-79b0-9df3-23ed8a094f96",
            "stranger",
            on("0.2.9-rc.1"),
        ));
        let plan = build_plan(&policy(), &release("0.2.9-rc.2", &v), &fleet).unwrap();
        let stranger = plan
            .held
            .iter()
            .find(|h| h.host.as_deref() == Some("stranger"))
            .unwrap();
        assert_eq!(stranger.reason, PlanHold::Manual);
        assert!(!plan.targets().any(|t| t.host == "stranger"));
    }

    #[test]
    fn systems_on_another_channel_are_out_of_scope() {
        let v = verification(None);
        let release = PlannedRelease {
            channel: Channel::Stable,
            ..release("0.3.0", &v)
        };
        assert!(
            build_plan(&policy(), &release, &fleet()).is_none(),
            "every system follows beta"
        );
    }

    #[test]
    fn an_unsigned_release_rolls_nothing_automatically() {
        let mut v = verification(Some("0.2.9"));
        v.signature = SignatureCheck::NotPublished;
        let caddy = Artifact::Plugin {
            name: "caddy".to_owned(),
        };
        let release = PlannedRelease {
            artifact: &caddy,
            channel: Channel::Beta,
            version: "0.0.7",
            verification: &v,
        };
        let fleet = vec![
            seen(NAS, "nas", on("0.0.6")),
            seen(DESK, "desk", on("0.0.6")),
        ];
        let plan = build_plan(&policy(), &release, &fleet).unwrap();
        assert_eq!(plan.target_count(), 0);
        assert_eq!(plan.state, PlanState::Completed);
        assert!(
            plan.held
                .iter()
                .filter(|h| h.host.is_some())
                .all(|h| h.reason == PlanHold::Unsigned)
        );
    }

    #[test]
    fn a_plugin_plan_holds_incompatible_and_installs_missing() {
        let v = verification(Some("0.2.9"));
        let caddy = Artifact::Plugin {
            name: "caddy".to_owned(),
        };
        let release = PlannedRelease {
            artifact: &caddy,
            channel: Channel::Beta,
            version: "0.0.7",
            verification: &v,
        };
        let mut fleet = vec![
            seen(GATEWAY, "gateway", on("0.0.6")),
            seen(NAS, "nas", Observed::NotInstalled),
            seen(DESK, "desk", on("0.0.6")),
        ];
        fleet[2].orca_version = Some("0.2.8".to_owned());
        let plan = build_plan(&policy(), &release, &fleet).unwrap();
        let targets: Vec<(&str, Option<&str>)> = plan
            .targets()
            .map(|t| (t.host.as_str(), t.from.as_deref()))
            .collect();
        assert_eq!(targets, [("nas", None)]);
        let held: Vec<(Option<&str>, PlanHold)> = plan
            .held
            .iter()
            .map(|h| (h.host.as_deref(), h.reason))
            .collect();
        assert!(
            held.contains(&(Some("gateway"), PlanHold::Protected)),
            "{held:?}"
        );
        assert!(
            held.contains(&(Some("desk"), PlanHold::Incompatible)),
            "{held:?}"
        );
    }

    #[test]
    fn an_unreachable_system_is_retried_into_its_ring() {
        let v = verification(None);
        let mut fleet = fleet();
        fleet[3].artifact = Observed::Unreachable("no route".to_owned());
        let mut plan = build_plan(&policy(), &release("0.2.9-rc.2", &v), &fleet).unwrap();
        let media = plan.held.iter().find(|h| h.system_id == id(MEDIA)).unwrap();
        assert_eq!(media.reason, PlanHold::Unreachable);
        assert_eq!(media.detail.as_deref(), Some("no route"));
        assert_eq!(
            retry_unreachable(&mut plan, &policy(), &fleet),
            0,
            "still unreachable"
        );
        fleet[3].artifact = on("0.2.9-rc.1");
        assert_eq!(retry_unreachable(&mut plan, &policy(), &fleet), 1);
        assert!(plan.rings[0].targets.iter().any(|t| t.host == "media"));
        assert!(!plan.held.iter().any(|h| h.system_id == id(MEDIA)));
    }

    #[test]
    fn the_next_ring_waits_for_the_previous_one_to_soak() {
        let mut plan = orca_plan();
        let done = 1_000_000;
        for t in &mut plan.rings[0].targets {
            t.status = RollTargetStatus::Healthy;
            t.updated_at = utils::time::Timestamp::from_unix_seconds(done).map(|t| t.to_rfc3339());
        }
        assert!(!plan.soaked(1, done + 29 * 60));
        assert!(plan.soaked(1, done + 30 * 60));
        plan.forced = true;
        assert!(plan.soaked(1, done), "a forced ring ignores soak");
    }
}
