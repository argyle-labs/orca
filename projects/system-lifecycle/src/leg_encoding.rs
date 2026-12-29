use std::future::Future;

use anyhow::Result;
use mesh::fleet_targets::Target;
use system::fleet::{HealedVia, LegacyPins};
use system::update::AssetDigest;
use system::update_state::is_dev_build;
use system_plugins::plugin_fetch::{Prereleases, Unsigned};
use system_plugins::plugin_manager::{PluginUpdate, PluginUpdateArgs};

use crate::commands::{SystemUpdate, SystemUpdateArgs, SystemUpdateResult};
use crate::fleet_update::dispatch_at;
use crate::target_roll::at_or_past;

pub const EXECUTE_REMOVED_IN: &str = "0.2.15";
pub const DIGEST_FIELDS_ADDED_IN: &str = "0.2.9-rc.13";

const ARGS_INVALID_CODE: &str = "args.invalid";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LegEncoding {
    Current,
    ExecuteSwitch,
    Minimal,
}

impl LegEncoding {
    #[must_use]
    pub fn for_version(version: &str) -> Self {
        let version = version.trim();
        if is_dev_build(version)
            || !is_release_version(version)
            || at_or_past(version, EXECUTE_REMOVED_IN)
        {
            Self::Current
        } else if at_or_past(version, DIGEST_FIELDS_ADDED_IN) {
            Self::ExecuteSwitch
        } else {
            Self::Minimal
        }
    }

    pub async fn of(t: &Target, ctx: &contract::ToolCtx) -> Self {
        if t.is_local || db::reachability::is_asleep(&t.peer_id) {
            return Self::Current;
        }
        let mut probe_ctx = ctx.clone();
        probe_ctx.set_dry_run(true);
        Self::from_probe(probe_system(t, &probe_ctx).await)
    }

    fn from_probe(probe: Result<SystemUpdateResult>) -> Self {
        match probe {
            Ok(SystemUpdateResult::Update(out)) => Self::for_version(&out.current_version),
            Ok(_) | Err(_) => Self::Current,
        }
    }

    const fn fallback(self) -> Option<Self> {
        match self {
            Self::Current => Some(Self::ExecuteSwitch),
            Self::ExecuteSwitch => Some(Self::Minimal),
            Self::Minimal => None,
        }
    }

    fn carries_digest_fields(self) -> bool {
        self != Self::Minimal
    }
}

