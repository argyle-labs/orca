//! Typed remount policy for managed network mounts.
//!
//! A mount's remount behaviour used to be an opaque `remount_policy` string that
//! [`RemountAggression::from_policy`] parsed at the last moment. This module
//! replaces that with a fully-typed policy the whole engine shares: how
//! aggressively a re-election may disrupt a busy mount ([`RemountAggression`]),
//! whether and how to fail (back) between ordered sources ([`Failover`]), which
//! transport-liveness probe a source election uses ([`SourceProbe`]), and how a
//! coordinated drain releases a source ([`Drain`]).
//!
//! It lives in the `storage` domain (the dependency leaf both `system` and the
//! backend plugins reach through `plugin_toolkit::storage`) so the policy shape
//! and [`RemountAggression`] have a single home, imported rather than
//! re-declared. All plain serde + `JsonSchema` so it crosses the plugin boundary
//! and persists as one typed column.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(
    description = "How aggressively a re-election is allowed to disrupt an *actively-held* mount when failing (back) to the elected source.\n\nRemounting under live container I/O can interrupt Plex/Jellyfin mid-stream, so the aggressiveness is a policy, and the default is [`Safe`](Self::Safe)."
)]
pub enum RemountAggression {
    #[default]
    #[schemars(
        description = "Never disturb a busy mount. If the elected source differs from the live one and the mount is busy, re-render and log a *pending* failback; the swap happens on the next idle re-trigger. A not-busy mount is remounted immediately. This is the default."
    )]
    Safe,
    #[schemars(
        description = "Prefer a clean remount, but if the mount is busy escalate to a lazy force-unmount + retrigger (and, only as a clearly-logged last resort, killing holders). Opt-in per mount — it can disrupt live I/O."
    )]
    Force,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(
    description = "Which transport-liveness probe a source election runs against a candidate source. [`Auto`](Self::Auto) resolves to [`Nfs`](Self::Nfs) for NFS filesystem types (an RPC NULL that a *hung* nfsd will not answer even when TCP is up) and [`Tcp`](Self::Tcp) otherwise (a bare TCP connect)."
)]
pub enum SourceProbe {
    #[schemars(description = "A bare TCP connect to the source's transport port.")]
    Tcp,
    #[schemars(
        description = "An RPC NULL to the NFS program — returns down when TCP is up but nfsd does not answer, so election will not fail back onto a hung primary."
    )]
    Nfs,
    #[default]
    #[schemars(
        description = "Resolve per filesystem type: [`Nfs`](Self::Nfs) for `nfs*`, else [`Tcp`](Self::Tcp)."
    )]
    Auto,
}

impl SourceProbe {
    /// Resolve [`Auto`](Self::Auto) against a concrete `fstype`: NFS filesystem
    /// types (`nfs`, `nfs4`, …) get the RPC-NULL [`Nfs`](Self::Nfs) probe; every
    /// other type gets the bare-TCP [`Tcp`](Self::Tcp) probe. An explicit
    /// [`Tcp`](Self::Tcp)/[`Nfs`](Self::Nfs) is returned unchanged.
    #[must_use]
    pub fn resolve(self, fstype: &str) -> Self {
        match self {
            Self::Auto => {
                if fstype.starts_with("nfs") {
                    Self::Nfs
                } else {
                    Self::Tcp
                }
            }
            other @ (Self::Tcp | Self::Nfs) => other,
        }
    }
}

const fn default_true() -> bool {
    true
}

const fn default_confirm_ticks() -> u32 {
    2
}

// Persisted snake_case in the mesh-replicated `mounts.remount_policy` column so
// v0.2.1-rc.11 hosts decode it instead of defaulting and re-writing it (LWW).
#[derive::camel_aliases]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, Copy)]
#[serde(rename_all = "snake_case")]
#[schemars(description = "Fail-over / fail-back policy between a mount's ordered sources.")]
pub struct Failover {
    #[serde(default = "default_true")]
    #[schemars(
        description = "Whether ordered-source fail-over is performed at all. When `false` the mount stays pinned to its primary source and is never re-elected."
    )]
    pub enabled: bool,
    #[serde(default = "default_true")]
    #[schemars(
        description = "Whether to fail *back* to a higher-priority source once it is live again (index 0 = primary wins the next election). When `false`, a mount that degraded to a secondary stays there until it too fails."
    )]
    pub return_to_primary: bool,
    #[serde(default = "default_confirm_ticks")]
    #[schemars(
        description = "Consecutive confirming ticks a transition must persist before it is acted on — the blip filter that rides out a briefly-slow server."
    )]
    pub confirm_ticks: u32,
    #[serde(default)]
    #[schemars(description = "Which transport-liveness probe the election uses.")]
    pub probe: SourceProbe,
}

