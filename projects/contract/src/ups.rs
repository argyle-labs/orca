use std::sync::{Arc, LazyLock, PoisonError, RwLock};
use utils::json::JsonRpcValue;
use utils::op_wire::{decode_args, encode_reply, op_error, op_failed};

use anyhow::Result;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::BoxFuture;

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug)]
#[schemars(description = "Live state of one UPS, as read from a provider.")]
pub struct UpsState {
    #[schemars(
        description = "Provider that reported this UPS (registry key, e.g. `\"nut\"` / `\"unraid\"`)."
    )]
    pub provider: String,
    #[schemars(
        description = "Stable id of the UPS within its provider (e.g. the NUT `ups` name or the Unraid device id). A host with one UPS commonly uses `\"default\"`."
    )]
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Model/description string when the provider reports one.")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Battery charge percent (0–100) when reported.")]
    pub battery_charge: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Estimated battery runtime remaining, in **milliseconds**, when reported."
    )]
    pub battery_runtime_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Input line voltage when reported.")]
    pub input_voltage: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "UPS load percent (0–100) when reported.")]
    pub load_percent: Option<f64>,
    #[schemars(
        description = "Raw status flags as the provider reports them (e.g. NUT `\"OL\"`, `\"OB LB\"`)."
    )]
    pub status: String,
    #[schemars(
        description = "Running on battery (mains lost). Derived from `status` by the provider."
    )]
    pub on_battery: bool,
    #[schemars(
        description = "Battery low — shutdown is imminent. Derived from `status` by the provider."
    )]
    pub low_battery: bool,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, Default)]
#[schemars(
    description = "Power/shutdown configuration of one UPS. A superset covering both NUT (`upsmon`) and Unraid apcupsd (`configureUps`) knobs; a provider fills the fields it supports and ignores the rest."
)]
pub struct UpsConfig {
    #[schemars(description = "UPS id this config applies to (matches [`UpsState::id`]).")]
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Battery-charge percent threshold that triggers shutdown (apcupsd `BATTERYLEVEL`)."
    )]
    pub battery_level: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Runtime-remaining threshold that triggers shutdown, in **milliseconds** (apcupsd `MINUTES`, converted at the edge)."
    )]
    pub low_runtime_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Time on battery before forcing shutdown regardless of charge, in **milliseconds** (apcupsd `TIMEOUT`; `0` = disabled)."
    )]
    pub on_battery_timeout_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Cut UPS power after the OS halts, so the UPS actually powers off and re-powers when mains return (apcupsd `KILLPOWER` / NUT `killpower`)."
    )]
    pub kill_power: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "The command run to shut this host down on a critical UPS event (NUT `SHUTDOWNCMD`). Providers that manage this expose it; others leave `None`."
    )]
    pub shutdown_cmd: Option<String>,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug)]
#[schemars(description = "Result of a [`UpsProvider::config_set`].")]
pub struct UpsConfigOutcome {
    #[schemars(description = "UPS id the config was applied to.")]
    pub id: String,
    #[schemars(description = "Provider that applied it.")]
    pub provider: String,
    #[schemars(description = "Whether the change applied successfully.")]
    pub ok: bool,
    #[schemars(description = "Human-readable result (what changed, or why it couldn't be).")]
    pub message: String,
    #[serde(default)]
    #[schemars(description = "The change needs a service/host restart to take effect.")]
    pub restart_required: bool,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, Default)]
#[schemars(
    description = "Filter for a `state` / `config_get` fan-out. Empty = every provider + UPS."
)]
pub struct UpsQueryArgs {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Restrict to a single provider by registry name. `None` = all providers."
    )]
    pub provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Restrict to a single UPS id within the provider(s). `None` = all UPSes."
    )]
    pub id: Option<String>,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug)]
#[schemars(description = "Arguments to apply a UPS config, routed to the named provider.")]
pub struct UpsConfigSetArgs {
    #[schemars(description = "Provider registry name that owns the UPS.")]
    pub provider: String,
    #[schemars(description = "The configuration to apply (only set fields are changed).")]
    pub config: UpsConfig,
}

