use std::collections::{HashMap, HashSet};
use std::fmt;

use schemars::JsonSchema;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use system::system_id::SystemId;
use system::update_state::Channel;

pub const POLICY_FILE: &str = "rollout.toml";
pub const CANARY_RING: &str = "canary";
pub const FLEET_RING: &str = "fleet";
pub const CONTROLLER_RING: &str = "controller";
pub const DEFAULT_SOAK_MINUTES: u32 = 10;

const SECONDS_PER_DAY: i64 = 86_400;
const EPOCH_WEEKDAY_OFFSET: i64 = 3;
const MAX_NAME_LEN: usize = 63;
const RESERVED_RINGS: [&str; 3] = [CANARY_RING, FLEET_RING, CONTROLLER_RING];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(
    description = "Whether orca applies a release to a system by itself. `manual` plans and notifies but never applies. `protected` is for systems whose loss cuts the management path (gateway, DNS, mesh anchor): orca never applies anything to them, not even on `force`."
)]
pub enum UpdateMode {
    #[default]
    Manual,
    Auto,
    Protected,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(description = "Day of the week, evaluated in UTC.")]
pub enum Weekday {
    Mon,
    Tue,
    Wed,
    Thu,
    Fri,
    Sat,
    Sun,
}

impl Weekday {
    const ALL: [Self; 7] = [
        Self::Mon,
        Self::Tue,
        Self::Wed,
        Self::Thu,
        Self::Fri,
        Self::Sat,
        Self::Sun,
    ];

    fn from_days_since_epoch(days: i64) -> Self {
        let index = usize::try_from((days + EPOCH_WEEKDAY_OFFSET).rem_euclid(7)).unwrap_or(0);
        Self::ALL.get(index).copied().unwrap_or(Self::Mon)
    }

    fn previous(self) -> Self {
        let index = Self::ALL.iter().position(|d| *d == self).unwrap_or(0);
        Self::ALL
            .get((index + Self::ALL.len() - 1) % Self::ALL.len())
            .copied()
            .unwrap_or(Self::Sun)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClockTime {
    minute_of_day: u16,
}

impl ClockTime {
    pub fn parse(raw: &str) -> Result<Self, String> {
        let invalid = || format!("`{raw}` is not a 24-hour UTC `HH:MM` time");
        let (hours, minutes) = raw.split_once(':').ok_or_else(invalid)?;
        if hours.len() != 2 || minutes.len() != 2 {
            return Err(invalid());
        }
        let hours: u16 = hours.parse().map_err(|_| invalid())?;
        let minutes: u16 = minutes.parse().map_err(|_| invalid())?;
        if hours > 23 || minutes > 59 {
            return Err(invalid());
        }
        Ok(Self {
            minute_of_day: hours * 60 + minutes,
        })
    }

    #[must_use]
    pub const fn minute_of_day(self) -> u16 {
        self.minute_of_day
    }
}

impl fmt::Display for ClockTime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{:02}:{:02}",
            self.minute_of_day / 60,
            self.minute_of_day % 60
        )
    }
}

impl Serialize for ClockTime {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for ClockTime {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(d)?;
        Self::parse(&raw).map_err(serde::de::Error::custom)
    }
}

impl JsonSchema for ClockTime {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "ClockTime".into()
    }

    fn json_schema(_g: &mut schemars::SchemaGenerator) -> schemars::Schema {
        schemars::json_schema!({
            "type": "string",
            "pattern": "^([01][0-9]|2[0-3]):[0-5][0-9]$",
            "description": "A time of day in UTC, 24-hour `HH:MM`."
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(
    description = "A recurring window, in UTC, in which updates may apply. `end` earlier than `start` wraps past midnight into the next day."
)]
pub struct MaintenanceWindow {
    pub name: String,
    pub days: Vec<Weekday>,
    pub start: ClockTime,
    pub end: ClockTime,
}

impl MaintenanceWindow {
    #[must_use]
    pub fn contains(&self, unix_seconds: i64) -> bool {
        let day = Weekday::from_days_since_epoch(unix_seconds.div_euclid(SECONDS_PER_DAY));
        let minute = u16::try_from(unix_seconds.rem_euclid(SECONDS_PER_DAY) / 60).unwrap_or(0);
        let (start, end) = (self.start.minute_of_day(), self.end.minute_of_day());
        if start < end {
            return self.days.contains(&day) && (start..end).contains(&minute);
        }
        (self.days.contains(&day) && minute >= start)
            || (self.days.contains(&day.previous()) && minute < end)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
#[schemars(
    description = "Fleet-wide defaults every named system inherits unless it overrides them."
)]
pub struct FleetDefaults {
    #[serde(default)]
    pub update: UpdateMode,
    #[serde(default = "stable")]
    pub channel: Channel,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "The window for systems whose ring and entry name none, including the `fleet` ring."
    )]
    pub window: Option<String>,
    #[serde(default = "default_soak")]
    #[schemars(
        description = "Minutes a finished ring must stay healthy before the next ring starts, unless the ring sets its own."
    )]
    pub soak_minutes: u32,
}