impl Default for Failover {
    fn default() -> Self {
        Self {
            enabled: true,
            return_to_primary: true,
            confirm_ticks: default_confirm_ticks(),
            probe: SourceProbe::default(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(description = "How a coordinated drain releases every client placement of a source.")]
pub enum DrainMode {
    #[default]
    #[schemars(description = "`umount -l` (lazy): detach the mount, letting in-flight I/O finish.")]
    Lazy,
    #[schemars(
        description = "`umount -l -f` (lazy + force): detach even under a wedged/held handle."
    )]
    Force,
}

const fn default_settle_secs() -> u32 {
    15
}

// Persisted snake_case alongside [`Failover`]; see there.
#[derive::camel_aliases]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, Copy)]
#[serde(rename_all = "snake_case")]
#[schemars(
    description = "Drain policy — how a source is released from every client before a coordinated operation (a source reboot) that will take it offline."
)]
pub struct Drain {
    #[serde(default = "default_true")]
    #[schemars(description = "Whether a coordinated drain is performed at all.")]
    pub enabled: bool,
    #[serde(default)]
    #[schemars(description = "Lazy vs lazy-force unmount.")]
    pub mode: DrainMode,
    #[serde(default = "default_settle_secs")]
    #[schemars(
        description = "Seconds to wait after the lazy unmount before the forced one, letting in-flight I/O settle."
    )]
    pub settle_secs: u32,
}

