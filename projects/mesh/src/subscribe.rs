use std::sync::OnceLock;
use tokio::sync::broadcast;

const CAPACITY: usize = 128;

#[derive(Debug, Clone)]
pub struct HostStatusEvent {
    pub peer_id: String,
    pub snapshot_at_unix: i64,
    pub payload: String,
}

fn host_status_bus() -> &'static broadcast::Sender<HostStatusEvent> {
    static BUS: OnceLock<broadcast::Sender<HostStatusEvent>> = OnceLock::new();
    BUS.get_or_init(|| {
        let (tx, _rx) = broadcast::channel(CAPACITY);
        tx
    })
}

pub fn publish_host_status(event: HostStatusEvent) {
    publish_to(host_status_bus(), event);
}

fn publish_to<T>(sender: &broadcast::Sender<T>, event: T) -> usize {
    sender.send(event).unwrap_or(0)
}

#[must_use]
pub fn subscribe_host_status() -> broadcast::Receiver<HostStatusEvent> {
    host_status_bus().subscribe()
}

#[must_use]
pub fn host_status_subscriber_count() -> usize {
    host_status_bus().receiver_count()
}

#[derive(Debug, Clone)]
pub struct FleetUpdateEvent {
    pub payload: String,
}

#[derive(serde::Serialize, serde::Deserialize, schemars::JsonSchema, Debug, Clone)]
#[serde(tag = "type", rename_all = "camelCase")]
#[schemars(
    description = "One text frame on `/api/subscribe/fleet-update`: a fleet roll's progress as it lands."
)]
pub enum FleetUpdateFrame {
    Note {
        text: String,
    },
    System {
        system: system::fleet::FleetSystemResult,
    },
    Error {
        text: String,
    },
    #[schemars(
        description = "This subscriber fell behind and missed `dropped` frames; read `system.update.status` to catch up."
    )]
    Gap {
        dropped: u64,
    },
}

#[derive(serde::Serialize, serde::Deserialize, schemars::JsonSchema, Debug)]
#[serde(tag = "type", rename_all = "camelCase")]
#[schemars(
    description = "One text frame on `/api/subscribe/systems`, sent whenever the roster the caller may see changes."
)]
pub enum SystemsFrame {
    Roster(crate::MeshInstancesOutput),
    Error { code: String, message: String },
}

impl SystemsFrame {
    #[must_use]
    pub fn failed(error: &anyhow::Error) -> Self {
        let code = error
            .downcast_ref::<contract::OrcaError>()
            .and_then(|e| e.code.clone())
            .unwrap_or_else(|| "systems.roster_unavailable".to_owned());
        Self::Error {
            code,
            message: error.to_string(),
        }
    }
}

impl FleetUpdateEvent {
    #[must_use]
    pub fn of(frame: &FleetUpdateFrame) -> Self {
        Self {
            payload: serde_json::to_string(frame).unwrap_or_default(),
        }
    }
}

fn fleet_update_bus() -> &'static broadcast::Sender<FleetUpdateEvent> {
    static BUS: OnceLock<broadcast::Sender<FleetUpdateEvent>> = OnceLock::new();
    BUS.get_or_init(|| {
        let (tx, _rx) = broadcast::channel(CAPACITY);
        tx
    })
}

pub fn publish_fleet_update(event: FleetUpdateEvent) {
    publish_to(fleet_update_bus(), event);
}

#[must_use]
pub fn subscribe_fleet_update() -> broadcast::Receiver<FleetUpdateEvent> {
    fleet_update_bus().subscribe()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    async fn recv_for(
        rx: &mut broadcast::Receiver<HostStatusEvent>,
        want_peer: &str,
    ) -> HostStatusEvent {
        loop {
            let ev = tokio::time::timeout(Duration::from_secs(1), rx.recv())
                .await
                .expect("timed out waiting for event")
                .expect("recv ok");
            if ev.peer_id == want_peer {
                return ev;
            }
        }
    }

    #[tokio::test]
    async fn publish_never_panics_regardless_of_subscriber_count() {
        publish_host_status(HostStatusEvent {
            peer_id: "test-no-subs-peer".into(),
            snapshot_at_unix: 1,
            payload: "{}".into(),
        });
    }

    #[tokio::test]
    async fn publish_to_local_sender_returns_zero_when_no_subscribers() {
        let (tx, _) = broadcast::channel::<HostStatusEvent>(4);
        let n = publish_to(
            &tx,
            HostStatusEvent {
                peer_id: "x".into(),
                snapshot_at_unix: 0,
                payload: String::new(),
            },
        );
        assert_eq!(n, 0);
    }

    #[tokio::test]
    async fn two_subscribers_both_receive_published_event() {
        let mut rx1 = subscribe_host_status();
        let mut rx2 = subscribe_host_status();

        let n = publish_to(
            host_status_bus(),
            HostStatusEvent {
                peer_id: "test-roundtrip-peer".into(),
                snapshot_at_unix: 100,
                payload: "snap".into(),
            },
        );
        assert!(n >= 2, "expected at least the two subscribers, got {n}");

        let e1 = recv_for(&mut rx1, "test-roundtrip-peer").await;
        let e2 = recv_for(&mut rx2, "test-roundtrip-peer").await;
        assert_eq!(e1.snapshot_at_unix, 100);
        assert_eq!(e1.payload, "snap");
        assert_eq!(e2.snapshot_at_unix, 100);
    }

    #[tokio::test]
    async fn late_subscriber_does_not_see_earlier_events() {
        publish_host_status(HostStatusEvent {
            peer_id: "test-late-peer".into(),
            snapshot_at_unix: 5,
            payload: "before".into(),
        });
        let mut rx = subscribe_host_status();
        let res = tokio::time::timeout(Duration::from_millis(50), rx.recv()).await;
        if let Ok(Ok(ev)) = res {
            assert_ne!(
                ev.peer_id, "test-late-peer",
                "late subscriber should not see pre-subscription event"
            );
        }
    }

    #[tokio::test]
    async fn fleet_update_publish_never_panics_regardless_of_subscriber_count() {
        publish_fleet_update(FleetUpdateEvent {
            payload: "{}".into(),
        });
    }

    async fn recv_fleet_for(rx: &mut broadcast::Receiver<FleetUpdateEvent>, want: &str) {
        loop {
            let ev = tokio::time::timeout(Duration::from_secs(1), rx.recv())
                .await
                .expect("timed out waiting for event")
                .expect("recv ok");
            if ev.payload == want {
                return;
            }
        }
    }

    #[tokio::test]
    async fn fleet_update_two_subscribers_both_receive_published_event() {
        let mut rx1 = subscribe_fleet_update();
        let mut rx2 = subscribe_fleet_update();

        let n = publish_to(
            fleet_update_bus(),
            FleetUpdateEvent {
                payload: "test-fleet-roundtrip".into(),
            },
        );
        assert!(n >= 2, "expected at least the two subscribers, got {n}");

        recv_fleet_for(&mut rx1, "test-fleet-roundtrip").await;
        recv_fleet_for(&mut rx2, "test-fleet-roundtrip").await;
    }

    #[tokio::test]
    async fn fleet_update_late_subscriber_does_not_see_earlier_events() {
        publish_fleet_update(FleetUpdateEvent {
            payload: "test-fleet-late".into(),
        });
        let mut rx = subscribe_fleet_update();
        let res = tokio::time::timeout(Duration::from_millis(50), rx.recv()).await;
        if let Ok(Ok(ev)) = res {
            assert_ne!(
                ev.payload, "test-fleet-late",
                "late subscriber should not see pre-subscription event"
            );
        }
    }
}