const fn stable() -> Channel {
    Channel::Stable
}

const fn default_soak() -> u32 {
    DEFAULT_SOAK_MINUTES
}

impl Default for FleetDefaults {
    fn default() -> Self {
        Self {
            update: UpdateMode::Manual,
            channel: Channel::Stable,
            window: None,
            soak_minutes: DEFAULT_SOAK_MINUTES,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
#[schemars(description = "The canary ring: rolled first, before any named ring.")]
pub struct CanaryPolicy {
    pub systems: Vec<SystemId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub soak_minutes: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
#[schemars(
    description = "One rollout ring. Rings roll in the order written, after the canary; each must finish healthy and soak before the next starts."
)]
pub struct RingPolicy {
    pub name: String,
    pub systems: Vec<SystemId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub soak_minutes: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(description = "Per-system overrides of the fleet defaults and its ring's window.")]
pub struct SystemPolicy {
    pub id: SystemId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub update: Option<UpdateMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<Channel>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(
    description = "A plugin from the registry, the systems it is installed on, and how it follows releases. It rolls with the same rings and windows as the systems it runs on."
)]
pub struct PluginPolicy {
    pub name: String,
    pub systems: Vec<SystemId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<Channel>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub update: Option<UpdateMode>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(
    description = "The fleet update policy, as written in meerkat at `config/_fleet/rollout.toml`. Systems are named by id; a system the policy does not name is never updated automatically."
)]
pub struct PolicyDocument {
    #[schemars(description = "The system that watches releases and drives every roll.")]
    pub controller: SystemId,
    #[serde(default)]
    pub defaults: FleetDefaults,
    #[serde(default, rename = "window", skip_serializing_if = "Vec::is_empty")]
    pub windows: Vec<MaintenanceWindow>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub canary: Option<CanaryPolicy>,
    #[serde(default, rename = "ring", skip_serializing_if = "Vec::is_empty")]
    pub rings: Vec<RingPolicy>,
    #[serde(default, rename = "system", skip_serializing_if = "Vec::is_empty")]
    pub systems: Vec<SystemPolicy>,
    #[serde(default, rename = "plugin", skip_serializing_if = "Vec::is_empty")]
    pub plugins: Vec<PluginPolicy>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PolicyErrors(Vec<String>);

impl PolicyErrors {
    #[must_use]
    pub fn into_vec(self) -> Vec<String> {
        self.0
    }
}

impl fmt::Display for PolicyErrors {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "rollout policy is invalid ({} problem{}):",
            self.0.len(),
            if self.0.len() == 1 { "" } else { "s" }
        )?;
        for e in &self.0 {
            write!(f, "\n  - {e}")?;
        }
        Ok(())
    }
}

impl std::error::Error for PolicyErrors {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RolloutPolicy {
    document: PolicyDocument,
    revision: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ring<'a> {
    pub name: &'a str,
    pub systems: &'a [SystemId],
    pub window: Option<&'a MaintenanceWindow>,
    pub soak_minutes: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Effective<'a> {
    pub update: UpdateMode,
    pub channel: Channel,
    pub ring: &'a str,
    pub window: Option<&'a MaintenanceWindow>,
}

fn field<T: DeserializeOwned>(
    path: &str,
    value: toml::Value,
    errors: &mut Vec<String>,
) -> Option<T> {
    serde_path_to_error::deserialize::<_, T>(value)
        .map_err(|e| {
            let at = e.path().to_string();
            let inner = e.into_inner();
            if at.is_empty() || at == "." {
                errors.push(format!("{path}: {inner}"));
            } else {
                errors.push(format!("{path}.{at}: {inner}"));
            }
        })
        .ok()
}

fn list<T: DeserializeOwned>(
    key: &str,
    value: Option<toml::Value>,
    errors: &mut Vec<String>,
) -> Vec<T> {
    match value {
        None => Vec::new(),
        Some(toml::Value::Array(items)) => items
            .into_iter()
            .enumerate()
            .filter_map(|(i, item)| field(&format!("{key}[{i}]"), item, errors))
            .collect(),
        Some(_) => {
            errors.push(format!("`{key}` must be written as `[[{key}]]` tables"));
            Vec::new()
        }
    }
}

fn read_document(source: &str) -> Result<PolicyDocument, Vec<String>> {
    let mut table: toml::Table = toml::from_str(source).map_err(|e| vec![e.to_string()])?;
    let mut errors = Vec::new();
    let controller = if let Some(v) = table.remove("controller") {
        field::<SystemId>("controller", v, &mut errors)
    } else {
        errors.push(
            "`controller` is required: the id of the system that drives every roll".to_owned(),
        );
        None
    };
    let defaults = table.remove("defaults").map_or_else(
        || Some(FleetDefaults::default()),
        |v| field("defaults", v, &mut errors),
    );
    let canary = table
        .remove("canary")
        .and_then(|v| field::<CanaryPolicy>("canary", v, &mut errors));
    let windows = list("window", table.remove("window"), &mut errors);
    let rings = list("ring", table.remove("ring"), &mut errors);
    let systems = list("system", table.remove("system"), &mut errors);
    let plugins = list("plugin", table.remove("plugin"), &mut errors);
    for key in table.keys() {
        errors.push(format!(
            "unknown key `{key}` (expected controller, defaults, window, canary, ring, system or plugin)"
        ));
    }
    match (controller, defaults) {
        (Some(controller), Some(defaults)) if errors.is_empty() => Ok(PolicyDocument {
            controller,
            defaults,
            windows,
            canary,
            rings,
            systems,
            plugins,
        }),
        _ => Err(errors),
    }
}

impl RolloutPolicy {
    pub fn parse(source: &str) -> Result<Self, PolicyErrors> {
        let document = read_document(source).map_err(PolicyErrors)?;
        let errors = validate(&document);
        if !errors.is_empty() {
            return Err(PolicyErrors(errors));
        }
        Ok(Self {
            document,
            revision: utils::hash::sha256_hex(source.as_bytes()),
        })
    }

