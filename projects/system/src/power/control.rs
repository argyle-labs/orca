//! `system.power`: sleep, wake, shut down or reboot a system by id.

use std::net::Ipv4Addr;
use std::time::{Duration, Instant};

use anyhow::Result;
use derive::orca_tool;
use futures::future::BoxFuture;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::lifecycle::{self, Lifecycle, LifecycleReport};
use super::magic_packet::{self, LocalNet, WakeSent};
use super::provider::PowerProvider;
use crate::mesh::power_state::{self, AnnounceResult, WakeTarget};

const FORWARD_TIMEOUT: Duration = Duration::from_secs(60);
const RELAY_TIMEOUT: Duration = Duration::from_secs(10);
const PROBE_TIMEOUT: Duration = Duration::from_secs(5);
const WAKE_WAIT: Duration = Duration::from_secs(180);
const WAKE_POLL: Duration = Duration::from_secs(3);
const ROUTE_TABLE: &str = "/proc/net/route";

#[derive(
    clap::ValueEnum, Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Eq,
)]
#[serde(rename_all = "camelCase")]
pub enum PowerAction {
    Sleep,
    Wake,
    Shutdown,
    Reboot,
}

impl PowerAction {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Sleep => "sleep",
            Self::Wake => "wake",
            Self::Shutdown => "shutdown",
            Self::Reboot => "reboot",
        }
    }

    /// The logind polkit action the daemon's user must be allowed.
    pub fn polkit_action(self) -> Option<&'static str> {
        match self {
            Self::Sleep => Some("org.freedesktop.login1.suspend"),
            Self::Shutdown => Some("org.freedesktop.login1.power-off"),
            Self::Reboot => Some("org.freedesktop.login1.reboot"),
            Self::Wake => None,
        }
    }
}

/// D-Bus errors logind returns when polkit says no to a non-interactive call.
pub fn polkit_denied(dbus_error: &str) -> bool {
    matches!(
        dbus_error,
        "org.freedesktop.DBus.Error.AccessDenied"
            | "org.freedesktop.DBus.Error.InteractiveAuthorizationRequired"
            | "org.freedesktop.PolicyKit1.Error.NotAuthorized"
    )
}

pub fn polkit_refusal(action: PowerAction) -> contract::OrcaError {
    let polkit = action.polkit_action().unwrap_or_default();
    contract::OrcaError::unavailable(format!(
        "logind refused to {}: polkit does not allow the orca service user `{polkit}`. \
         Add a polkit rule allowing it in {} (`orca identity privilege repair` writes it).",
        action.as_str(),
        super::grants::POLKIT_RULE_PATH,
    ))
    .with_code("power.polkit_denied")
}

pub fn unsupported(action: PowerAction) -> contract::OrcaError {
    contract::OrcaError::unavailable(format!(
        "{} is not supported on {} without root",
        action.as_str(),
        std::env::consts::OS
    ))
    .with_code("power.unsupported")
}

fn self_refusal(action: PowerAction) -> contract::OrcaError {
    contract::OrcaError::invalid(format!(
        "refusing to {} the system running this call; pass --self to mean it",
        action.as_str()
    ))
    .with_code("power.self")
}

fn gateway_refusal(id: &str) -> contract::OrcaError {
    contract::OrcaError::conflict(format!(
        "system {id} is the network gateway; orca does not change its power state"
    ))
    .with_code("power.gateway")
}

/// The IPv4 default gateway from `/proc/net/route`, whose addresses are
/// little-endian hex.
pub fn parse_default_gateway(route_table: &str) -> Option<Ipv4Addr> {
    route_table.lines().skip(1).find_map(|line| {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.get(1) != Some(&"00000000") {
            return None;
        }
        let gw = u32::from_str_radix(cols.get(2)?, 16).ok()?;
        (gw != 0).then(|| Ipv4Addr::from(gw.to_le_bytes()))
    })
}

fn default_gateway() -> Option<Ipv4Addr> {
    parse_default_gateway(&std::fs::read_to_string(ROUTE_TABLE).ok()?)
}

pub fn is_gateway(addresses: &[Ipv4Addr], gateway: Option<Ipv4Addr>) -> bool {
    gateway.is_some_and(|gw| addresses.contains(&gw))
}

fn parse_v4(addresses: &[String]) -> Vec<Ipv4Addr> {
    addresses.iter().filter_map(|a| a.parse().ok()).collect()
}

