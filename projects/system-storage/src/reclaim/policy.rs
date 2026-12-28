use std::collections::HashMap;

use contract::host_reclaim::{
    OwnerKind, ReclaimResource, ResourceKind, ResourceRef, ResourceState,
};

pub const CONFIG_NOUN: &str = "host.reclaim";

const HOUR_SECS: i64 = 3_600;
const DAY_SECS: i64 = 86_400;
const GIB: u64 = 1024 * 1024 * 1024;
const DEFAULT_NEVER_STARTED_HOURS: u64 = 24;
const DEFAULT_UNUSED_CONTAINER_DAYS: u64 = 14;
const DEFAULT_UNUSED_IMAGE_DAYS: u64 = 30;
const DEFAULT_KEEP_TAGS_PER_REPO: u64 = 2;
const DEFAULT_ORPHAN_VOLUME_DAYS: u64 = 7;
const DEFAULT_BUILD_CACHE_KEEP_GIB: u64 = 10;
const DEFAULT_WARN_FREE_PCT: u8 = 15;
const DEFAULT_CRIT_FREE_PCT: u8 = 5;
const DEFAULT_WARN_RECLAIMABLE_GIB: u64 = 20;
const MAX_FREE_PCT: u8 = 90;
const RESERVED_LABEL_PREFIX: &str = "orca.";

#[derive::orca_struct(
    args,
    eq,
    default,
    description = "What a host reclaim may remove and when the monitor speaks up. Every absent field takes its default."
)]
pub struct ReclaimPolicy {
    #[arg(long)]
    #[orca(skip_if_none, description = "Remove untagged images. Default true.")]
    pub dangling_images: Option<bool>,
    #[arg(long)]
    #[orca(
        skip_if_none,
        description = "Remove anonymous volumes nothing mounts. Default true."
    )]
    pub dangling_volumes: Option<bool>,
    #[arg(long)]
    #[orca(
        skip_if_none,
        description = "Remove containers created but never started once this many hours old. 0 turns the rule off. Default 24."
    )]
    pub never_started_hours: Option<u64>,
    #[arg(long)]
    #[orca(
        skip_if_none,
        description = "Remove stopped containers nothing owns once unused this many days. 0 turns the rule off. Default 14."
    )]
    pub unused_container_days: Option<u64>,
    #[arg(long)]
    #[orca(
        skip_if_none,
        description = "Remove tagged images no container uses once unused this many days, beyond the newest kept per repository. 0 turns the rule off. Default 30."
    )]
    pub unused_image_days: Option<u64>,
    #[arg(long)]
    #[orca(
        skip_if_none,
        description = "Newest tagged images kept per repository regardless of age. Default 2."
    )]
    pub keep_tags_per_repo: Option<u64>,
    #[arg(long)]
    #[orca(
        skip_if_none,
        description = "Remove named volumes nothing owns or mounts once this many days old. 0 turns the rule off. Default 7."
    )]
    pub orphan_volume_days: Option<u64>,
    #[arg(long)]
    #[orca(
        skip_if_none,
        description = "Remove networks nothing owns or uses. Default true."
    )]
    pub unused_networks: Option<bool>,
    #[arg(long)]
    #[orca(
        skip_if_none,
        description = "Shrink the build cache to this many bytes. Default 10 GiB."
    )]
    pub build_cache_keep_bytes: Option<u64>,
    #[arg(long = "protect", value_delimiter = ',')]
    #[orca(
        default,
        skip_if = "Vec::is_empty",
        description = "Ids, names, image references or owner names never removed."
    )]
    pub protect: Vec<String>,
    #[arg(long)]
    #[orca(
        skip_if_none,
        description = "Run this policy on its own every this many hours. Absent or 0: never runs unattended."
    )]
    pub schedule_hours: Option<u64>,
    #[arg(long)]
    #[orca(
        skip_if_none,
        description = "Warn when a filesystem has less than this percent free. Default 15."
    )]
    pub warn_free_pct: Option<u8>,
    #[arg(long)]
    #[orca(
        skip_if_none,
        description = "Critical when a filesystem has less than this percent free. Default 5."
    )]
    pub crit_free_pct: Option<u8>,
    #[arg(long)]
    #[orca(
        skip_if_none,
        description = "Warn when the policy could reclaim at least this many bytes. Default 20 GiB."
    )]
    pub warn_reclaimable_bytes: Option<u64>,
}