impl Default for Drain {
    fn default() -> Self {
        Self {
            enabled: true,
            mode: DrainMode::default(),
            settle_secs: default_settle_secs(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case", default)]
#[schemars(
    description = "The typed per-mount remount policy — the whole engine's behaviour axis in one serde object, replacing the opaque `remount_policy` string."
)]
pub struct RemountPolicy {
    #[schemars(description = "How aggressively a re-election may disrupt a busy mount.")]
    pub aggression: RemountAggression,
    #[schemars(description = "Ordered-source fail-over / fail-back policy.")]
    pub failover: Failover,
    #[schemars(description = "Coordinated-drain policy.")]
    pub drain: Drain,
}

impl RemountPolicy {
    /// Parse a persisted policy from an optional JSON string column, falling back
    /// to [`RemountPolicy::default`] on `None` or a malformed value. The seam a
    /// legacy TEXT `remount_policy` column (the retiring `managed_mounts` table)
    /// is read through so the engine always works with the typed policy even
    /// where the on-disk column is still a string.
    pub fn from_json_opt(s: Option<&str>) -> Self {
        s.map(str::trim)
            .filter(|s| !s.is_empty())
            .and_then(|s| serde_json::from_str(s).ok())
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn from_json_opt_defaults_on_none_or_garbage() {
        assert_eq!(RemountPolicy::from_json_opt(None), RemountPolicy::default());
        assert_eq!(
            RemountPolicy::from_json_opt(Some("   ")),
            RemountPolicy::default()
        );
        assert_eq!(
            RemountPolicy::from_json_opt(Some("not json")),
            RemountPolicy::default()
        );
        let p = RemountPolicy::from_json_opt(Some(r#"{"aggression":"force"}"#));
        assert_eq!(p.aggression, RemountAggression::Force);
    }

    #[test]
    fn default_policy_has_safe_aggression_and_enabled_failover() {
        let p = RemountPolicy::default();
        assert_eq!(p.aggression, RemountAggression::Safe);
        assert!(p.failover.enabled);
        assert!(p.failover.return_to_primary);
        assert_eq!(p.failover.confirm_ticks, 2);
        assert_eq!(p.failover.probe, SourceProbe::Auto);
        assert!(p.drain.enabled);
        assert_eq!(p.drain.mode, DrainMode::Lazy);
        assert_eq!(p.drain.settle_secs, 15);
    }

    fn non_default_policy() -> RemountPolicy {
        RemountPolicy {
            aggression: RemountAggression::Force,
            failover: Failover {
                enabled: true,
                return_to_primary: false,
                confirm_ticks: 7,
                probe: SourceProbe::Nfs,
            },
            drain: Drain {
                enabled: true,
                mode: DrainMode::Force,
                settle_secs: 42,
            },
        }
    }

    #[test]
    fn a_policy_persisted_in_snake_case_keeps_its_non_default_values() {
        // Every field is `default`, so a key mismatch silently decodes to the
        // defaults rather than failing.
        let p = RemountPolicy::from_json_opt(Some(
            r#"{"aggression":"force","failover":{"enabled":true,"return_to_primary":false,"confirm_ticks":7,"probe":"nfs"},"drain":{"enabled":true,"mode":"force","settle_secs":42}}"#,
        ));
        assert_eq!(p, non_default_policy());
    }

    #[test]
    fn a_policy_written_in_camel_case_keeps_its_non_default_values() {
        let p = RemountPolicy::from_json_opt(Some(
            r#"{"aggression":"force","failover":{"enabled":true,"returnToPrimary":false,"confirmTicks":7,"probe":"nfs"},"drain":{"enabled":true,"mode":"force","settleSecs":42}}"#,
        ));
        assert_eq!(p, non_default_policy());
    }

    #[test]
    fn policy_serializes_snake_case_and_round_trips() {
        let p = non_default_policy();
        let written = serde_json::to_string(&p).unwrap();
        assert!(written.contains("\"return_to_primary\":false"), "{written}");
        assert!(written.contains("\"confirm_ticks\":7"), "{written}");
        assert!(written.contains("\"settle_secs\":42"), "{written}");
        assert!(!written.contains("returnToPrimary"), "{written}");
        assert!(!written.contains("confirmTicks"), "{written}");
        assert!(!written.contains("settleSecs"), "{written}");
        assert_eq!(RemountPolicy::from_json_opt(Some(&written)), p);
    }

    #[test]
    fn failover_and_drain_serialize_snake_case_standalone() {
        let p = non_default_policy();
        let f = serde_json::to_value(p.failover).unwrap();
        assert_eq!(f["return_to_primary"], false);
        assert_eq!(f["confirm_ticks"], 7);
        let d = serde_json::to_value(p.drain).unwrap();
        assert_eq!(d["settle_secs"], 42);
    }

    #[test]
    fn empty_object_deserializes_to_defaults() {
        let p: RemountPolicy = serde_json::from_str("{}").unwrap();
        assert_eq!(p, RemountPolicy::default());
    }

    #[test]
    fn policy_round_trips_through_serde() {
        let p = RemountPolicy {
            aggression: RemountAggression::Force,
            failover: Failover {
                enabled: false,
                return_to_primary: false,
                confirm_ticks: 5,
                probe: SourceProbe::Nfs,
            },
            drain: Drain {
                enabled: true,
                mode: DrainMode::Force,
                settle_secs: 30,
            },
        };
        let s = serde_json::to_string(&p).unwrap();
        assert_eq!(serde_json::from_str::<RemountPolicy>(&s).unwrap(), p);
    }

    #[test]
    fn partial_object_fills_missing_with_defaults() {
        // Only aggression set; failover/drain default in, and inside failover
        // only probe set with the rest defaulted.
        let p: RemountPolicy =
            serde_json::from_str(r#"{"aggression":"force","failover":{"probe":"tcp"}}"#).unwrap();
        assert_eq!(p.aggression, RemountAggression::Force);
        assert_eq!(p.failover.probe, SourceProbe::Tcp);
        assert!(p.failover.enabled); // defaulted
        assert_eq!(p.failover.confirm_ticks, 2); // defaulted
        assert_eq!(p.drain, Drain::default());
    }

    #[test]
    fn source_probe_auto_resolves_nfs_for_nfs_fstypes_else_tcp() {
        assert_eq!(SourceProbe::Auto.resolve("nfs"), SourceProbe::Nfs);
        assert_eq!(SourceProbe::Auto.resolve("nfs4"), SourceProbe::Nfs);
        assert_eq!(SourceProbe::Auto.resolve("cifs"), SourceProbe::Tcp);
        assert_eq!(SourceProbe::Auto.resolve("smbfs"), SourceProbe::Tcp);
        // An explicit choice is never re-resolved.
        assert_eq!(SourceProbe::Tcp.resolve("nfs4"), SourceProbe::Tcp);
        assert_eq!(SourceProbe::Nfs.resolve("cifs"), SourceProbe::Nfs);
    }
}