fn is_release_version(version: &str) -> bool {
    let version = version.trim_start_matches('v');
    let core = version.split_once('-').map_or(version, |(core, _)| core);
    core.split('.')
        .map(str::parse::<u64>)
        .collect::<Result<Vec<_>, _>>()
        .is_ok_and(|parts| parts.len() == 3)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LegRoute {
    pub encoding: LegEncoding,
    pub legacy_pins: LegacyPins,
}

impl LegRoute {
    pub async fn probe(t: &Target, legacy_pins: LegacyPins, ctx: &contract::ToolCtx) -> Self {
        Self {
            encoding: LegEncoding::of(t, ctx).await,
            legacy_pins,
        }
    }
}

#[derive::orca_struct(serialize_only, no_schema, verbatim, no_clone)]
pub struct SystemLeg {
    self_only: bool,
    #[orca(skip_if_none)]
    dry_run_leg: Option<bool>,
    #[orca(skip_if_none)]
    execute: Option<bool>,
    #[orca(skip_if_none)]
    version: Option<String>,
    #[orca(skip_if = "Vec::is_empty")]
    expected_digests: Vec<AssetDigest>,
}

#[derive::orca_struct(serialize_only, no_schema, no_clone)]
pub struct PluginLegWire {
    name: String,
    execute: bool,
    #[orca(skip_if_none)]
    version: Option<String>,
    #[orca(skip_if_none)]
    prereleases: Option<Prereleases>,
    #[orca(skip_if_none)]
    unsigned: Option<Unsigned>,
    #[orca(skip_if = "Vec::is_empty")]
    expected_digests: Vec<AssetDigest>,
}

pub trait EncodedLeg: Sized + Send {
    type Tool: contract::OrcaTool<Args = Self>;
    type Wire: serde::Serialize + Send;

    fn encode(&self, encoding: LegEncoding, apply: bool) -> Self::Wire;

    fn pinned_digests(&self) -> &[AssetDigest];
}

impl EncodedLeg for SystemUpdateArgs {
    type Tool = SystemUpdate;
    type Wire = SystemLeg;

    fn encode(&self, encoding: LegEncoding, apply: bool) -> SystemLeg {
        let current = encoding == LegEncoding::Current;
        SystemLeg {
            self_only: self.self_only,
            dry_run_leg: (current && self.dry_run_leg).then_some(true),
            execute: (!current).then_some(apply),
            version: self.version.clone(),
            expected_digests: digests_for(encoding, &self.expected_digests),
        }
    }

    fn pinned_digests(&self) -> &[AssetDigest] {
        &self.expected_digests
    }
}

impl EncodedLeg for PluginUpdateArgs {
    type Tool = PluginUpdate;
    type Wire = PluginLegWire;

    fn encode(&self, encoding: LegEncoding, apply: bool) -> PluginLegWire {
        let fields = encoding.carries_digest_fields();
        PluginLegWire {
            name: self.name.clone(),
            execute: apply,
            version: self.version.clone(),
            prereleases: fields.then_some(self.prereleases),
            unsigned: fields.then_some(self.unsigned),
            expected_digests: digests_for(encoding, &self.expected_digests),
        }
    }

    fn pinned_digests(&self) -> &[AssetDigest] {
        &self.expected_digests
    }
}

fn digests_for(encoding: LegEncoding, digests: &[AssetDigest]) -> Vec<AssetDigest> {
    if encoding.carries_digest_fields() {
        digests.to_vec()
    } else {
        Vec::new()
    }
}

#[must_use]
pub fn rejects_unknown_args(err: &anyhow::Error) -> bool {
    err.chain()
        .filter_map(|c| c.downcast_ref::<contract::OrcaError>())
        .any(|oe| {
            oe.kind == contract::ErrorKind::Invalid && oe.code.as_deref() == Some(ARGS_INVALID_CODE)
        })
}

#[derive(Debug)]
pub struct Healed<T> {
    pub out: T,
    pub via: Option<HealedVia>,
}

type LegOutput<A> = <<A as EncodedLeg>::Tool as contract::OrcaToolDef>::Output;

enum Leg<A: EncodedLeg> {
    Typed(A),
    Wire(A::Wire),
}

struct Step<W> {
    via: Option<HealedVia>,
    leg: Result<W>,
}

fn legacy_step<A: EncodedLeg>(
    t: &Target,
    args: &A,
    encoding: LegEncoding,
    route: LegRoute,
    apply: bool,
) -> Step<Leg<A>> {
    let pinless = args.pinned_digests().is_empty();
    let unpinned = !encoding.carries_digest_fields() && !pinless;
    let leg = if apply && unpinned && route.legacy_pins == LegacyPins::Require {
        Err(anyhow::anyhow!(
            "peer {} predates digest pinning; rerun with --fleet-option allow-unpinned-legacy",
            t.host
        ))
    } else {
        Ok(Leg::Wire(args.encode(encoding, apply)))
    };
    Step {
        via: Some(if pinless {
            HealedVia::LegacyNoPin
        } else if unpinned {
            HealedVia::LegacyUnpinned
        } else {
            HealedVia::LegacyPinned
        }),
        leg,
    }
}

pub async fn send_leg<A: EncodedLeg>(
    t: &Target,
    route: LegRoute,
    args: A,
    ctx: &contract::ToolCtx,
) -> Result<Healed<LegOutput<A>>> {
    let apply = !ctx.dry_run();
    let fallbacks = std::iter::successors(route.encoding.fallback(), |e| e.fallback())
        .map(|encoding| legacy_step(t, &args, encoding, route, apply))
        .collect();
    let first = if route.encoding == LegEncoding::Current {
        Step {
            via: None,
            leg: Ok(Leg::Typed(args)),
        }
    } else {
        legacy_step(t, &args, route.encoding, route, apply)
    };
    heal(first, fallbacks, |leg| send_one::<A>(t, leg, ctx)).await
}

async fn heal<T, W, F, Fut>(
    first: Step<W>,
    fallbacks: Vec<Step<W>>,
    mut send: F,
) -> Result<Healed<T>>
where
    F: FnMut(W) -> Fut,
    Fut: Future<Output = Result<T>>,
{
    let rejection = match land(first, &mut send).await {
        Err(e) if rejects_unknown_args(&e) => e,
        landed => return landed,
    };
    for step in fallbacks {
        match land(step, &mut send).await {
            Err(e) if rejects_unknown_args(&e) => {}
            landed => return landed,
        }
    }
    Err(rejection)
}

async fn land<T, W, Fut>(step: Step<W>, send: impl FnOnce(W) -> Fut) -> Result<Healed<T>>
where
    Fut: Future<Output = Result<T>>,
{
    let out = send(step.leg?).await?;
    Ok(Healed { out, via: step.via })
}

async fn send_one<A: EncodedLeg>(
    t: &Target,
    leg: Leg<A>,
    ctx: &contract::ToolCtx,
) -> Result<LegOutput<A>> {
    match leg {
        Leg::Typed(args) => dispatch_at::<A::Tool>(t, args, ctx).await,
        Leg::Wire(wire) => {
            dispatch::cli::exec_remote_encoded::<A::Tool>(&t.peer_ref, wire, ctx).await
        }
    }
}

fn probe_args() -> SystemUpdateArgs {
    SystemUpdateArgs {
        self_only: true,
        ..Default::default()
    }
}

pub async fn probe_system(t: &Target, ctx: &contract::ToolCtx) -> Result<SystemUpdateResult> {
    let probe = probe_args();
    let leg = if t.is_local {
        Leg::Typed(probe)
    } else {
        Leg::Wire(probe.encode(LegEncoding::Current, false))
    };
    send_one::<SystemUpdateArgs>(t, leg, ctx).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn peers_from_the_execute_removal_on_take_the_current_shape() {
        for v in [
            "0.2.15",
            "v0.2.15",
            "0.2.20",
            "0.3.0-rc.1",
            "0.0.0-dev+abc",
            "",
            "garbage",
            "0.2",
            "x.y.z",
        ] {
            assert_eq!(LegEncoding::for_version(v), LegEncoding::Current, "{v}");
        }
    }

    #[test]
    fn peers_between_the_digest_fields_and_the_execute_removal_take_execute() {
        for v in [DIGEST_FIELDS_ADDED_IN, "0.2.9", "0.2.14", "0.2.15-rc.9"] {
            assert_eq!(
                LegEncoding::for_version(v),
                LegEncoding::ExecuteSwitch,
                "{v}"
            );
        }
    }

    #[test]
    fn peers_before_the_digest_fields_take_the_minimal_shape() {
        for v in ["0.2.9-rc.12", "0.2.8-rc.1", "0.2.8", "0.1.0"] {
            assert_eq!(LegEncoding::for_version(v), LegEncoding::Minimal, "{v}");
        }
    }

    fn digests() -> Vec<AssetDigest> {
        vec![AssetDigest {
            asset: "orca".into(),
            sha256: "a".repeat(64),
        }]
    }

    fn keys(wire: &impl serde::Serialize) -> Vec<String> {
        let map: std::collections::BTreeMap<String, Box<serde::de::IgnoredAny>> =
            serde_json::from_str(&serde_json::to_string(wire).unwrap()).unwrap();
        map.into_keys().collect()
    }

    #[test]
    fn legacy_system_legs_carry_execute_and_never_dry_run_leg() {
        let args = SystemUpdateArgs {
            self_only: true,
            dry_run_leg: true,
            version: Some("0.2.20".into()),
            expected_digests: digests(),
            ..Default::default()
        };
        assert_eq!(
            keys(&args.encode(LegEncoding::ExecuteSwitch, true)),
            ["execute", "expected_digests", "self_only", "version"]
        );
        assert_eq!(
            keys(&args.encode(LegEncoding::Minimal, true)),
            ["execute", "self_only", "version"]
        );
    }

    #[test]
    fn minimal_plugin_legs_omit_the_later_fields() {
        let args = crate::target_roll::plugin_apply_args("caddy", "0.0.7", &digests());
        assert_eq!(
            keys(&args.encode(LegEncoding::ExecuteSwitch, true)),
            [
                "execute",
                "expectedDigests",
                "name",
                "prereleases",
                "unsigned",
                "version"
            ]
        );
        assert_eq!(
            keys(&args.encode(LegEncoding::Minimal, false)),
            ["execute", "name", "version"]
        );
    }

    #[test]
    fn only_a_typed_args_rejection_counts_as_unknown_fields() {
        let typed: anyhow::Error = contract::OrcaError::invalid("unknown field(s) `x`")
            .with_code(ARGS_INVALID_CODE)
            .into();
        assert!(rejects_unknown_args(&typed.context("peer returned error")));
        assert!(!rejects_unknown_args(&anyhow::anyhow!(
            "invalid args: unknown field(s) `x`"
        )));
        let other: anyhow::Error = contract::OrcaError::invalid("bad").into();
        assert!(!rejects_unknown_args(&other));
    }

    fn rejection() -> anyhow::Error {
        contract::OrcaError::invalid("unknown field(s) `dry_run_leg`")
            .with_code(ARGS_INVALID_CODE)
            .into()
    }

    fn step(via: HealedVia, wire: u8) -> Step<u8> {
        Step {
            via: Some(via),
            leg: Ok(wire),
        }
    }

    fn current(wire: u8) -> Step<u8> {
        Step {
            via: None,
            leg: Ok(wire),
        }
    }

    #[tokio::test]
    async fn each_rejection_steps_down_one_encoding() {
        let mut sent = Vec::new();
        let healed = heal(
            current(1),
            vec![
                step(HealedVia::LegacyPinned, 2),
                step(HealedVia::LegacyUnpinned, 3),
            ],
            |w| {
                sent.push(w);
                async move { (w >= 3).then_some(w).ok_or_else(rejection) }
            },
        )
        .await
        .unwrap();
        assert_eq!(sent, [1, 2, 3]);
        assert_eq!(
            (healed.out, healed.via),
            (3, Some(HealedVia::LegacyUnpinned))
        );
    }

    #[tokio::test]
    async fn an_execute_switch_leg_stops_after_the_minimal_step() {
        let mut sent = Vec::new();
        let err = heal(
            step(HealedVia::LegacyPinned, 2),
            vec![step(HealedVia::LegacyPinned, 3)],
            |w| {
                sent.push(w);
                async { Err::<u8, _>(rejection()) }
            },
        )
        .await
        .unwrap_err();
        assert_eq!(sent, [2, 3]);
        assert!(format!("{err:#}").contains("dry_run_leg"), "{err:#}");
    }

    #[tokio::test]
    async fn a_refused_step_is_reported_without_sending() {
        let mut sent = Vec::new();
        let err = heal(
            current(1),
            vec![Step {
                via: Some(HealedVia::LegacyUnpinned),
                leg: Err(anyhow::anyhow!("refused")),
            }],
            |w| {
                sent.push(w);
                async { Err::<u8, _>(rejection()) }
            },
        )
        .await
        .unwrap_err();
        assert_eq!(sent, [1]);
        assert_eq!(format!("{err:#}"), "refused");
    }

    #[tokio::test]
    async fn other_failures_never_retry() {
        let err = heal(
            current(1),
            vec![step(HealedVia::LegacyPinned, 2)],
            |w| async move {
                if w == 1 {
                    Err(anyhow::anyhow!("no route to host"))
                } else {
                    Ok(w)
                }
            },
        )
        .await
        .unwrap_err();
        assert!(format!("{err:#}").contains("no route"));
    }

    #[tokio::test]
    async fn a_current_leg_that_lands_is_not_healed() {
        let healed = heal(
            current(1),
            vec![step(HealedVia::LegacyPinned, 2)],
            |w| async move { Ok(w) },
        )
        .await
        .unwrap();
        assert_eq!((healed.out, healed.via), (1, None));
    }

    #[test]
    fn the_probe_carries_only_self_only() {
        assert_eq!(
            keys(&probe_args().encode(LegEncoding::Current, false)),
            ["self_only"]
        );
    }

    #[test]
    fn a_failed_or_foreign_probe_maps_to_the_current_shape() {
        assert_eq!(
            LegEncoding::from_probe(Err(anyhow::anyhow!("timed out"))),
            LegEncoding::Current
        );
        assert_eq!(
            LegEncoding::from_probe(Ok(SystemUpdateResult::Fleet(Box::default()))),
            LegEncoding::Current
        );
        let old = system::fleet::SystemUpdateOutput {
            current_version: "0.2.8".into(),
            ..Default::default()
        };
        assert_eq!(
            LegEncoding::from_probe(Ok(SystemUpdateResult::Update(Box::new(old)))),
            LegEncoding::Minimal
        );
    }

    fn peer(host: &str) -> Target {
        Target {
            host: host.into(),
            peer_ref: format!("id-{host}"),
            peer_id: format!("id-{host}"),
            is_local: false,
        }
    }

    #[test]
    fn a_minimal_apply_that_drops_digests_needs_the_opt_in() {
        let args = crate::target_roll::plugin_apply_args("caddy", "0.0.7", &digests());
        let route = |legacy_pins| LegRoute {
            encoding: LegEncoding::Minimal,
            legacy_pins,
        };
        let refused = legacy_step(
            &peer("old"),
            &args,
            LegEncoding::Minimal,
            route(LegacyPins::Require),
            true,
        );
        assert_eq!(
            refused.leg.map(|_| ()).unwrap_err().to_string(),
            "peer old predates digest pinning; rerun with --fleet-option allow-unpinned-legacy"
        );
        let allowed = legacy_step(
            &peer("old"),
            &args,
            LegEncoding::Minimal,
            route(LegacyPins::AllowUnpinned),
            true,
        );
        assert!(allowed.leg.is_ok());
        assert_eq!(allowed.via, Some(HealedVia::LegacyUnpinned));
        let preview = legacy_step(
            &peer("old"),
            &args,
            LegEncoding::Minimal,
            route(LegacyPins::Require),
            false,
        );
        assert!(preview.leg.is_ok());
        let pinned = legacy_step(
            &peer("old"),
            &args,
            LegEncoding::ExecuteSwitch,
            route(LegacyPins::Require),
            true,
        );
        assert_eq!(pinned.via, Some(HealedVia::LegacyPinned));
        assert!(pinned.leg.is_ok());
        let restore = crate::target_roll::plugin_apply_args("caddy", "0.0.6", &[]);
        for encoding in [LegEncoding::ExecuteSwitch, LegEncoding::Minimal] {
            let nopin = legacy_step(
                &peer("old"),
                &restore,
                encoding,
                route(LegacyPins::Require),
                true,
            );
            assert_eq!(nopin.via, Some(HealedVia::LegacyNoPin));
            assert!(nopin.leg.is_ok());
        }
    }

    struct MinimalPeer(std::sync::Mutex<Vec<Vec<String>>>);

    #[async_trait::async_trait]
    impl contract::RemoteExec for MinimalPeer {
        async fn exec(
            &self,
            _peer: &str,
            _tool: &str,
            args: utils::json::JsonRpcValue,
            _origin: contract::RemoteCallOrigin,
        ) -> Result<utils::json::JsonRpcValue> {
            let sent: Vec<String> = args
                .as_object()
                .map(|o| o.keys().cloned().collect())
                .unwrap_or_default();
            self.0.lock().unwrap().push(sent.clone());
            if let Some(unknown) = sent
                .iter()
                .find(|k| !["name", "execute", "version"].contains(&k.as_str()))
            {
                return Err(
                    contract::OrcaError::invalid(format!("unknown field(s) `{unknown}`"))
                        .with_code(ARGS_INVALID_CODE)
                        .into(),
                );
            }
            Ok(serde_json::to_value(
                system_plugins::plugin_manager::PluginUpdateOutput {
                    name: "caddy".into(),
                    installed_version: Some("0.0.7".into()),
                    target_version: "0.0.7".into(),
                    update_available: false,
                    executed: true,
                    note: String::new(),
                    load_error: None,
                },
            )?)
        }
    }

    async fn send_to_minimal_peer(legacy_pins: LegacyPins) -> (Result<Healed<bool>>, usize) {
        let remote = std::sync::Arc::new(MinimalPeer(std::sync::Mutex::new(Vec::new())));
        let mut ctx =
            contract::ToolCtx::new(std::sync::Arc::new(contract::config::Config::sandboxed()));
        ctx.register_service::<std::sync::Arc<dyn contract::RemoteExec>>(std::sync::Arc::<
            MinimalPeer,
        >::clone(&remote));
        let route = LegRoute {
            encoding: LegEncoding::Current,
            legacy_pins,
        };
        let args = crate::target_roll::plugin_apply_args("caddy", "0.0.7", &digests());
        let healed = send_leg(&peer("old"), route, args, &ctx)
            .await
            .map(|h| Healed {
                out: h.out.executed,
                via: h.via,
            });
        let sent = remote.0.lock().unwrap().len();
        (healed, sent)
    }

    #[tokio::test]
    async fn send_leg_walks_a_minimal_peer_down_to_the_gate() {
        let (refused, sent) = send_to_minimal_peer(LegacyPins::Require).await;
        assert_eq!(sent, 2);
        assert!(format!("{:#}", refused.unwrap_err()).contains("predates digest pinning"));
        let (allowed, sent) = send_to_minimal_peer(LegacyPins::AllowUnpinned).await;
        assert_eq!(sent, 3);
        let allowed = allowed.unwrap();
        assert_eq!(
            (allowed.out, allowed.via),
            (true, Some(HealedVia::LegacyUnpinned))
        );
    }

    #[test]
    fn args_invalid_is_raised_only_before_a_leg_executes() {
        let src = include_str!("commands.rs");
        let body = src
            .split_once("async fn system_update(")
            .expect("system_update present")
            .1;
        let body = body.split_once("\nasync fn ").expect("next fn").0;
        let executes = body
            .find("let addressed = args.id.clone();")
            .expect("execution starts at addressing");
        assert!(
            body.match_indices(ARGS_INVALID_CODE)
                .all(|(at, _)| at < executes),
            "system.update may raise `args.invalid` only while decoding, before it acts"
        );
        let plugins = include_str!("../../system-plugins/src/plugin_manager.rs");
        assert!(
            !plugins.contains(ARGS_INVALID_CODE),
            "plugin.update must leave `args.invalid` to the decode step"
        );
    }
}