#[derive::orca_struct(
    copy,
    eq,
    hash,
    rename_all = "snake_case",
    description = "The policy rule that makes a resource reclaimable."
)]
pub enum ReclaimRule {
    DanglingImage,
    DanglingVolume,
    NeverStarted,
    UnusedContainer,
    UnusedImage,
    OrphanVolume,
    UnusedNetwork,
}

#[derive::orca_struct(eq, description = "One resource and what the policy decided for it.")]
pub struct Classified {
    pub kind: ResourceKind,
    pub id: String,
    #[orca(optional)]
    pub name: Option<String>,
    #[orca(
        optional,
        description = "The rule that reclaims it; absent when it is kept."
    )]
    pub rule: Option<ReclaimRule>,
    #[orca(optional, description = "Why it is kept; absent when it is reclaimed.")]
    pub kept_because: Option<String>,
    #[orca(
        optional,
        description = "Bytes removing it frees; absent when the provider could not measure."
    )]
    pub bytes: Option<u64>,
}

impl Classified {
    #[must_use]
    pub fn target(&self) -> ResourceRef {
        ResourceRef {
            kind: self.kind,
            id: self.id.clone(),
        }
    }
}

impl ReclaimPolicy {
    #[must_use]
    pub fn only_dangling_images() -> Self {
        Self {
            dangling_images: Some(true),
            dangling_volumes: Some(false),
            never_started_hours: Some(0),
            unused_container_days: Some(0),
            unused_image_days: Some(0),
            orphan_volume_days: Some(0),
            unused_networks: Some(false),
            ..Self::default()
        }
    }

    #[must_use]
    pub fn build_cache_keep(&self) -> u64 {
        self.build_cache_keep_bytes
            .unwrap_or(DEFAULT_BUILD_CACHE_KEEP_GIB * GIB)
    }

    #[must_use]
    pub fn schedule_secs(&self) -> Option<u64> {
        self.schedule_hours
            .filter(|h| *h > 0)
            .map(|h| h.saturating_mul(3_600))
    }

    #[must_use]
    pub fn warn_free_pct(&self) -> u8 {
        self.warn_free_pct.unwrap_or(DEFAULT_WARN_FREE_PCT)
    }

    #[must_use]
    pub fn crit_free_pct(&self) -> u8 {
        self.crit_free_pct.unwrap_or(DEFAULT_CRIT_FREE_PCT)
    }

    #[must_use]
    pub fn warn_reclaimable(&self) -> u64 {
        self.warn_reclaimable_bytes
            .unwrap_or(DEFAULT_WARN_RECLAIMABLE_GIB * GIB)
    }

    pub fn validate(&self) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.warn_free_pct() <= MAX_FREE_PCT,
            "warnFreePct exceeds the maximum of {MAX_FREE_PCT}"
        );
        anyhow::ensure!(
            self.crit_free_pct() <= self.warn_free_pct(),
            "critFreePct must not exceed warnFreePct"
        );
        Ok(())
    }

    fn protected_by_list(&self, r: &ReclaimResource) -> bool {
        self.protect.iter().any(|p| {
            *p == r.id
                || r.name.as_ref() == Some(p)
                || r.owner_name.as_ref() == Some(p)
                || r.tags.contains(p)
        })
    }
}

#[must_use]
pub fn load() -> ReclaimPolicy {
    system::policy_scope::load_most_specific(CONFIG_NOUN)
}

fn older_than(at: Option<i64>, now: i64, secs: i64) -> bool {
    at.is_some_and(|t| now - t >= secs)
}

fn age_secs(n: u64, unit: i64) -> Option<i64> {
    (n > 0).then(|| i64::try_from(n).unwrap_or(i64::MAX).saturating_mul(unit))
}

fn protection(policy: &ReclaimPolicy, r: &ReclaimResource) -> Option<String> {
    if policy.protected_by_list(r) {
        return Some("on the protect list".to_owned());
    }
    if let Some(reason) = &r.protected_reason {
        return Some(reason.clone());
    }
    match r.owner {
        OwnerKind::Unknown => return Some("its owner could not be resolved".to_owned()),
        OwnerKind::Stack => {
            return Some(format!(
                "belongs to managed stack {}",
                r.owner_name.as_deref().unwrap_or("?")
            ));
        }
        OwnerKind::Unowned | OwnerKind::Project => {}
    }
    if r.labels
        .keys()
        .any(|k| k.starts_with(RESERVED_LABEL_PREFIX))
    {
        return Some("carries an orca label".to_owned());
    }
    if r.state == ResourceState::Running {
        return Some("running".to_owned());
    }
    (!r.in_use_by.is_empty()).then(|| format!("in use by {}", r.in_use_by.join(", ")))
}