fn known_lan_v4(id: &str) -> Vec<String> {
    db::pool::with_pooled_or_open(|conn| {
        Ok(db::host_addressing::list_peer_addresses(conn, id)?
            .into_iter()
            .filter(|r| r.kind == crate::mesh::dialer::LAN_V4)
            .map(|r| r.value)
            .collect())
    })
    .unwrap_or_default()
}

pub fn shares_lan(target_lan_v4: &[String], local: &[LocalNet]) -> bool {
    parse_v4(target_lan_v4)
        .iter()
        .any(|ip| local.iter().any(|n| n.contains(*ip)))
}

#[derive(clap::Args, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PowerArgs {
    /// The system to act on.
    #[arg(long)]
    pub id: crate::system_id::SystemId,
    #[arg(long, value_enum)]
    pub action: PowerAction,
    /// Allow sleeping or shutting down the system running this call.
    #[arg(long = "self")]
    #[serde(default, rename = "self")]
    pub allow_self: bool,
    /// Wake only: send the magic packet from this system, which must share a
    /// network with the target, and return once it is sent.
    #[arg(long)]
    #[serde(default)]
    pub from_here: bool,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct WakeReport {
    /// The system that sent the magic packet.
    pub sent_from: String,
    #[serde(flatten)]
    pub sent: WakeSent,
    /// Whether the target answered before the wait ran out; absent when this
    /// call only sent the packet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub awake: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waited_secs: Option<u64>,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct PowerOutput {
    pub id: String,
    pub action: PowerAction,
    /// Members told this system is going to sleep.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub announced_to: Vec<AnnounceResult>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wake: Option<WakeReport>,
}

pub trait Clock: Send + Sync {
    fn now(&self) -> Instant;
    fn sleep(&self, d: Duration) -> BoxFuture<'_, ()>;
}

struct TokioClock;

impl Clock for TokioClock {
    fn now(&self) -> Instant {
        Instant::now()
    }
    fn sleep(&self, d: Duration) -> BoxFuture<'_, ()> {
        Box::pin(tokio::time::sleep(d))
    }
}

pub trait AwakeProbe: Send + Sync {
    fn awake<'a>(&'a self, id: &'a str) -> BoxFuture<'a, bool>;
}

struct HealthProbe;

impl AwakeProbe for HealthProbe {
    fn awake<'a>(&'a self, id: &'a str) -> BoxFuture<'a, bool> {
        Box::pin(async move {
            if utils::reachability::is_asleep(id) {
                return false;
            }
            let probe =
                crate::mesh::exec_peer(id, "system.health", serde_json::json!({ "id": id }));
            matches!(tokio::time::timeout(PROBE_TIMEOUT, probe).await, Ok(Ok(_)))
        })
    }
}

/// Polls until `id` answers or `wait` runs out. Returns whether it answered
/// and how long that took.
pub async fn confirm_awake(
    id: &str,
    probe: &dyn AwakeProbe,
    clock: &dyn Clock,
    wait: Duration,
    every: Duration,
) -> (bool, Duration) {
    let start = clock.now();
    loop {
        if probe.awake(id).await {
            return (true, clock.now() - start);
        }
        let waited = clock.now() - start;
        if waited >= wait {
            return (false, waited);
        }
        clock.sleep(every.min(wait - waited)).await;
    }
}

/// Run `action` on this system. Sleeping or shutting down the system that took
/// the call needs `allow_self`; the gateway is never touched.
pub async fn act_here(
    provider: &dyn PowerProvider,
    action: PowerAction,
    allow_self: bool,
    own: &[Ipv4Addr],
    gateway: Option<Ipv4Addr>,
) -> Result<Vec<AnnounceResult>> {
    if matches!(action, PowerAction::Sleep | PowerAction::Shutdown) && !allow_self {
        return Err(self_refusal(action).into());
    }
    if is_gateway(own, gateway) {
        return Err(
            gateway_refusal(crate::host_identity::try_machine_id().unwrap_or("this")).into(),
        );
    }
    match action {
        PowerAction::Sleep => super::go_to_sleep(provider).await,
        PowerAction::Shutdown => provider.power_off().await.map(|()| Vec::new()),
        PowerAction::Reboot => provider.reboot().await.map(|()| Vec::new()),
        PowerAction::Wake => anyhow::bail!("this system is already awake"),
    }
}

fn now_unix() -> i64 {
    utils::time::now().unix_seconds()
}

