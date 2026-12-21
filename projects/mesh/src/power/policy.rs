use std::collections::HashMap;
use std::time::Duration;

use anyhow::Result;
use derive_tool::orca_tool;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use system::policy_scope::{
    LOCAL_WRITER, Scope, member_classes, scope_write_check, trusted_by_name, writer_is_admin,
};

pub const CONFIG_NOUN: &str = "system.power";

#[derive::orca_struct(args)]
#[derive(Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase", default)]
pub struct PowerConfig {
    #[arg(long)]
    #[serde(skip_serializing_if = "Option::is_none")]
    #[orca(
        description = "Suspend this system once its user and orca have both been idle this long. Absent inherits the broader scope; 0 never sleeps. Default: never."
    )]
    pub sleep_after_idle_secs: Option<u64>,
    #[arg(long, value_delimiter = ',')]
    #[serde(skip_serializing_if = "Option::is_none")]
    #[orca(
        description = "Work another member may wake this system for while it sleeps, e.g. `model`. Absent inherits the broader scope; empty wakes for nothing. Default: nothing."
    )]
    pub wake_for: Option<Vec<String>>,
    #[arg(long)]
    #[serde(skip_serializing_if = "Option::is_none")]
    #[orca(
        description = "How long this member waits for a system it woke to say it is awake. Default: 90."
    )]
    pub wake_wait_secs: Option<u64>,
    #[arg(long, value_delimiter = ',')]
    #[serde(skip_serializing_if = "Option::is_none")]
    #[orca(
        description = "Ports this system serves models on. Other members send model requests only to these. Absent inherits the broader scope. Default: none."
    )]
    pub model_ports: Option<Vec<u16>>,
}

/// Work a sleeping member can be woken for.
pub const WAKE_ACTIONS: &[&str] = &["model"];
pub const WAKE_FOR_MODEL: &str = "model";
const DEFAULT_WAKE_WAIT: Duration = Duration::from_secs(90);

impl PowerConfig {
    #[must_use]
    pub fn wake_for(&self) -> &[String] {
        self.wake_for.as_deref().unwrap_or_default()
    }

    #[must_use]
    pub fn model_ports(&self) -> &[u16] {
        self.model_ports.as_deref().unwrap_or_default()
    }

    pub fn wake_wait(&self) -> Duration {
        self.wake_wait_secs
            .map_or(DEFAULT_WAKE_WAIT, Duration::from_secs)
    }

    fn validate(&self) -> Result<()> {
        if let Some(unknown) = self
            .wake_for()
            .iter()
            .find(|a| !WAKE_ACTIONS.contains(&a.as_str()))
        {
            anyhow::bail!(
                "wakeFor `{unknown}` is not a kind of work; want one of: {}",
                WAKE_ACTIONS.join(", ")
            );
        }
        Ok(())
    }

    pub fn sleep_after_idle(&self) -> Option<Duration> {
        self.sleep_after_idle_secs
            .filter(|s| *s > 0)
            .map(Duration::from_secs)
    }
}

fn layers_for(
    stored: &HashMap<String, String>,
    local: &str,
    classes: &[String],
) -> (Vec<(String, PowerConfig)>, Vec<String>) {
    let mut scopes = vec![Scope::Fleet];
    scopes.extend(classes.iter().cloned().map(Scope::Class));
    scopes.push(Scope::Member(local.to_owned()));
    let mut layers = Vec::new();
    let mut unparseable = Vec::new();
    for token in scopes.iter().map(Scope::token) {
        let Some(raw) = stored.get(&token) else {
            continue;
        };
        match serde_json::from_str(raw) {
            Ok(cfg) => layers.push((token, cfg)),
            Err(e) => {
                tracing::warn!(error = %e, "power policy layer {token} skipped");
                unparseable.push(format!("{token}: unparseable"));
            }
        }
    }
    (layers, unparseable)
}

