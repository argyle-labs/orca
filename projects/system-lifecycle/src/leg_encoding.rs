use std::future::Future;

use anyhow::Result;
use mesh::fleet_targets::Target;
use system::fleet::HealedVia;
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
        if version.is_empty() || is_dev_build(version) || at_or_past(version, EXECUTE_REMOVED_IN) {
            Self::Current
        } else if at_or_past(version, DIGEST_FIELDS_ADDED_IN) {
            Self::ExecuteSwitch
        } else {
            Self::Minimal
        }
    }

    pub async fn of(t: &Target, ctx: &contract::ToolCtx) -> Self {
        if t.is_local {
            return Self::Current;
        }
        let mut probe_ctx = ctx.clone();
        probe_ctx.set_dry_run(true);
        match probe_system(t, &probe_ctx).await {
            Ok(SystemUpdateResult::Update(out)) => Self::for_version(&out.current_version),
            Ok(_) | Err(_) => Self::Current,
        }
    }

    const fn fallback(self) -> Option<Self> {
        match self {
            Self::Current | Self::ExecuteSwitch => Some(Self::Minimal),
            Self::Minimal => None,
        }
    }

    fn healed_via(self) -> Option<HealedVia> {
        (self != Self::Current).then_some(HealedVia::LegacyEncoding)
    }

    fn carries_digest_fields(self) -> bool {
        self != Self::Minimal
    }
}

#[derive::orca_struct(serialize_only, no_schema, verbatim, no_clone)]
pub struct SystemLeg {
    self_only: bool,
    #[orca(skip_if_none)]
    execute: Option<bool>,
    #[orca(skip_if_none)]
    version: Option<String>,
    #[orca(skip_if = "Vec::is_empty")]
    expected_digests: Vec<AssetDigest>,
}

#[derive::orca_struct(serialize_only, no_schema, no_clone)]
pub struct PluginLeg {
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
}

impl EncodedLeg for SystemUpdateArgs {
    type Tool = SystemUpdate;
    type Wire = SystemLeg;

    fn encode(&self, encoding: LegEncoding, apply: bool) -> SystemLeg {
        SystemLeg {
            self_only: true,
            execute: Some(apply),
            version: self.version.clone(),
            expected_digests: digests_for(encoding, &self.expected_digests),
        }
    }
}

impl EncodedLeg for PluginUpdateArgs {
    type Tool = PluginUpdate;
    type Wire = PluginLeg;

    fn encode(&self, encoding: LegEncoding, apply: bool) -> PluginLeg {
        let fields = encoding.carries_digest_fields();
        PluginLeg {
            name: self.name.clone(),
            execute: apply,
            version: self.version.clone(),
            prereleases: fields.then_some(self.prereleases),
            unsigned: fields.then_some(self.unsigned),
            expected_digests: digests_for(encoding, &self.expected_digests),
        }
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

pub async fn send_leg<A: EncodedLeg>(
    t: &Target,
    encoding: LegEncoding,
    args: A,
    ctx: &contract::ToolCtx,
) -> Result<Healed<LegOutput<A>>> {
    let apply = !ctx.dry_run();
    let fallback = encoding
        .fallback()
        .map(|legacy| (legacy, args.encode(legacy, apply)));
    let first = if encoding == LegEncoding::Current {
        dispatch_at::<A::Tool>(t, args, ctx).await
    } else {
        send_wire::<A>(t, args.encode(encoding, apply), ctx).await
    };
    heal(encoding, first, fallback, |wire| {
        send_wire::<A>(t, wire, ctx)
    })
    .await
}

async fn heal<T, W, F, Fut>(
    encoding: LegEncoding,
    first: Result<T>,
    fallback: Option<(LegEncoding, W)>,
    retry: F,
) -> Result<Healed<T>>
where
    F: FnOnce(W) -> Fut,
    Fut: Future<Output = Result<T>>,
{
    let rejected = match first {
        Ok(out) => {
            return Ok(Healed {
                out,
                via: encoding.healed_via(),
            });
        }
        Err(e) => e,
    };
    match fallback.filter(|_| rejects_unknown_args(&rejected)) {
        Some((legacy, wire)) => retry(wire).await.map_or(Err(rejected), |out| {
            Ok(Healed {
                out,
                via: legacy.healed_via(),
            })
        }),
        None => Err(rejected),
    }
}

async fn send_wire<A: EncodedLeg>(
    t: &Target,
    wire: A::Wire,
    ctx: &contract::ToolCtx,
) -> Result<LegOutput<A>> {
    dispatch::cli::exec_remote_encoded::<A::Tool>(&t.peer_ref, wire, ctx).await
}

pub async fn probe_system(t: &Target, ctx: &contract::ToolCtx) -> Result<SystemUpdateResult> {
    if t.is_local {
        let probe = SystemUpdateArgs {
            self_only: true,
            ..Default::default()
        };
        return dispatch_at::<SystemUpdate>(t, probe, ctx).await;
    }
    let probe = SystemLeg {
        self_only: true,
        execute: None,
        version: None,
        expected_digests: Vec::new(),
    };
    dispatch::cli::exec_remote_encoded::<SystemUpdate>(&t.peer_ref, probe, ctx).await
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

    #[tokio::test]
    async fn a_rejected_leg_retries_once_in_the_minimal_shape() {
        let healed = heal(
            LegEncoding::Current,
            Err::<u8, _>(rejection()),
            Some((LegEncoding::Minimal, 7)),
            |w| async move { Ok(w) },
        )
        .await
        .unwrap();
        assert_eq!(healed.out, 7);
        assert_eq!(healed.via, Some(HealedVia::LegacyEncoding));
    }

    #[tokio::test]
    async fn a_failed_retry_reports_the_original_rejection() {
        let err = heal(
            LegEncoding::Current,
            Err::<u8, _>(rejection()),
            Some((LegEncoding::Minimal, 7)),
            |_| async { Err(anyhow::anyhow!("retry failed")) },
        )
        .await
        .unwrap_err();
        assert!(format!("{err:#}").contains("dry_run_leg"), "{err:#}");
    }

    #[tokio::test]
    async fn other_failures_never_retry() {
        let err = heal(
            LegEncoding::Current,
            Err::<u8, _>(anyhow::anyhow!("no route to host")),
            Some((LegEncoding::Minimal, 7)),
            |_| async { Ok(9) },
        )
        .await
        .unwrap_err();
        assert!(format!("{err:#}").contains("no route"));
    }

    #[tokio::test]
    async fn a_current_leg_that_lands_is_not_healed() {
        let healed = heal(
            LegEncoding::Current,
            Ok(1_u8),
            Some((LegEncoding::Minimal, 7)),
            |_| async { Ok(9) },
        )
        .await
        .unwrap();
        assert_eq!((healed.out, healed.via), (1, None));
    }
}
