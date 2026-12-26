use derive::orca_async;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use thiserror::Error;

#[cfg(feature = "store")]
pub mod dismissable;
pub mod notify_send;
#[cfg(feature = "store")]
pub mod smtp;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
#[schemars(
    description = "Coarse event taxonomy. Routing rules (§9.3) match on this plus [`Severity`] plus optional host scope."
)]
pub enum EventClass {
    #[schemars(
        description = "Low-priority \"still alive\" ping. Default routing keeps these on ntfy."
    )]
    Heartbeat,
    #[schemars(description = "Reconciler-detected divergence between declared and observed state.")]
    Drift,
    #[schemars(description = "Credential/cert rotation needing operator awareness.")]
    Rotation,
    #[schemars(description = "Host or guest lifecycle transition (install, update, decommission).")]
    Lifecycle,
    #[schemars(description = "Generic operator alert.")]
    Alert,
    #[schemars(description = "Pending change awaiting approval (correlated to a `ChangeId`).")]
    Approval,
}

#[derive(
    Debug, Clone, Copy, Serialize, Deserialize, JsonSchema, PartialEq, Eq, PartialOrd, Ord,
)]
#[serde(rename_all = "lowercase")]
#[schemars(
    description = "Severity ladder. Backends map this to their native primitive (color, priority header, subject prefix) per the rendering table in the planned doc."
)]
pub enum Severity {
    Info,
    Warn,
    Error,
    Critical,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Field {
    pub key: String,
    pub value: String,
    pub inline: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Action {
    pub id: String,
    pub label: String,
    pub style: ActionStyle,
    pub correlation: String,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ActionStyle {
    Primary,
    Danger,
    Secondary,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Event {
    pub class: EventClass,
    pub severity: Severity,
    pub title: String,
    pub body: String,
    #[serde(default)]
    pub fields: Vec<Field>,
    #[serde(default)]
    pub actions: Vec<Action>,
    #[serde(default)]
    pub correlation: Option<String>,
    #[serde(default)]
    pub host: Option<String>,
    pub source: String,
    #[serde(default)]
    pub click: Option<String>,
}

impl Event {
    pub fn new(
        class: EventClass,
        severity: Severity,
        title: impl Into<String>,
        source: impl Into<String>,
    ) -> Self {
        Self {
            class,
            severity,
            title: title.into(),
            body: String::new(),
            fields: Vec::new(),
            actions: Vec::new(),
            correlation: None,
            host: None,
            source: source.into(),
            click: None,
        }
    }

    #[must_use]
    pub fn with_body(mut self, body: impl Into<String>) -> Self {
        self.body = body.into();
        self
    }

    #[must_use]
    pub fn with_host(mut self, host: impl Into<String>) -> Self {
        self.host = Some(host.into());
        self
    }

    #[must_use]
    pub fn with_click(mut self, click: impl Into<String>) -> Self {
        self.click = Some(click.into());
        self
    }
}

impl Severity {
    #[must_use]
    pub const fn emoji_tag(self) -> &'static str {
        match self {
            Self::Info => "white_check_mark",
            Self::Warn => "warning",
            Self::Error => "rotating_light",
            Self::Critical => "fire",
        }
    }
}

impl EventClass {
    #[must_use]
    pub const fn emoji_tag(self) -> &'static str {
        match self {
            Self::Heartbeat => "heartbeat",
            Self::Drift => "compass",
            Self::Rotation => "arrows_counterclockwise",
            Self::Lifecycle => "package",
            Self::Alert => "bell",
            Self::Approval => "raised_hand",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MessageRef {
    pub backend: String,
    pub id: String,
}

impl MessageRef {
    pub fn new(backend: impl Into<String>, id: impl Into<String>) -> Self {
        Self {
            backend: backend.into(),
            id: id.into(),
        }
    }
}

#[derive(Debug, Error)]
pub enum BackendError {
    #[error("transport error: {0}")]
    Transport(String),
    #[error("operation not supported by backend: {0}")]
    Unsupported(String),
}

#[orca_async]
pub trait Backend: Send + Sync {
    fn name(&self) -> &str;

    async fn emit(&self, event: &Event) -> Result<MessageRef, BackendError>;
}

pub const EMIT_OP: &str = "emit";

#[derive(Debug, Clone)]
pub struct NotifyEndpoint {
    pub name: String,
    pub base_url: String,
}

pub trait NotifyProvider: Send + Sync {
    fn endpoints(&self) -> Vec<NotifyEndpoint>;
    fn backend(&self, endpoint: &str) -> Option<Box<dyn Backend>>;
}

#[expect(
    clippy::disallowed_types,
    reason = "erased-invoke dispatch seam carries Value in and out"
)]
pub async fn dispatch_op(
    provider: &dyn NotifyProvider,
    endpoint: &str,
    op: &str,
    args: serde_json::Value,
) -> Result<serde_json::Value, serde_json::Value> {
    fn err(msg: impl Into<String>) -> serde_json::Value {
        serde_json::Value::String(msg.into())
    }
    if op != EMIT_OP {
        return Err(err(format!("notification backend has no operation '{op}'")));
    }
    let event: Event =
        serde_json::from_value(args).map_err(|e| err(format!("invalid emit args: {e}")))?;
    let backend = provider
        .backend(endpoint)
        .ok_or_else(|| err(format!("notification endpoint '{endpoint}' not registered")))?;
    let msg = backend
        .emit(&event)
        .await
        .map_err(|e| err(format!("{e}")))?;
    serde_json::to_value(&msg).map_err(|e| err(e.to_string()))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SeverityMatch {
    pub op: SeverityOp,
    pub level: Severity,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SeverityOp {
    Eq,
    Gte,
}

impl SeverityMatch {
    #[must_use]
    pub fn matches(&self, sev: Severity) -> bool {
        match self.op {
            SeverityOp::Eq => sev == self.level,
            SeverityOp::Gte => sev >= self.level,
        }
    }
}

impl std::str::FromStr for SeverityMatch {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let s = s.trim();
        let (op, rest) = s.strip_prefix(">=").map_or_else(
            || (SeverityOp::Eq, s.strip_prefix("==").map_or(s, str::trim)),
            |r| (SeverityOp::Gte, r.trim()),
        );
        let level = match rest.to_ascii_lowercase().as_str() {
            "info" => Severity::Info,
            "warn" => Severity::Warn,
            "error" => Severity::Error,
            "critical" => Severity::Critical,
            other => return Err(format!("unknown severity `{other}`")),
        };
        Ok(Self { op, level })
    }
}

impl<'de> Deserialize<'de> for SeverityMatch {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        s.parse().map_err(serde::de::Error::custom)
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Match {
    #[serde(default)]
    pub class: Option<EventClass>,
    #[serde(default)]
    pub severity: Option<SeverityMatch>,
    #[serde(default)]
    pub host: Option<String>,
    #[serde(default)]
    pub source: Option<String>,
}

impl Match {
    #[must_use]
    pub fn matches(&self, event: &Event) -> bool {
        if let Some(c) = self.class
            && c != event.class
        {
            return false;
        }
        if let Some(s) = &self.severity
            && !s.matches(event.severity)
        {
            return false;
        }
        if let Some(h) = &self.host
            && event.host.as_deref() != Some(h.as_str())
        {
            return false;
        }
        if let Some(src) = &self.source
            && event.source != *src
        {
            return false;
        }
        true
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct Route {
    #[serde(rename = "match", default)]
    pub matcher: Match,
    pub send: Vec<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct RoutingConfig {
    #[serde(default)]
    pub route: Vec<Route>,
    #[serde(default)]
    pub default: Vec<String>,
}

impl RoutingConfig {
    #[cfg(feature = "config")]
    pub fn from_toml(s: &str) -> Result<Self, toml::de::Error> {
        #[derive(Deserialize)]
        struct Outer {
            #[serde(default)]
            notify: RoutingConfig,
        }
        let outer: Outer = toml::from_str(s)?;
        Ok(outer.notify)
    }

    #[must_use]
    pub fn targets(&self, event: &Event) -> Vec<String> {
        let mut hit = false;
        let mut out: Vec<String> = Vec::new();
        for r in self.route.iter().filter(|r| r.matcher.matches(event)) {
            hit = true;
            for name in &r.send {
                if !out.contains(name) {
                    out.push(name.clone());
                }
            }
        }
        if hit { out } else { self.default.clone() }
    }
}

#[derive(Debug)]
pub struct EmitOutcome {
    pub backend: String,
    pub result: Result<MessageRef, BackendError>,
}

pub struct Dispatcher {
    backends: Vec<Box<dyn Backend>>,
    routing: Option<RoutingConfig>,
}

impl std::fmt::Debug for Dispatcher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let names: Vec<&str> = self.backends.iter().map(|b| b.name()).collect();
        f.debug_struct("Dispatcher")
            .field("backends", &names)
            .field("routing", &self.routing)
            .finish()
    }
}

impl Dispatcher {
    #[must_use]
    pub fn new() -> Self {
        Self {
            backends: Vec::new(),
            routing: None,
        }
    }

    #[must_use]
    pub fn with_backend(mut self, backend: Box<dyn Backend>) -> Self {
        self.backends.push(backend);
        self
    }

    #[must_use]
    pub fn with_routing(mut self, routing: RoutingConfig) -> Self {
        self.routing = Some(routing);
        self
    }

    pub fn register(&mut self, backend: Box<dyn Backend>) {
        self.backends.push(backend);
    }

    pub fn set_routing(&mut self, routing: RoutingConfig) {
        self.routing = Some(routing);
    }

    pub async fn emit(&self, event: &Event) -> Vec<EmitOutcome> {
        let selected: Vec<&Box<dyn Backend>> = self.routing.as_ref().map_or_else(
            || self.backends.iter().collect(),
            |cfg| {
                let targets = cfg.targets(event);
                targets
                    .iter()
                    .filter_map(|name| self.backends.iter().find(|b| b.name() == name))
                    .collect()
            },
        );
        let mut out = Vec::with_capacity(selected.len());
        for b in selected {
            out.push(EmitOutcome {
                backend: b.name().to_owned(),
                result: b.emit(event).await,
            });
        }
        out
    }
}

impl Default for Dispatcher {
    fn default() -> Self {
        Self::new()
    }
}

use std::sync::{Arc, LazyLock, RwLock};

static GLOBAL: LazyLock<RwLock<GlobalState>> =
    LazyLock::new(|| RwLock::new(GlobalState::default()));

#[derive(Default)]
struct GlobalState {
    backends: Vec<Arc<dyn Backend>>,
    routing: Option<RoutingConfig>,
}

pub fn register_backend(backend: Arc<dyn Backend>) {
    let mut g = GLOBAL
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let name = backend.name().to_owned();
    if let Some(slot) = g.backends.iter_mut().find(|b| b.name() == name) {
        *slot = backend;
    } else {
        g.backends.push(backend);
    }
}

pub fn set_routing(routing: Option<RoutingConfig>) {
    let mut g = GLOBAL
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    g.routing = routing;
}

pub fn registered_backend_names() -> Vec<String> {
    let g = GLOBAL
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    g.backends.iter().map(|b| b.name().to_owned()).collect()
}

pub async fn emit(event: &Event) -> Vec<EmitOutcome> {
    let selected = {
        let g = GLOBAL
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let chosen: Vec<Arc<dyn Backend>> = g.routing.as_ref().map_or_else(
            || g.backends.clone(),
            |cfg| {
                let targets = cfg.targets(event);
                targets
                    .iter()
                    .filter_map(|name| g.backends.iter().find(|b| b.name() == name).cloned())
                    .collect()
            },
        );
        drop(g);
        chosen
    };
    let mut out = Vec::with_capacity(selected.len());
    for b in selected {
        out.push(EmitOutcome {
            backend: b.name().to_owned(),
            result: b.emit(event).await,
        });
    }
    out
}

pub fn deregister_backend(name: &str) -> bool {
    let mut g = GLOBAL
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let before = g.backends.len();
    g.backends.retain(|b| b.name() != name);
    before != g.backends.len()
}

pub type InvokeThunk = Arc<
    dyn Fn(
            &str,
            String,
            Option<utils::invocation_scope::BackendCall>,
        ) -> Result<String, BackendError>
        + Send
        + Sync
        + 'static,
>;

pub fn register_from_def(name: String, invoke: InvokeThunk) -> Result<(), BackendError> {
    register_backend(Arc::new(NotifyProxy { name, invoke }));
    Ok(())
}

struct NotifyProxy {
    name: String,
    invoke: InvokeThunk,
}

#[orca_async]
impl Backend for NotifyProxy {
    fn name(&self) -> &str {
        &self.name
    }

    async fn emit(&self, event: &Event) -> Result<MessageRef, BackendError> {
        let args_json = serde_json::to_string(event)
            .map_err(|e| BackendError::Transport(format!("encode `emit` args: {e}")))?;
        let invoke = Arc::clone(&self.invoke);
        let call = utils::invocation_scope::capture("notifications", &self.name);
        let out = tokio::task::spawn_blocking(move || invoke("emit", args_json, call))
            .await
            .map_err(|e| BackendError::Transport(format!("`emit` proxy task failed: {e}")))??;
        serde_json::from_str(&out)
            .map_err(|e| BackendError::Transport(format!("decode `emit` result: {e}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    struct RecordingBackend {
        name: String,
        captured: Mutex<Vec<Event>>,
    }

    #[orca_async]
    impl Backend for RecordingBackend {
        fn name(&self) -> &str {
            &self.name
        }
        async fn emit(&self, event: &Event) -> Result<MessageRef, BackendError> {
            self.captured
                .lock()
                .expect("mutex poisoned")
                .push(event.clone());
            Ok(MessageRef::new(&self.name, "msg-1"))
        }
    }

    struct Forward(Arc<RecordingBackend>);
    #[orca_async]
    impl Backend for Forward {
        fn name(&self) -> &str {
            self.0.name()
        }
        async fn emit(&self, e: &Event) -> Result<MessageRef, BackendError> {
            self.0.emit(e).await
        }
    }

    struct FailBackend;
    #[orca_async]
    impl Backend for FailBackend {
        fn name(&self) -> &'static str {
            "fail"
        }
        async fn emit(&self, _: &Event) -> Result<MessageRef, BackendError> {
            Err(BackendError::Transport("simulated".into()))
        }
    }

    #[tokio::test]
    async fn dispatcher_fans_out_to_all_backends_in_order() {
        let a = Arc::new(RecordingBackend {
            name: "a".into(),
            captured: Mutex::new(Vec::new()),
        });
        let b = Arc::new(RecordingBackend {
            name: "b".into(),
            captured: Mutex::new(Vec::new()),
        });
        let d = Dispatcher::new()
            .with_backend(Box::new(Forward(Arc::clone(&a))))
            .with_backend(Box::new(Forward(Arc::clone(&b))));

        let evt = Event::new(EventClass::Alert, Severity::Warn, "t", "test");
        let outcomes = d.emit(&evt).await;

        assert_eq!(outcomes.len(), 2);
        assert_eq!(outcomes[0].backend, "a");
        assert_eq!(outcomes[1].backend, "b");
        assert_eq!(a.captured.lock().expect("mutex poisoned").len(), 1);
        assert_eq!(b.captured.lock().expect("mutex poisoned").len(), 1);
    }

    #[tokio::test]
    async fn dispatcher_continues_past_failing_backend() {
        let good = Arc::new(RecordingBackend {
            name: "good".into(),
            captured: Mutex::new(Vec::new()),
        });
        let d = Dispatcher::new()
            .with_backend(Box::new(FailBackend))
            .with_backend(Box::new(Forward(Arc::clone(&good))));

        let evt = Event::new(EventClass::Alert, Severity::Info, "t", "test");
        let outcomes = d.emit(&evt).await;
        assert_eq!(outcomes.len(), 2);
        assert!(outcomes[0].result.is_err());
        assert!(outcomes[1].result.is_ok());
        assert_eq!(good.captured.lock().expect("mutex poisoned").len(), 1);
    }

    fn make_disp_with_recorders(names: &[&str]) -> (Dispatcher, Vec<Arc<RecordingBackend>>) {
        let mut d = Dispatcher::new();
        let mut arcs = Vec::new();
        for n in names {
            let r = Arc::new(RecordingBackend {
                name: (*n).to_owned(),
                captured: Mutex::new(Vec::new()),
            });
            d.register(Box::new(Forward(Arc::clone(&r))));
            arcs.push(r);
        }
        (d, arcs)
    }

    #[test]
    fn severity_match_parses_operators() {
        let m: SeverityMatch = ">=Warn".parse().expect("parses");
        assert_eq!(m.op, SeverityOp::Gte);
        assert_eq!(m.level, Severity::Warn);
        assert!(m.matches(Severity::Error));
        assert!(!m.matches(Severity::Info));

        let m: SeverityMatch = "==Critical".parse().expect("parses");
        assert_eq!(m.op, SeverityOp::Eq);
        assert!(m.matches(Severity::Critical));
        assert!(!m.matches(Severity::Error));

        let m: SeverityMatch = "Info".parse().expect("bare = Eq");
        assert_eq!(m.op, SeverityOp::Eq);
        assert!(m.matches(Severity::Info));

        assert!("nope".parse::<SeverityMatch>().is_err());
    }

    #[test]
    #[cfg(feature = "config")]
    fn routing_targets_selects_matching_routes_and_dedupes() {
        let cfg = RoutingConfig::from_toml(
            r#"
[[notify.route]]
match = { class = "drift", severity = ">=Warn" }
send  = ["ntfy-alerts", "slack-ops"]

[[notify.route]]
match = { host = "charlie" }
send  = ["ntfy-alerts", "email"]

[notify]
default = ["ntfy-default"]
"#,
        )
        .expect("parses");

        let drift_warn =
            Event::new(EventClass::Drift, Severity::Warn, "t", "src").with_host("charlie");
        let t = cfg.targets(&drift_warn);
        assert_eq!(t, vec!["ntfy-alerts", "slack-ops", "email"]);

        let info = Event::new(EventClass::Heartbeat, Severity::Info, "t", "src");
        assert_eq!(cfg.targets(&info), vec!["ntfy-default"]);
    }

    #[tokio::test]
    #[cfg(feature = "config")]
    async fn dispatcher_with_routing_only_hits_matched_backends() {
        let (mut d, arcs) = make_disp_with_recorders(&["ntfy-alerts", "slack-ops", "ntfy-default"]);
        d.set_routing(
            RoutingConfig::from_toml(
                r#"
[[notify.route]]
match = { class = "alert" }
send  = ["slack-ops"]

[notify]
default = ["ntfy-default"]
"#,
            )
            .expect("parses"),
        );

        let alert = Event::new(EventClass::Alert, Severity::Warn, "t", "src");
        let outcomes = d.emit(&alert).await;
        assert_eq!(outcomes.len(), 1);
        assert_eq!(outcomes[0].backend, "slack-ops");
        assert_eq!(arcs[0].captured.lock().expect("mutex").len(), 0);
        assert_eq!(arcs[1].captured.lock().expect("mutex").len(), 1);
        assert_eq!(arcs[2].captured.lock().expect("mutex").len(), 0);

        let hb = Event::new(EventClass::Heartbeat, Severity::Info, "t", "src");
        let outcomes = d.emit(&hb).await;
        assert_eq!(outcomes.len(), 1);
        assert_eq!(outcomes[0].backend, "ntfy-default");
    }

    #[tokio::test]
    async fn dispatcher_skips_unknown_backend_names() {
        let (mut d, arcs) = make_disp_with_recorders(&["a"]);
        d.set_routing(RoutingConfig {
            route: vec![Route {
                matcher: Match::default(),
                send: vec!["a".into(), "ghost".into()],
            }],
            default: vec![],
        });
        let evt = Event::new(EventClass::Alert, Severity::Info, "t", "src");
        let outcomes = d.emit(&evt).await;
        assert_eq!(outcomes.len(), 1);
        assert_eq!(outcomes[0].backend, "a");
        assert_eq!(arcs[0].captured.lock().expect("mutex").len(), 1);
    }

    #[test]
    fn severity_orders_lowest_to_highest() {
        assert!(Severity::Info < Severity::Warn);
        assert!(Severity::Warn < Severity::Error);
        assert!(Severity::Error < Severity::Critical);
    }
}