fn repository(tag: &str) -> &str {
    let name_start = tag.rfind('/').map_or(0, |i| i + 1);
    tag.get(name_start..)
        .and_then(|name| name.rfind(':'))
        .and_then(|i| tag.get(..name_start + i))
        .unwrap_or(tag)
}

fn retained_images(policy: &ReclaimPolicy, resources: &[ReclaimResource]) -> Vec<String> {
    let keep = usize::try_from(
        policy
            .keep_tags_per_repo
            .unwrap_or(DEFAULT_KEEP_TAGS_PER_REPO),
    )
    .unwrap_or(usize::MAX);
    let mut by_repo: HashMap<&str, Vec<&ReclaimResource>> = HashMap::new();
    for r in resources.iter().filter(|r| r.kind == ResourceKind::Image) {
        for tag in &r.tags {
            by_repo.entry(repository(tag)).or_default().push(r);
        }
    }
    let mut kept = Vec::new();
    for images in by_repo.values_mut() {
        images.sort_by_key(|r| std::cmp::Reverse(r.created_at.unwrap_or(i64::MAX)));
        kept.extend(images.iter().take(keep).map(|r| r.id.clone()));
    }
    kept
}

fn container_rule(
    policy: &ReclaimPolicy,
    r: &ReclaimResource,
    now: i64,
) -> Result<ReclaimRule, String> {
    let never = age_secs(
        policy
            .never_started_hours
            .unwrap_or(DEFAULT_NEVER_STARTED_HOURS),
        HOUR_SECS,
    );
    let unused = age_secs(
        policy
            .unused_container_days
            .unwrap_or(DEFAULT_UNUSED_CONTAINER_DAYS),
        DAY_SECS,
    );
    if r.owner == OwnerKind::Project {
        return Err(format!(
            "container of project {}",
            r.owner_name.as_deref().unwrap_or("?")
        ));
    }
    match r.state {
        ResourceState::NeverStarted => match never {
            Some(s) if older_than(r.created_at, now, s) => Ok(ReclaimRule::NeverStarted),
            Some(_) => Err("never started, but younger than the cut-off".to_owned()),
            None => Err("the never-started rule is off".to_owned()),
        },
        ResourceState::Stopped => match unused {
            Some(s) if older_than(r.last_used_at.or(r.created_at), now, s) => {
                Ok(ReclaimRule::UnusedContainer)
            }
            Some(_) => Err("used recently".to_owned()),
            None => Err("the unused-container rule is off".to_owned()),
        },
        ResourceState::Running
        | ResourceState::Dangling
        | ResourceState::Tagged
        | ResourceState::Present => Err("not a stopped container".to_owned()),
    }
}

fn image_rule(
    policy: &ReclaimPolicy,
    r: &ReclaimResource,
    now: i64,
    retained: &[String],
) -> Result<ReclaimRule, String> {
    if r.state == ResourceState::Dangling {
        return if policy.dangling_images.unwrap_or(true) {
            Ok(ReclaimRule::DanglingImage)
        } else {
            Err("the dangling-image rule is off".to_owned())
        };
    }
    if retained.contains(&r.id) {
        return Err("among the newest kept for its repository".to_owned());
    }
    match age_secs(
        policy
            .unused_image_days
            .unwrap_or(DEFAULT_UNUSED_IMAGE_DAYS),
        DAY_SECS,
    ) {
        Some(s) if older_than(r.last_used_at.or(r.created_at), now, s) => {
            Ok(ReclaimRule::UnusedImage)
        }
        Some(_) => Err("used recently".to_owned()),
        None => Err("the unused-image rule is off".to_owned()),
    }
}