pub trait UpsProvider: Send + Sync {
    fn name(&self) -> &str;

    fn state(&self, args: UpsQueryArgs) -> BoxFuture<'_, Result<Vec<UpsState>>>;

    fn config_get(&self, args: UpsQueryArgs) -> BoxFuture<'_, Result<Vec<UpsConfig>>>;

    fn config_set(&self, config: UpsConfig) -> BoxFuture<'_, Result<UpsConfigOutcome>>;
}

static GLOBAL: LazyLock<RwLock<Vec<Arc<dyn UpsProvider>>>> =
    LazyLock::new(|| RwLock::new(Vec::new()));

pub fn register_provider(provider: Arc<dyn UpsProvider>) {
    let mut g = GLOBAL.write().unwrap_or_else(PoisonError::into_inner);
    let name = provider.name().to_owned();
    if let Some(slot) = g.iter_mut().find(|p| p.name() == name) {
        *slot = provider;
    } else {
        g.push(provider);
    }
}

pub fn providers() -> Vec<Arc<dyn UpsProvider>> {
    GLOBAL
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

pub fn deregister_provider(name: &str) -> bool {
    let mut g = GLOBAL.write().unwrap_or_else(PoisonError::into_inner);
    let before = g.len();
    g.retain(|p| p.name() != name);
    before != g.len()
}

pub async fn state(args: UpsQueryArgs) -> Vec<UpsState> {
    let mut out = Vec::new();
    for p in providers() {
        if let Some(want) = &args.provider
            && p.name() != want
        {
            continue;
        }
        if let Ok(mut s) = p.state(args.clone()).await {
            out.append(&mut s);
        }
    }
    out
}

pub async fn config_get(args: UpsQueryArgs) -> Vec<UpsConfig> {
    let mut out = Vec::new();
    for p in providers() {
        if let Some(want) = &args.provider
            && p.name() != want
        {
            continue;
        }
        if let Ok(mut c) = p.config_get(args.clone()).await {
            out.append(&mut c);
        }
    }
    out
}

pub async fn config_set(args: UpsConfigSetArgs) -> Result<UpsConfigOutcome> {
    let provider = providers()
        .into_iter()
        .find(|p| p.name() == args.provider)
        .ok_or_else(|| anyhow::anyhow!("no ups provider named '{}'", args.provider))?;
    provider.config_set(args.config).await
}

#[cfg(feature = "in-process")]
pub type InvokeThunk = Arc<
    dyn Fn(
            &str,
            JsonRpcValue,
            Option<crate::invocation_scope::BackendCall>,
        ) -> std::result::Result<JsonRpcValue, JsonRpcValue>
        + Send
        + Sync
        + 'static,
>;

pub const STATE_OP: &str = "state";
pub const CONFIG_GET_OP: &str = "config_get";
pub const CONFIG_SET_OP: &str = "config_set";

pub async fn dispatch_op(
    provider: &dyn UpsProvider,
    op: &str,
    args: JsonRpcValue,
) -> std::result::Result<JsonRpcValue, JsonRpcValue> {
    match op {
        STATE_OP => {
            let out = provider
                .state(decode_args(op, args)?)
                .await
                .map_err(op_failed)?;
            encode_reply(&out)
        }
        CONFIG_GET_OP => {
            let out = provider
                .config_get(decode_args(op, args)?)
                .await
                .map_err(op_failed)?;
            encode_reply(&out)
        }
        CONFIG_SET_OP => {
            let out = provider
                .config_set(decode_args(op, args)?)
                .await
                .map_err(op_failed)?;
            encode_reply(&out)
        }
        other => Err(op_error(format!("unknown ups op: {other}"))),
    }
}

#[cfg(feature = "in-process")]
pub fn register_from_def(name: String, invoke: InvokeThunk) -> Result<()> {
    register_provider(Arc::new(UpsProxy { name, invoke }));
    Ok(())
}

#[cfg(feature = "in-process")]
struct UpsProxy {
    name: String,
    invoke: InvokeThunk,
}

#[cfg(feature = "in-process")]
impl UpsProxy {
    fn call<T: for<'de> Deserialize<'de>>(
        &self,
        op: &'static str,
        args: JsonRpcValue,
    ) -> BoxFuture<'_, Result<T>> {
        let invoke = Arc::clone(&self.invoke);
        let name = self.name.clone();
        Box::pin(async move {
            let call = crate::invocation_scope::capture("ups", &name);
            let out = tokio::task::spawn_blocking(move || invoke(op, args, call))
                .await
                .map_err(|e| anyhow::anyhow!("ups '{name}' {op} task panicked: {e}"))?
                .map_err(|e| {
                    anyhow::anyhow!(
                        "ups '{name}' {op} failed: {}",
                        crate::render_invoke_error(&e)
                    )
                })?;
            serde_json::from_value(out)
                .map_err(|e| anyhow::anyhow!("ups '{name}' {op} returned invalid JSON: {e}"))
        })
    }
}