async fn wake(args: &PowerArgs, id: &str, ctx: &contract::ToolCtx) -> Result<WakeReport> {
    let known = db::pool::with_pooled_or_open(db::mesh::list_peers)?
        .into_iter()
        .any(|p| p.peer_id == id && p.departed_at.is_none());
    anyhow::ensure!(known, "no system with id {id} in this mesh");
    let target = power_state::last_known_wake_target(id)?.ok_or_else(|| {
        anyhow::anyhow!(
            "no MAC is known for {id}; orca learns it from the system's facts while it is up"
        )
    })?;
    if is_gateway(&parse_v4(&target.lan_v4), default_gateway()) {
        return Err(gateway_refusal(id).into());
    }
    let local = magic_packet::local_nets();
    let mut report = if shares_lan(&target.lan_v4, &local) {
        WakeReport {
            sent_from: crate::host_identity::machine_id().to_string(),
            sent: send_here(target, local).await?,
            awake: None,
            waited_secs: None,
        }
    } else if args.from_here {
        anyhow::bail!("this system shares no network with {id}; a magic packet cannot reach it");
    } else {
        relay(id, ctx).await?
    };
    if args.from_here {
        return Ok(report);
    }
    lifecycle::record_peer(
        id,
        LifecycleReport {
            state: Lifecycle::Waking,
            since: now_unix(),
        },
    )?;
    let (awake, waited) = confirm_awake(id, &HealthProbe, &TokioClock, WAKE_WAIT, WAKE_POLL).await;
    if awake {
        lifecycle::record_peer(
            id,
            LifecycleReport {
                state: Lifecycle::Running,
                since: now_unix(),
            },
        )?;
    }
    report.awake = Some(awake);
    report.waited_secs = Some(waited.as_secs());
    Ok(report)
}

async fn send_here(target: WakeTarget, local: Vec<LocalNet>) -> Result<WakeSent> {
    tokio::task::spawn_blocking(move || {
        magic_packet::send_wake(&target, &local, &magic_packet::UdpBroadcast)
    })
    .await?
}

/// Ask each reachable member in turn to send the packet; only one on the
/// target's LAN accepts.
async fn relay(id: &str, ctx: &contract::ToolCtx) -> Result<WakeReport> {
    let svc = ctx.service::<std::sync::Arc<dyn contract::RemoteExec>>()?;
    let mut refused = Vec::new();
    for peer in svc.peers().await? {
        if peer.is_local
            || peer.id.eq_ignore_ascii_case(id)
            || utils::reachability::is_asleep(&peer.id)
        {
            continue;
        }
        let args = PowerArgs {
            id: id.parse::<utils::id::Id>()?.into(),
            action: PowerAction::Wake,
            allow_self: false,
            from_here: true,
        };
        let sent = tokio::time::timeout(
            RELAY_TIMEOUT,
            dispatch::cli::exec_remote::<SystemPower>(&peer.id, args, ctx),
        )
        .await;
        match sent {
            Ok(Ok(PowerOutput {
                wake: Some(report), ..
            })) => return Ok(report),
            Ok(Ok(_)) => refused.push(format!("{}: sent nothing", peer.name)),
            Ok(Err(e)) => refused.push(format!("{}: {e:#}", peer.name)),
            Err(_) => refused.push(format!("{}: timed out", peer.name)),
        }
    }
    anyhow::bail!(
        "no reachable member could send a magic packet to {id}'s network ({})",
        refused.join("; ")
    )
}

async fn forward(args: PowerArgs, id: &str, ctx: &contract::ToolCtx) -> Result<PowerOutput> {
    if is_gateway(&parse_v4(&known_lan_v4(id)), default_gateway()) {
        return Err(gateway_refusal(id).into());
    }
    let action = args.action;
    let args = PowerArgs {
        allow_self: true,
        ..args
    };
    match tokio::time::timeout(
        FORWARD_TIMEOUT,
        dispatch::cli::exec_remote::<SystemPower>(id, args, ctx),
    )
    .await
    {
        Ok(result) => result,
        Err(_) => anyhow::bail!(
            "{} on {id} did not answer within {}s; it may have gone down before replying",
            action.as_str(),
            FORWARD_TIMEOUT.as_secs()
        ),
    }
}

async fn run(args: PowerArgs, ctx: &contract::ToolCtx) -> Result<PowerOutput> {
    let id = args.id.to_string();
    let here = id.eq_ignore_ascii_case(crate::host_identity::machine_id());
    let action = args.action;
    if action == PowerAction::Wake {
        anyhow::ensure!(!here, "{id} is this system; it is already awake");
        return Ok(PowerOutput {
            wake: Some(wake(&args, &id, ctx).await?),
            id,
            action,
            announced_to: Vec::new(),
        });
    }
    if !here {
        return forward(args, &id, ctx).await;
    }
    let provider = super::provider::provider().ok_or_else(|| unsupported(action))?;
    let own: Vec<Ipv4Addr> = magic_packet::local_nets().iter().map(|n| n.ip).collect();
    let announced_to = act_here(
        provider.as_ref(),
        action,
        args.allow_self,
        &own,
        default_gateway(),
    )
    .await?;
    Ok(PowerOutput {
        id,
        action,
        announced_to,
        wake: None,
    })
}