fn volume_rule(
    policy: &ReclaimPolicy,
    r: &ReclaimResource,
    now: i64,
) -> Result<ReclaimRule, String> {
    if r.state == ResourceState::Dangling {
        return if policy.dangling_volumes.unwrap_or(true) {
            Ok(ReclaimRule::DanglingVolume)
        } else {
            Err("the dangling-volume rule is off".to_owned())
        };
    }
    if r.owner != OwnerKind::Unowned {
        return Err(format!(
            "named volume of project {}",
            r.owner_name.as_deref().unwrap_or("?")
        ));
    }
    match age_secs(
        policy
            .orphan_volume_days
            .unwrap_or(DEFAULT_ORPHAN_VOLUME_DAYS),
        DAY_SECS,
    ) {
        Some(s) if older_than(r.created_at, now, s) => Ok(ReclaimRule::OrphanVolume),
        Some(_) if r.created_at.is_none() => Err("no creation time to age it by".to_owned()),
        Some(_) => Err("younger than the orphan cut-off".to_owned()),
        None => Err("the orphan-volume rule is off".to_owned()),
    }
}

fn network_rule(policy: &ReclaimPolicy, r: &ReclaimResource) -> Result<ReclaimRule, String> {
    if r.owner != OwnerKind::Unowned {
        return Err(format!(
            "network of project {}",
            r.owner_name.as_deref().unwrap_or("?")
        ));
    }
    if policy.unused_networks.unwrap_or(true) {
        Ok(ReclaimRule::UnusedNetwork)
    } else {
        Err("the unused-network rule is off".to_owned())
    }
}

fn rule_for(
    policy: &ReclaimPolicy,
    r: &ReclaimResource,
    now: i64,
    retained: &[String],
) -> Result<ReclaimRule, String> {
    match r.kind {
        ResourceKind::Container => container_rule(policy, r, now),
        ResourceKind::Image => image_rule(policy, r, now, retained),
        ResourceKind::Volume => volume_rule(policy, r, now),
        ResourceKind::Network => network_rule(policy, r),
        ResourceKind::BuildCache => Err("governed by the build cache cap".to_owned()),
    }
}