    #[must_use]
    pub const fn document(&self) -> &PolicyDocument {
        &self.document
    }

    #[must_use]
    pub fn revision(&self) -> &str {
        &self.revision
    }

    #[must_use]
    pub fn rings(&self) -> Vec<Ring<'_>> {
        let doc = &self.document;
        let soak = |own: Option<u32>| own.unwrap_or(doc.defaults.soak_minutes);
        doc.canary
            .iter()
            .map(|c| Ring {
                name: CANARY_RING,
                systems: &c.systems,
                window: self.window(c.window.as_deref()),
                soak_minutes: soak(c.soak_minutes),
            })
            .chain(doc.rings.iter().map(|r| Ring {
                name: &r.name,
                systems: &r.systems,
                window: self.window(r.window.as_deref()),
                soak_minutes: soak(r.soak_minutes),
            }))
            .collect()
    }

    #[must_use]
    pub fn named_systems(&self) -> Vec<&SystemId> {
        let doc = &self.document;
        let mut ids: Vec<&SystemId> = Vec::new();
        let all = doc
            .canary
            .iter()
            .flat_map(|c| c.systems.iter())
            .chain(doc.rings.iter().flat_map(|r| r.systems.iter()))
            .chain(doc.systems.iter().map(|s| &s.id));
        for id in all {
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
        ids
    }

    #[must_use]
    pub fn effective(&self, system: &SystemId) -> Effective<'_> {
        let doc = &self.document;
        let rings = self.rings();
        let ring = rings.iter().find(|r| r.systems.contains(system));
        let over = doc.systems.iter().find(|s| &s.id == system);
        let named = ring.is_some() || over.is_some();
        let window = over
            .and_then(|o| self.window(o.window.as_deref()))
            .or_else(|| ring.and_then(|r| r.window))
            .or_else(|| self.window(doc.defaults.window.as_deref()));
        let update = match over.and_then(|o| o.update) {
            Some(UpdateMode::Protected) => UpdateMode::Protected,
            _ if !named => UpdateMode::Manual,
            Some(mode) => mode,
            None => doc.defaults.update,
        };
        Effective {
            update,
            channel: over.and_then(|o| o.channel).unwrap_or(doc.defaults.channel),
            ring: ring.map_or(FLEET_RING, |r| r.name),
            window,
        }
    }