fn merge_layers(layers: &[(String, PowerConfig)]) -> PowerConfig {
    layers
        .iter()
        .fold(PowerConfig::default(), |acc, (_, l)| PowerConfig {
            sleep_after_idle_secs: l.sleep_after_idle_secs.or(acc.sleep_after_idle_secs),
            wake_for: l.wake_for.clone().or(acc.wake_for),
            wake_wait_secs: l.wake_wait_secs.or(acc.wake_wait_secs),
            model_ports: l.model_ports.clone().or(acc.model_ports),
        })
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ResolvedPolicy {
    pub config: PowerConfig,
    #[schemars(description = "Scopes that contributed, broadest first.")]
    pub layers: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ignored: Vec<String>,
}

pub fn resolve() -> Result<ResolvedPolicy> {
    let local = system::host_identity::try_machine_id()
        .ok_or_else(|| anyhow::anyhow!("this system has no identity yet"))?
        .to_owned();
    let classes = member_classes(files::ops::orca_home().as_deref());
    let (stored, mut ignored) = db::pool::with_pooled_or_open(|conn| {
        let rows = db::config_store::list(conn, Some(CONFIG_NOUN), None)?;
        Ok(trusted_by_name(rows, &local, |w| writer_is_admin(conn, w)))
    })?;
    let (layers, unparseable) = layers_for(&stored, &local, &classes);
    ignored.extend(unparseable);
    Ok(ResolvedPolicy {
        config: merge_layers(&layers),
        layers: layers.into_iter().map(|(n, _)| n).collect(),
        ignored,
    })
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase", default)]
#[derive(Debug)]
pub struct PowerConfigUpsertArgs {
    #[arg(long)]
    #[serde(skip_serializing_if = "Option::is_none")]
    #[orca(
        description = "`fleet`, `class:<name>` or `member:<id>`; the most specific scope wins. Defaults to this member."
    )]
    pub scope: Option<String>,
    #[command(flatten)]
    #[serde(flatten)]
    pub config: PowerConfig,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct PowerConfigUpsertOutput {
    pub scope: String,
    pub config: PowerConfig,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
}

#[orca_tool(
    domain = "system.power.config",
    verb = "upsert",
    role = "admin",
    execute_gated = true,
    description = "[MUTATES STATE] Replace the power policy at one scope. Setting `sleepAfterIdleSecs` is the opt-in to automatic sleep: once the person at the machine and orca's own work have both been idle that long, the system tells the mesh it is going and suspends. `wakeFor` lets other members wake it for the named work and is announced with every sleep."
)]
async fn system_power_config_upsert(
    args: PowerConfigUpsertArgs,
    ctx: &contract::ToolCtx,
) -> Result<PowerConfigUpsertOutput> {
    let local = system::host_identity::machine_id().to_owned();
    let scope = match args.scope.as_deref() {
        Some(s) => Scope::parse(s)?,
        None => Scope::Member(local.clone()),
    };
    let warning = scope_write_check(&scope, &local)?;
    args.config.validate()?;
    let json = serde_json::to_string(&args.config)?;
    let token = scope.token();
    let updated_by = ctx
        .verified_caller()
        .map_or_else(|| LOCAL_WRITER.to_owned(), |c| c.user_id.clone());
    db::pool::with_pooled_or_open(|conn| {
        db::config_store::set(
            conn,
            &local,
            db::config_store::RowKey {
                host_owner: &local,
                noun: CONFIG_NOUN,
                name: &token,
            },
            &json,
            &updated_by,
        )
    })?;
    Ok(PowerConfigUpsertOutput {
        scope: token,
        config: args.config,
        warning,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn secs(n: u64) -> PowerConfig {
        PowerConfig {
            sleep_after_idle_secs: Some(n),
            ..PowerConfig::default()
        }
    }

    fn stored(rows: &[(&str, &str)]) -> HashMap<String, String> {
        rows.iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect()
    }

    #[test]
    fn sleep_is_off_unless_a_scope_turns_it_on() {
        assert_eq!(merge_layers(&[]).sleep_after_idle(), None);
        assert_eq!(secs(0).sleep_after_idle(), None);
        assert_eq!(secs(1800).sleep_after_idle(), Some(Duration::from_mins(30)));
    }

    #[test]
    fn the_most_specific_scope_wins_and_absent_inherits() {
        let member = "0190a000-0000-7000-8000-000000000001";
        let rows = stored(&[
            ("fleet", r#"{"sleepAfterIdleSecs":3600}"#),
            ("class:workstation", r#"{"sleepAfterIdleSecs":1800}"#),
            (&format!("member:{member}"), r"{}"),
            ("class:ci-runner", r#"{"sleepAfterIdleSecs":60}"#),
        ]);
        let (layers, ignored) = layers_for(&rows, member, &["workstation".into()]);
        assert!(ignored.is_empty());
        let names: Vec<&str> = layers.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(
            names,
            ["fleet", "class:workstation", &format!("member:{member}")]
        );
        assert_eq!(merge_layers(&layers), secs(1800));
    }

    #[test]
    fn a_member_zero_turns_off_a_fleet_wide_sleep() {
        let member = "0190a000-0000-7000-8000-000000000002";
        let rows = stored(&[
            ("fleet", r#"{"sleepAfterIdleSecs":3600}"#),
            (&format!("member:{member}"), r#"{"sleepAfterIdleSecs":0}"#),
        ]);
        let (layers, _) = layers_for(&rows, member, &[]);
        assert_eq!(merge_layers(&layers).sleep_after_idle(), None);
    }

    #[test]
    fn wake_for_is_off_by_default_and_the_most_specific_scope_wins() {
        let member = "0190a000-0000-7000-8000-000000000004";
        assert!(merge_layers(&[]).wake_for().is_empty());
        assert_eq!(merge_layers(&[]).wake_wait(), Duration::from_secs(90));
        let rows = stored(&[
            ("fleet", r#"{"wakeFor":["model"],"wakeWaitSecs":30}"#),
            (&format!("member:{member}"), r#"{"wakeFor":[]}"#),
        ]);
        let (layers, _) = layers_for(&rows, member, &[]);
        let merged = merge_layers(&layers);
        assert!(merged.wake_for().is_empty());
        assert_eq!(merged.wake_wait(), Duration::from_secs(30));
    }

    #[test]
    fn an_unknown_wake_action_is_refused() {
        let cfg = PowerConfig {
            wake_for: Some(vec!["model".into(), "mine-crypto".into()]),
            ..PowerConfig::default()
        };
        let err = cfg.validate().unwrap_err().to_string();
        assert!(err.contains("mine-crypto"), "{err}");
    }

    #[test]
    fn an_unparseable_layer_is_skipped_and_reported() {
        let member = "0190a000-0000-7000-8000-000000000003";
        let rows = stored(&[("fleet", "not json")]);
        let (layers, ignored) = layers_for(&rows, member, &[]);
        assert!(layers.is_empty());
        assert_eq!(ignored, ["fleet: unparseable"]);
    }
}