fn actor(ctx: &contract::ToolCtx) -> String {
    ctx.verified_caller()
        .cloned()
        .or_else(|| ctx.caller())
        .map(|c| c.username)
        .unwrap_or_else(|| "unknown".to_string())
}

/// [MUTATES STATE] Sleep, wake, shut down or reboot a system by id. orca routes
/// the call to that system, which asks logind as the orca user; a wake is a
/// magic packet from a member on the target's network, then a bounded wait
/// for the target to answer. Sleeping or shutting down the system that takes
/// the call needs `--self`; the network gateway is always refused.
#[orca_tool(
    domain = "system",
    verb = "power",
    role = "admin",
    execute_gated = true,
    risk = "high"
)]
async fn system_power(args: PowerArgs, ctx: &contract::ToolCtx) -> Result<PowerOutput> {
    let id = args.id.to_string();
    let action = args.action;
    let outcome = run(args, ctx).await;
    tracing::info!(
        target: "audit",
        caller = %actor(ctx),
        system = %id,
        action = action.as_str(),
        ok = outcome.is_ok(),
        "system power"
    );
    outcome
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::super::fake::FakePower;
    use super::*;

    #[test]
    fn the_default_route_names_the_gateway() {
        let table = "Iface\tDestination\tGateway \tFlags\n\
                     eth0\t0000000A\t00000000\t0001\n\
                     eth0\t00000000\t0100000A\t0003\n";
        assert_eq!(
            parse_default_gateway(table),
            Some(Ipv4Addr::new(10, 0, 0, 1))
        );
        assert_eq!(parse_default_gateway("Iface\tDestination\tGateway\n"), None);
    }

    #[test]
    fn a_system_holding_the_gateway_address_is_the_gateway() {
        let gw = Some(Ipv4Addr::new(10, 0, 0, 1));
        assert!(is_gateway(&[Ipv4Addr::new(10, 0, 0, 1)], gw));
        assert!(!is_gateway(&[Ipv4Addr::new(10, 0, 0, 2)], gw));
        assert!(!is_gateway(&[Ipv4Addr::new(10, 0, 0, 1)], None));
    }

    fn rt() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
    }

    fn with_db<T>(f: impl FnOnce() -> T) -> T {
        let dir = tempfile::tempdir().unwrap();
        db::with_thread_db_path(&dir.path().join("power.db"), f)
    }

    #[test]
    fn sleeping_or_shutting_down_this_system_needs_self() {
        let power = FakePower::default();
        for action in [PowerAction::Sleep, PowerAction::Shutdown] {
            let err = rt()
                .block_on(act_here(&power, action, false, &[], None))
                .unwrap_err();
            let err = err.downcast::<contract::OrcaError>().unwrap();
            assert_eq!(err.code.as_deref(), Some("power.self"));
        }
        assert_eq!(*power.suspended.lock().unwrap(), 0);
        assert_eq!(*power.powered_off.lock().unwrap(), 0);
    }

    #[test]
    fn self_powers_off_and_reboot_needs_no_flag() {
        let power = FakePower::default();
        rt().block_on(act_here(&power, PowerAction::Shutdown, true, &[], None))
            .unwrap();
        rt().block_on(act_here(&power, PowerAction::Reboot, false, &[], None))
            .unwrap();
        assert_eq!(*power.powered_off.lock().unwrap(), 1);
        assert_eq!(*power.rebooted.lock().unwrap(), 1);
    }

    #[test]
    fn the_gateway_is_refused_even_with_self() {
        let power = FakePower::default();
        let gw = Ipv4Addr::new(10, 0, 0, 1);
        for action in [
            PowerAction::Sleep,
            PowerAction::Shutdown,
            PowerAction::Reboot,
        ] {
            let err = rt()
                .block_on(act_here(&power, action, true, &[gw], Some(gw)))
                .unwrap_err();
            let err = err.downcast::<contract::OrcaError>().unwrap();
            assert_eq!(err.code.as_deref(), Some("power.gateway"));
        }
        assert_eq!(*power.powered_off.lock().unwrap(), 0);
        assert_eq!(*power.rebooted.lock().unwrap(), 0);
    }

    #[test]
    fn sleep_announces_then_suspends() {
        with_db(|| {
            let power = FakePower::default();
            rt().block_on(act_here(&power, PowerAction::Sleep, true, &[], None))
                .unwrap();
            assert_eq!(*power.suspended.lock().unwrap(), 1);
        });
    }

    #[test]
    fn a_polkit_refusal_names_the_missing_rule() {
        assert!(polkit_denied(
            "org.freedesktop.DBus.Error.InteractiveAuthorizationRequired"
        ));
        assert!(polkit_denied("org.freedesktop.DBus.Error.AccessDenied"));
        assert!(!polkit_denied("org.freedesktop.DBus.Error.NoReply"));
        let err = polkit_refusal(PowerAction::Shutdown);
        assert_eq!(err.code.as_deref(), Some("power.polkit_denied"));
        assert!(err.message.contains("org.freedesktop.login1.power-off"));
        assert!(err.message.contains(super::super::grants::POLKIT_RULE_PATH));
        let power = FakePower {
            refuse_power_off: true,
            ..FakePower::default()
        };
        let err = rt()
            .block_on(act_here(&power, PowerAction::Shutdown, true, &[], None))
            .unwrap_err();
        assert_eq!(
            err.downcast::<contract::OrcaError>()
                .unwrap()
                .code
                .as_deref(),
            Some("power.polkit_denied")
        );
    }

    #[test]
    fn every_polkit_action_power_needs_is_granted() {
        for action in [
            PowerAction::Sleep,
            PowerAction::Shutdown,
            PowerAction::Reboot,
        ] {
            let polkit = action.polkit_action().unwrap();
            assert!(super::super::grants::POLKIT_ACTIONS.contains(&polkit));
            let many = format!("{polkit}-multiple-sessions");
            assert!(super::super::grants::POLKIT_ACTIONS.contains(&many.as_str()));
        }
    }

    #[test]
    fn a_target_on_a_local_network_is_woken_from_here() {
        let local = [LocalNet {
            ip: Ipv4Addr::new(10, 0, 5, 5),
            netmask: Ipv4Addr::new(255, 255, 255, 0),
        }];
        assert!(shares_lan(&["10.0.5.40".into()], &local));
        assert!(!shares_lan(&["10.0.9.40".into()], &local));
        assert!(!shares_lan(&[], &local));
    }

    struct FakeClock {
        start: Instant,
        elapsed: Mutex<Duration>,
    }

    impl FakeClock {
        fn new() -> Self {
            Self {
                start: Instant::now(),
                elapsed: Mutex::new(Duration::ZERO),
            }
        }
    }

    impl Clock for FakeClock {
        fn now(&self) -> Instant {
            self.start + *self.elapsed.lock().unwrap()
        }
        fn sleep(&self, d: Duration) -> BoxFuture<'_, ()> {
            *self.elapsed.lock().unwrap() += d;
            Box::pin(async {})
        }
    }

    struct AwakeAfter {
        probes: Mutex<u32>,
        answers_on: u32,
    }

    impl AwakeProbe for AwakeAfter {
        fn awake<'a>(&'a self, _id: &'a str) -> BoxFuture<'a, bool> {
            let mut n = self.probes.lock().unwrap();
            *n += 1;
            let up = *n >= self.answers_on;
            Box::pin(async move { up })
        }
    }

    #[test]
    fn a_wake_is_confirmed_once_the_target_answers() {
        let clock = FakeClock::new();
        let probe = AwakeAfter {
            probes: Mutex::new(0),
            answers_on: 4,
        };
        let (awake, waited) = rt().block_on(confirm_awake(
            "t",
            &probe,
            &clock,
            Duration::from_secs(180),
            Duration::from_secs(3),
        ));
        assert!(awake);
        assert_eq!(waited, Duration::from_secs(9));
    }

    #[test]
    fn a_wake_that_never_answers_stops_at_the_bound() {
        let clock = FakeClock::new();
        let probe = AwakeAfter {
            probes: Mutex::new(0),
            answers_on: u32::MAX,
        };
        let (awake, waited) = rt().block_on(confirm_awake(
            "t",
            &probe,
            &clock,
            Duration::from_secs(10),
            Duration::from_secs(3),
        ));
        assert!(!awake);
        assert_eq!(waited, Duration::from_secs(10));
        assert_eq!(*probe.probes.lock().unwrap(), 5);
    }
}