    #[must_use]
    pub fn plugin_effective(&self, plugin: &PluginPolicy, system: &SystemId) -> Effective<'_> {
        let base = self.effective(system);
        let update = match (base.update, plugin.update) {
            (UpdateMode::Protected, _) | (_, Some(UpdateMode::Protected)) => UpdateMode::Protected,
            (UpdateMode::Manual, _) | (_, Some(UpdateMode::Manual)) => UpdateMode::Manual,
            (UpdateMode::Auto, Some(UpdateMode::Auto) | None) => UpdateMode::Auto,
        };
        Effective {
            update,
            channel: plugin.channel.unwrap_or(base.channel),
            ..base
        }
    }

    #[must_use]
    pub fn mode_for(&self, artifact_plugin: Option<&str>, system: &SystemId) -> UpdateMode {
        artifact_plugin.map_or_else(
            || self.effective(system).update,
            |name| {
                self.document
                    .plugins
                    .iter()
                    .find(|p| p.name == name && p.systems.contains(system))
                    .map_or(UpdateMode::Manual, |p| {
                        self.plugin_effective(p, system).update
                    })
            },
        )
    }

    fn window(&self, name: Option<&str>) -> Option<&MaintenanceWindow> {
        let name = name?;
        self.document.windows.iter().find(|w| w.name == name)
    }
}

fn validate(doc: &PolicyDocument) -> Vec<String> {
    let mut errors = Vec::new();
    let windows = validate_windows(&doc.windows, &mut errors);
    let check_window = |owner: &str, window: Option<&str>, errors: &mut Vec<String>| {
        if let Some(w) = window
            && !windows.contains(w)
        {
            errors.push(format!(
                "{owner}: window `{w}` is not defined (defined: {})",
                listed(windows.iter().copied())
            ));
        }
    };
    check_window("defaults", doc.defaults.window.as_deref(), &mut errors);
    let mut ring_of: HashMap<&str, String> = HashMap::new();
    if let Some(canary) = &doc.canary {
        check_window("canary", canary.window.as_deref(), &mut errors);
        claim_systems(
            "canary",
            CANARY_RING,
            &canary.systems,
            &mut ring_of,
            &mut errors,
        );
    }
    let mut ring_names = HashSet::new();
    for (i, ring) in doc.rings.iter().enumerate() {
        let owner = format!("ring[{i}] `{}`", ring.name);
        check_name(&owner, &ring.name, &mut errors);
        if RESERVED_RINGS.contains(&ring.name.as_str()) {
            errors.push(format!(
                "{owner}: `{}` is reserved; write the canary as `[canary]`, systems in no ring roll as `{FLEET_RING}`, and the controller always rolls last on its own as `{CONTROLLER_RING}`",
                ring.name
            ));
        }
        if !ring_names.insert(ring.name.as_str()) {
            errors.push(format!("{owner}: ring name is used more than once"));
        }
        check_window(&owner, ring.window.as_deref(), &mut errors);
        claim_systems(&owner, &ring.name, &ring.systems, &mut ring_of, &mut errors);
    }
    let mut overridden = HashSet::new();
    for (i, system) in doc.systems.iter().enumerate() {
        let owner = format!("system[{i}] `{}`", system.id);
        if !overridden.insert(system.id.as_str()) {
            errors.push(format!(
                "{owner}: system has more than one `[[system]]` entry"
            ));
        }
        check_window(&owner, system.window.as_deref(), &mut errors);
    }
    validate_plugins(&doc.plugins, &mut errors);
    if errors.is_empty() {
        validate_auto_windows(doc, &mut errors);
    }
    errors
}

fn validate_auto_windows(doc: &PolicyDocument, errors: &mut Vec<String>) {
    let policy = RolloutPolicy {
        document: doc.clone(),
        revision: String::new(),
    };
    for id in policy.named_systems() {
        let eff = policy.effective(id);
        if eff.update == UpdateMode::Auto && eff.window.is_none() {
            errors.push(format!(
                "system `{id}` updates automatically but has no maintenance window; set `window` on its `[[system]]` entry, its ring, or `defaults`"
            ));
        }
    }
}

