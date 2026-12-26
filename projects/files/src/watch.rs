use anyhow::{Context, Result};
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use std::path::{Path, PathBuf};
use thiserror::Error;
use tokio::sync::mpsc;

#[derive(Debug, Error)]
pub enum WatchError {
    #[error("notify: {0}")]
    Notify(#[from] notify::Error),
}

/// One change event reported by [`watch`]. Coalesces notify's many event
/// kinds into a small enum so callers don't have to match on platform-
/// specific subtleties.
#[derive(Debug, Clone)]
pub struct WatchEvent {
    pub kind: WatchEventKind,
    pub paths: Vec<PathBuf>,
}

#[derive(Debug)]
pub enum WatchUpdate {
    Event(WatchEvent),
    Failed(WatchError),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WatchEventKind {
    Created,
    Modified,
    Removed,
    Renamed,
    Other,
}

#[must_use]
fn to_watch_event(ev: Event) -> WatchEvent {
    let kind = match ev.kind {
        EventKind::Create(_) => WatchEventKind::Created,
        EventKind::Modify(notify::event::ModifyKind::Name(_)) => WatchEventKind::Renamed,
        EventKind::Modify(_) => WatchEventKind::Modified,
        EventKind::Remove(_) => WatchEventKind::Removed,
        EventKind::Any | EventKind::Access(_) | EventKind::Other => WatchEventKind::Other,
    };
    WatchEvent {
        kind,
        paths: ev.paths,
    }
}

fn to_watch_update(res: notify::Result<Event>) -> WatchUpdate {
    match res {
        Ok(ev) => WatchUpdate::Event(to_watch_event(ev)),
        Err(e) => WatchUpdate::Failed(e.into()),
    }
}

fn forward_dropping_events_on_overflow(tx: &mpsc::Sender<WatchUpdate>, update: WatchUpdate) {
    if let Err(mpsc::error::TrySendError::Full(WatchUpdate::Failed(e))) = tx.try_send(update) {
        tx.blocking_send(WatchUpdate::Failed(e)).ok();
    }
}

pub fn watch(
    path: &Path,
    recursive: bool,
    buffer: usize,
) -> Result<(RecommendedWatcher, mpsc::Receiver<WatchUpdate>), WatchError> {
    let (tx, rx) = mpsc::channel(buffer.max(1));
    let mut w = notify::recommended_watcher(move |res: notify::Result<Event>| {
        forward_dropping_events_on_overflow(&tx, to_watch_update(res));
    })?;
    let mode = if recursive {
        RecursiveMode::Recursive
    } else {
        RecursiveMode::NonRecursive
    };
    w.watch(path, mode)?;
    Ok((w, rx))
}

/// Convenience: same as [`watch`] but returns an `anyhow::Result` and
/// re-uses anyhow context for the path string.
pub fn watch_anyhow(
    path: &Path,
    recursive: bool,
    buffer: usize,
) -> Result<(RecommendedWatcher, mpsc::Receiver<WatchUpdate>)> {
    watch(path, recursive, buffer).with_context(|| format!("watch {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use notify::event::{
        AccessKind, CreateKind, DataChange, MetadataKind, ModifyKind, RemoveKind, RenameMode,
    };
    use std::time::Duration;
    use tempfile::tempdir;

    fn mapped(kind: EventKind) -> WatchEvent {
        to_watch_event(Event::new(kind).add_path(PathBuf::from("/w/a.txt")))
    }

    #[test]
    fn create_maps_to_created_and_keeps_the_path() {
        let ev = mapped(EventKind::Create(CreateKind::File));
        assert_eq!(ev.kind, WatchEventKind::Created);
        assert_eq!(ev.paths, vec![PathBuf::from("/w/a.txt")]);
    }

    #[test]
    fn rename_maps_to_renamed() {
        let ev = mapped(EventKind::Modify(ModifyKind::Name(RenameMode::Any)));
        assert_eq!(ev.kind, WatchEventKind::Renamed);
    }

    #[test]
    fn data_change_maps_to_modified() {
        let ev = mapped(EventKind::Modify(ModifyKind::Data(DataChange::Any)));
        assert_eq!(ev.kind, WatchEventKind::Modified);
    }

    #[test]
    fn remove_maps_to_removed() {
        let ev = mapped(EventKind::Remove(RemoveKind::File));
        assert_eq!(ev.kind, WatchEventKind::Removed);
    }

    #[test]
    fn access_maps_to_other() {
        let ev = mapped(EventKind::Access(AccessKind::Any));
        assert_eq!(ev.kind, WatchEventKind::Other);
    }

    #[test]
    fn any_maps_to_other() {
        assert_eq!(mapped(EventKind::Any).kind, WatchEventKind::Other);
    }

    #[test]
    fn other_maps_to_other() {
        assert_eq!(mapped(EventKind::Other).kind, WatchEventKind::Other);
    }

    #[test]
    fn metadata_change_maps_to_modified() {
        let ev = mapped(EventKind::Modify(ModifyKind::Metadata(MetadataKind::Any)));
        assert_eq!(ev.kind, WatchEventKind::Modified);
    }

    #[test]
    fn failure_is_delivered_when_the_channel_is_full() {
        let (tx, mut rx) = mpsc::channel(1);
        forward_dropping_events_on_overflow(&tx, WatchUpdate::Event(mapped(EventKind::Any)));
        let sender = std::thread::spawn(move || {
            forward_dropping_events_on_overflow(
                &tx,
                WatchUpdate::Failed(notify::Error::generic("full").into()),
            );
        });
        assert!(matches!(rx.blocking_recv(), Some(WatchUpdate::Event(_))));
        assert!(matches!(rx.blocking_recv(), Some(WatchUpdate::Failed(_))));
        sender.join().unwrap();
    }

    #[test]
    fn event_is_dropped_when_the_channel_is_full() {
        let (tx, mut rx) = mpsc::channel(1);
        forward_dropping_events_on_overflow(&tx, WatchUpdate::Event(mapped(EventKind::Any)));
        forward_dropping_events_on_overflow(&tx, WatchUpdate::Event(mapped(EventKind::Other)));
        drop(tx);
        assert!(matches!(rx.blocking_recv(), Some(WatchUpdate::Event(_))));
        assert!(rx.blocking_recv().is_none());
    }

    #[test]
    fn notify_error_surfaces_as_watch_error() {
        let WatchUpdate::Failed(err) = to_watch_update(Err(notify::Error::generic("boom"))) else {
            panic!("expected Failed");
        };
        assert!(
            matches!(
                err,
                WatchError::Notify(notify::Error {
                    kind: notify::ErrorKind::Generic(ref m),
                    ..
                }) if m == "boom"
            ),
            "{err}"
        );
    }

    async fn create_files_until_observed(
        root: &Path,
        rx: &mut mpsc::Receiver<WatchUpdate>,
    ) -> Option<WatchUpdate> {
        for attempt in 0_u32.. {
            std::fs::write(root.join(format!("{attempt}.txt")), "hi").unwrap();
            if let Ok(ev) = tokio::time::timeout(Duration::from_millis(200), rx.recv()).await {
                return ev;
            }
        }
        None
    }

    #[tokio::test]
    async fn watch_emits_create_event() {
        let dir = tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let (_w, mut rx) = watch_anyhow(&root, true, 16).unwrap();
        let update = tokio::time::timeout(
            Duration::from_mins(1),
            create_files_until_observed(&root, &mut rx),
        )
        .await
        .expect("watcher produced no update within a minute")
        .expect("channel closed");
        let ev = match update {
            WatchUpdate::Event(ev) => ev,
            WatchUpdate::Failed(e) => panic!("watcher failed: {e}"),
        };
        assert!(
            matches!(ev.kind, WatchEventKind::Created | WatchEventKind::Modified),
            "got {:?}",
            ev.kind
        );
        assert!(
            ev.paths.iter().any(|p| p.starts_with(&root)),
            "{:?}",
            ev.paths
        );
    }
}