#[must_use]
pub fn classify(
    policy: &ReclaimPolicy,
    resources: &[ReclaimResource],
    now: i64,
) -> Vec<Classified> {
    let retained = retained_images(policy, resources);
    resources
        .iter()
        .map(|r| {
            let decision =
                protection(policy, r).map_or_else(|| rule_for(policy, r, now, &retained), Err);
            let (rule, kept_because) = match decision {
                Ok(rule) => (Some(rule), None),
                Err(why) => (None, Some(why)),
            };
            Classified {
                kind: r.kind,
                id: r.id.clone(),
                name: r.name.clone(),
                rule,
                kept_because,
                bytes: r.unique_bytes,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    const NOW: i64 = 100 * DAY_SECS;

    fn res(kind: ResourceKind, id: &str, state: ResourceState) -> ReclaimResource {
        ReclaimResource {
            kind,
            id: id.to_owned(),
            name: None,
            tags: Vec::new(),
            state,
            created_at: Some(0),
            last_used_at: None,
            unique_bytes: Some(10),
            shared_bytes: None,
            owner: OwnerKind::Unowned,
            owner_name: None,
            in_use_by: Vec::new(),
            labels: BTreeMap::new(),
            protected_reason: None,
        }
    }

    fn rule(c: &[Classified], id: &str) -> Option<ReclaimRule> {
        c.iter().find(|x| x.id == id).and_then(|x| x.rule)
    }

    #[test]
    fn an_unknown_owner_protects_only_that_resource() {
        let mut unknown = res(ResourceKind::Image, "a", ResourceState::Dangling);
        unknown.owner = OwnerKind::Unknown;
        let c = classify(
            &ReclaimPolicy::default(),
            &[
                unknown,
                res(ResourceKind::Image, "b", ResourceState::Dangling),
            ],
            NOW,
        );
        assert_eq!(rule(&c, "a"), None);
        assert_eq!(rule(&c, "b"), Some(ReclaimRule::DanglingImage));
    }

    #[test]
    fn never_started_containers_age_out_by_hours() {
        let mut young = res(
            ResourceKind::Container,
            "young",
            ResourceState::NeverStarted,
        );
        young.created_at = Some(NOW - HOUR_SECS);
        let c = classify(
            &ReclaimPolicy::default(),
            &[
                res(ResourceKind::Container, "old", ResourceState::NeverStarted),
                young,
            ],
            NOW,
        );
        assert_eq!(rule(&c, "old"), Some(ReclaimRule::NeverStarted));
        assert_eq!(rule(&c, "young"), None);
    }

    #[test]
    fn tag_retention_keeps_the_newest_per_repository() {
        let mut images: Vec<ReclaimResource> = (0..4)
            .map(|i| {
                let mut r = res(ResourceKind::Image, &format!("i{i}"), ResourceState::Tagged);
                r.tags = vec![format!("registry:5000/app:v{i}")];
                r.created_at = Some(i64::from(i));
                r
            })
            .collect();
        images[0].in_use_by = vec!["web".to_owned()];
        let c = classify(&ReclaimPolicy::default(), &images, NOW);
        assert_eq!(rule(&c, "i3"), None);
        assert_eq!(rule(&c, "i2"), None);
        assert_eq!(rule(&c, "i1"), Some(ReclaimRule::UnusedImage));
        assert_eq!(rule(&c, "i0"), None);
        assert_eq!(repository("registry:5000/app:v1"), "registry:5000/app");
        assert_eq!(repository("app"), "app");
    }

    #[test]
    fn stacks_running_labels_and_the_protect_list_are_protected() {
        let mut stack = res(ResourceKind::Volume, "v1", ResourceState::Present);
        stack.owner = OwnerKind::Stack;
        let mut running = res(ResourceKind::Container, "c1", ResourceState::Running);
        running.created_at = Some(0);
        let mut labelled = res(ResourceKind::Network, "n1", ResourceState::Present);
        labelled
            .labels
            .insert("orca.stack".to_owned(), "x".to_owned());
        let listed = res(ResourceKind::Image, "keepme", ResourceState::Dangling);
        let policy = ReclaimPolicy {
            protect: vec!["keepme".to_owned()],
            ..ReclaimPolicy::default()
        };
        let c = classify(&policy, &[stack, running, labelled, listed], NOW);
        assert!(
            c.iter()
                .all(|x| x.rule.is_none() && x.kept_because.is_some())
        );
    }

    #[test]
    fn orphan_named_volumes_need_age_and_no_owner() {
        let mut project = res(ResourceKind::Volume, "p", ResourceState::Present);
        project.owner = OwnerKind::Project;
        let mut undated = res(ResourceKind::Volume, "u", ResourceState::Present);
        undated.created_at = None;
        let c = classify(
            &ReclaimPolicy::default(),
            &[
                res(ResourceKind::Volume, "o", ResourceState::Present),
                project,
                undated,
            ],
            NOW,
        );
        assert_eq!(rule(&c, "o"), Some(ReclaimRule::OrphanVolume));
        assert_eq!(rule(&c, "p"), None);
        assert_eq!(rule(&c, "u"), None);
    }

    #[test]
    fn the_dangling_only_policy_touches_nothing_else() {
        let c = classify(
            &ReclaimPolicy::only_dangling_images(),
            &[
                res(ResourceKind::Image, "d", ResourceState::Dangling),
                res(ResourceKind::Container, "c", ResourceState::NeverStarted),
                res(ResourceKind::Volume, "v", ResourceState::Dangling),
                res(ResourceKind::Network, "n", ResourceState::Present),
            ],
            NOW,
        );
        assert_eq!(c.iter().filter(|x| x.rule.is_some()).count(), 1);
        assert_eq!(rule(&c, "d"), Some(ReclaimRule::DanglingImage));
    }

    #[test]
    fn every_project_container_and_network_is_kept() {
        let mut fresh = res(
            ResourceKind::Container,
            "created",
            ResourceState::NeverStarted,
        );
        fresh.owner = OwnerKind::Project;
        let mut stopped = res(ResourceKind::Container, "stopped", ResourceState::Stopped);
        stopped.owner = OwnerKind::Project;
        let mut net = res(ResourceKind::Network, "net", ResourceState::Present);
        net.owner = OwnerKind::Project;
        let c = classify(
            &ReclaimPolicy::default(),
            &[
                fresh,
                stopped,
                net,
                res(ResourceKind::Network, "loose", ResourceState::Present),
            ],
            NOW,
        );
        assert_eq!(rule(&c, "created"), None);
        assert_eq!(rule(&c, "stopped"), None);
        assert_eq!(rule(&c, "net"), None);
        assert_eq!(rule(&c, "loose"), Some(ReclaimRule::UnusedNetwork));
    }
}