fn validate_windows<'a>(
    windows: &'a [MaintenanceWindow],
    errors: &mut Vec<String>,
) -> HashSet<&'a str> {
    let mut names = HashSet::new();
    for (i, window) in windows.iter().enumerate() {
        let owner = format!("window[{i}] `{}`", window.name);
        check_name(&owner, &window.name, errors);
        if !names.insert(window.name.as_str()) {
            errors.push(format!("{owner}: window name is used more than once"));
        }
        if window.days.is_empty() {
            errors.push(format!(
                "{owner}: `days` is empty, so the window never opens"
            ));
        }
        let unique: HashSet<_> = window.days.iter().collect();
        if unique.len() != window.days.len() {
            errors.push(format!("{owner}: `days` lists a day more than once"));
        }
        if window.start == window.end {
            errors.push(format!(
                "{owner}: `start` and `end` are both {}, so the window has no length",
                window.start
            ));
        }
    }
    names
}

fn claim_systems<'a>(
    owner: &str,
    ring: &str,
    systems: &'a [SystemId],
    ring_of: &mut HashMap<&'a str, String>,
    errors: &mut Vec<String>,
) {
    if systems.is_empty() {
        errors.push(format!("{owner}: `systems` is empty"));
    }
    let mut seen = HashSet::new();
    for id in systems {
        if !seen.insert(id.as_str()) {
            errors.push(format!("{owner}: system `{id}` is listed more than once"));
            continue;
        }
        if let Some(prior) = ring_of.get(id.as_str()) {
            errors.push(format!(
                "{owner}: system `{id}` is already in ring `{prior}`; a system belongs to one ring"
            ));
        } else {
            ring_of.insert(id.as_str(), ring.to_owned());
        }
    }
}

fn validate_plugins(plugins: &[PluginPolicy], errors: &mut Vec<String>) {
    let mut names = HashSet::new();
    for (i, plugin) in plugins.iter().enumerate() {
        let owner = format!("plugin[{i}] `{}`", plugin.name);
        if !system_plugins::plugin_discovery::is_allowed_plugin_id(&plugin.name) {
            errors.push(format!("{owner}: not a valid plugin name"));
        }
        if !names.insert(plugin.name.as_str()) {
            errors.push(format!("{owner}: plugin is listed more than once"));
        }
        if plugin.systems.is_empty() {
            errors.push(format!("{owner}: `systems` is empty"));
        }
        let unique: HashSet<_> = plugin.systems.iter().map(SystemId::as_str).collect();
        if unique.len() != plugin.systems.len() {
            errors.push(format!("{owner}: a system is listed more than once"));
        }
    }
}

fn check_name(owner: &str, name: &str, errors: &mut Vec<String>) {
    let valid = !name.is_empty()
        && name.len() <= MAX_NAME_LEN
        && name.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit())
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
    if !valid {
        errors.push(format!(
            "{owner}: name must be 1-{MAX_NAME_LEN} lowercase letters, digits or `-`, starting with a letter or digit"
        ));
    }
}