#[cfg(feature = "in-process")]
impl UpsProvider for UpsProxy {
    fn name(&self) -> &str {
        &self.name
    }

    fn state(&self, args: UpsQueryArgs) -> BoxFuture<'_, Result<Vec<UpsState>>> {
        let args = serde_json::to_value(&args).unwrap_or_else(|_| serde_json::json!({}));
        self.call(STATE_OP, args)
    }

    fn config_get(&self, args: UpsQueryArgs) -> BoxFuture<'_, Result<Vec<UpsConfig>>> {
        let args = serde_json::to_value(&args).unwrap_or_else(|_| serde_json::json!({}));
        self.call(CONFIG_GET_OP, args)
    }

    fn config_set(&self, config: UpsConfig) -> BoxFuture<'_, Result<UpsConfigOutcome>> {
        let args = serde_json::to_value(&config).unwrap_or_else(|_| serde_json::json!({}));
        self.call(CONFIG_SET_OP, args)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FakeUps {
        name: String,
    }

    impl UpsProvider for FakeUps {
        fn name(&self) -> &str {
            &self.name
        }
        fn state(&self, _args: UpsQueryArgs) -> BoxFuture<'_, Result<Vec<UpsState>>> {
            let provider = self.name.clone();
            Box::pin(async move {
                Ok(vec![UpsState {
                    provider,
                    id: "default".into(),
                    model: None,
                    battery_charge: Some(100.0),
                    battery_runtime_ms: Some(1_800_000),
                    input_voltage: Some(120.0),
                    load_percent: Some(12.0),
                    status: "OL".into(),
                    on_battery: false,
                    low_battery: false,
                }])
            })
        }
        fn config_get(&self, _args: UpsQueryArgs) -> BoxFuture<'_, Result<Vec<UpsConfig>>> {
            Box::pin(async move {
                Ok(vec![UpsConfig {
                    id: "default".into(),
                    kill_power: Some(true),
                    ..Default::default()
                }])
            })
        }
        fn config_set(&self, config: UpsConfig) -> BoxFuture<'_, Result<UpsConfigOutcome>> {
            let provider = self.name.clone();
            Box::pin(async move {
                Ok(UpsConfigOutcome {
                    id: config.id,
                    provider,
                    ok: true,
                    message: "applied".into(),
                    restart_required: false,
                })
            })
        }
    }

    #[tokio::test]
    async fn fan_out_and_route() {
        register_provider(Arc::new(FakeUps {
            name: "ups-test".into(),
        }));
        let s = state(UpsQueryArgs {
            provider: Some("ups-test".into()),
            id: None,
        })
        .await;
        assert!(s.iter().any(|u| u.provider == "ups-test" && !u.on_battery));

        let out = config_set(UpsConfigSetArgs {
            provider: "ups-test".into(),
            config: UpsConfig {
                id: "default".into(),
                kill_power: Some(true),
                ..Default::default()
            },
        })
        .await
        .expect("routes");
        assert!(out.ok);
        assert!(deregister_provider("ups-test"));
    }

    #[tokio::test]
    async fn config_set_unknown_provider_errors() {
        assert!(
            config_set(UpsConfigSetArgs {
                provider: "nope".into(),
                config: UpsConfig::default(),
            })
            .await
            .is_err()
        );
    }
}