fn listed<'a>(names: impl Iterator<Item = &'a str>) -> String {
    let mut names: Vec<&str> = names.collect();
    if names.is_empty() {
        return "none".to_owned();
    }
    names.sort_unstable();
    names.join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONTROLLER: &str = "01a2a399-c9fa-7eb9-9860-a3fbd13b3c9a";
    const GATEWAY: &str = "01a2a399-c9fc-7657-ae21-c232e0ff7bae";
    const NAS: &str = "01a2a399-c9ff-7c4f-acc3-6f0aba71b0b7";
    const DESK: &str = "01a2a399-ca01-7ff5-bcdb-c2baf59568cd";

    fn id(raw: &str) -> SystemId {
        raw.parse().unwrap()
    }

    fn full() -> String {
        format!(
            r#"
controller = "{CONTROLLER}"

[defaults]
update = "auto"
channel = "beta"
window = "nightly"

[[window]]
name = "nightly"
days = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"]
start = "22:00"
end = "02:00"

[canary]
systems = ["{DESK}"]

[[ring]]
name = "servers"
systems = ["{NAS}", "{CONTROLLER}"]
window = "nightly"

[[system]]
id = "{GATEWAY}"
update = "protected"
channel = "stable"

[[plugin]]
name = "caddy"
systems = ["{GATEWAY}", "{NAS}"]
update = "auto"
"#
        )
    }

    fn errors(source: &str) -> Vec<String> {
        RolloutPolicy::parse(source).unwrap_err().into_vec()
    }

    #[test]
    fn a_full_policy_parses_and_resolves_per_system() {
        let policy = RolloutPolicy::parse(&full()).unwrap();
        let rings: Vec<&str> = policy.rings().iter().map(|r| r.name).collect();
        assert_eq!(rings, ["canary", "servers"]);

        let gateway = policy.effective(&id(GATEWAY));
        assert_eq!(gateway.update, UpdateMode::Protected);
        assert_eq!(gateway.channel, Channel::Stable);
        assert_eq!(gateway.ring, FLEET_RING);

        let nas = policy.effective(&id(NAS));
        assert_eq!(nas.update, UpdateMode::Auto);
        assert_eq!(nas.channel, Channel::Beta);
        assert_eq!(nas.ring, "servers");
        assert_eq!(nas.window.map(|w| w.name.as_str()), Some("nightly"));

        let caddy = &policy.document().plugins[0];
        assert_eq!(
            policy.plugin_effective(caddy, &id(GATEWAY)).update,
            UpdateMode::Protected,
            "a protected system never takes plugin updates"
        );
        assert_eq!(
            policy.plugin_effective(caddy, &id(NAS)).update,
            UpdateMode::Auto
        );
    }

    #[test]
    fn defaults_ask_rather_than_apply() {
        let policy = RolloutPolicy::parse(&format!(r#"controller = "{CONTROLLER}""#)).unwrap();
        let eff = policy.effective(&id(NAS));
        assert_eq!(eff.update, UpdateMode::Manual);
        assert_eq!(eff.channel, Channel::Stable);
    }

    #[test]
    fn the_revision_tracks_the_document() {
        let a = RolloutPolicy::parse(&full()).unwrap();
        let b = RolloutPolicy::parse(&full().replace("22:00", "23:00")).unwrap();
        assert_ne!(a.revision(), b.revision());
    }

    #[test]
    fn unknown_fields_and_hostnames_are_rejected() {
        let e = errors(&format!(
            "controller = \"{CONTROLLER}\"\nautoupdate = true\n"
        ));
        assert!(e[0].contains("autoupdate"), "{e:?}");
        let e = errors("controller = \"thor\"\n");
        assert!(e[0].starts_with("controller:"), "{e:?}");
        assert!(e[0].contains("system id"), "{e:?}");
        let e = errors(&format!(
            "controller = \"{CONTROLLER}\"\n[[window]]\nname = \"n\"\ndays = [\"mon\"]\nstart = \"25:00\"\nend = \"01:00\"\n"
        ));
        assert!(e[0].contains("HH:MM"), "{e:?}");
    }

    #[test]
    fn every_semantic_problem_is_reported_at_once() {
        let source = format!(
            r#"
controller = "{CONTROLLER}"

[[window]]
name = "Nightly"
days = []
start = "02:00"
end = "02:00"

[canary]
systems = ["{NAS}"]
window = "weekend"

[[ring]]
name = "canary"
systems = ["{NAS}", "{DESK}", "{DESK}"]

[[ring]]
name = "late"
systems = []

[[system]]
id = "{GATEWAY}"
window = "nope"

[[system]]
id = "{GATEWAY}"

[[plugin]]
name = "Not A Plugin"
systems = []
"#
        );
        let e = errors(&source);
        let has = |needle: &str| e.iter().any(|m| m.contains(needle));
        assert!(has("window[0] `Nightly`: name must be"), "{e:?}");
        assert!(has("`days` is empty"), "{e:?}");
        assert!(has("no length"), "{e:?}");
        assert!(has("canary: window `weekend` is not defined"), "{e:?}");
        assert!(has("`canary` is reserved"), "{e:?}");
        assert!(has("already in ring `canary`"), "{e:?}");
        assert!(has("listed more than once"), "{e:?}");
        assert!(has("ring[1] `late`: `systems` is empty"), "{e:?}");
        assert!(has("window `nope` is not defined"), "{e:?}");
        assert!(has("more than one `[[system]]` entry"), "{e:?}");
        assert!(has("not a valid plugin name"), "{e:?}");
        assert!(e.len() >= 11, "{e:?}");
    }

    fn at(day: i64, hour: i64, minute: i64) -> i64 {
        day * SECONDS_PER_DAY + hour * 3600 + minute * 60
    }

    #[test]
    fn the_epoch_was_a_thursday() {
        assert_eq!(Weekday::from_days_since_epoch(0), Weekday::Thu);
        assert_eq!(Weekday::from_days_since_epoch(4), Weekday::Mon);
        assert_eq!(Weekday::from_days_since_epoch(-1), Weekday::Wed);
        assert_eq!(Weekday::Mon.previous(), Weekday::Sun);
    }

    #[test]
    fn a_same_day_window_is_half_open() {
        let w = MaintenanceWindow {
            name: "w".to_owned(),
            days: vec![Weekday::Mon],
            start: ClockTime::parse("02:00").unwrap(),
            end: ClockTime::parse("05:00").unwrap(),
        };
        assert!(!w.contains(at(4, 1, 59)));
        assert!(w.contains(at(4, 2, 0)));
        assert!(w.contains(at(4, 4, 59)));
        assert!(!w.contains(at(4, 5, 0)));
        assert!(!w.contains(at(5, 3, 0)), "tuesday is not in the window");
    }

    #[test]
    fn a_window_past_midnight_belongs_to_the_day_it_opened() {
        let w = MaintenanceWindow {
            name: "w".to_owned(),
            days: vec![Weekday::Sun],
            start: ClockTime::parse("22:00").unwrap(),
            end: ClockTime::parse("02:00").unwrap(),
        };
        assert!(w.contains(at(3, 23, 0)), "sunday night");
        assert!(w.contains(at(4, 1, 0)), "early monday, opened sunday");
        assert!(!w.contains(at(4, 23, 0)), "monday night is not listed");
        assert!(!w.contains(at(3, 1, 0)), "early sunday opened saturday");
    }

    #[test]
    fn type_errors_in_every_section_are_reported_together() {
        let source = r#"
controller = "thor"
bogus = 1

[defaults]
update = "sometimes"

[[window]]
name = "n"
days = ["funday"]
start = "02:00"
end = "03:00"

[[ring]]
name = "r"
systems = ["nas"]
"#;
        let e = errors(source);
        let has = |needle: &str| e.iter().any(|m| m.contains(needle));
        assert!(has("controller:"), "{e:?}");
        assert!(has("unknown key `bogus`"), "{e:?}");
        assert!(has("defaults.update"), "{e:?}");
        assert!(has("window[0].days"), "{e:?}");
        assert!(has("ring[0].systems"), "{e:?}");
        assert_eq!(e.len(), 5, "{e:?}");
    }

    #[test]
    fn only_systems_the_policy_names_update_automatically() {
        let policy = RolloutPolicy::parse(&full()).unwrap();
        let stranger = id("01a2a399-ca0b-79b0-9df3-23ed8a094f96");
        assert_eq!(policy.effective(&stranger).update, UpdateMode::Manual);
        assert_eq!(policy.effective(&stranger).ring, FLEET_RING);
        assert!(policy.named_systems().contains(&&id(NAS)));
    }

    #[test]
    fn an_automatic_system_needs_a_window() {
        let e = errors(&format!(
            "controller = \"{CONTROLLER}\"\n[defaults]\nupdate = \"auto\"\n[[ring]]\nname = \"servers\"\nsystems = [\"{NAS}\"]\n"
        ));
        assert!(
            e.iter().any(|m| m.contains("no maintenance window")),
            "{e:?}"
        );
        let ok = format!(
            "controller = \"{CONTROLLER}\"\n[defaults]\nupdate = \"auto\"\n[[ring]]\nname = \"servers\"\nsystems = [\"{NAS}\"]\n[[system]]\nid = \"{NAS}\"\nupdate = \"manual\"\n"
        );
        assert!(
            RolloutPolicy::parse(&ok).is_ok(),
            "a manual system needs no window"
        );
    }

    #[test]
    fn soak_defaults_and_overrides_per_ring() {
        let policy = RolloutPolicy::parse(&full().replace(
            "window = \"nightly\"\n\n[[system]]",
            "window = \"nightly\"\nsoakMinutes = 30\n\n[[system]]",
        ))
        .unwrap();
        let soaks: Vec<u32> = policy.rings().iter().map(|r| r.soak_minutes).collect();
        assert_eq!(soaks, [DEFAULT_SOAK_MINUTES, 30]);
    }

    #[test]
    fn the_channel_has_one_spelling() {
        let e = errors(&format!(
            "controller = \"{CONTROLLER}\"\n[defaults]\nchannel = \"rc\"\n"
        ));
        assert!(e[0].contains("defaults.channel"), "{e:?}");
    }
}
