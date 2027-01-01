use std::sync::OnceLock;

use tokio::sync::broadcast;

pub const MERGED: &str = "*";

const WRITE_NOTIFY_CAPACITY: usize = 256;

fn write_notify_sender() -> &'static broadcast::Sender<&'static str> {
    static SENDER: OnceLock<broadcast::Sender<&'static str>> = OnceLock::new();
    SENDER.get_or_init(|| {
        let (tx, _rx) = broadcast::channel(WRITE_NOTIFY_CAPACITY);
        tx
    })
}

pub fn notify_write(entity: &'static str) {
    announce(entity);
}

pub(crate) fn announce(entity: &'static str) {
    crate::held::written(entity, entity == MERGED);
    drop(write_notify_sender().send(entity));
}

#[must_use]
pub fn subscribe() -> broadcast::Receiver<&'static str> {
    write_notify_sender().subscribe()
}

#[derive(Debug)]
struct ReplicatedChanges {
    entities: &'static [&'static str],
    rx: broadcast::Receiver<&'static str>,
}

impl contract::resource::ChangeFeed for ReplicatedChanges {
    fn next(&mut self) -> utils::BoxFuture<'_, contract::resource::ChangeSignal> {
        use contract::resource::ChangeSignal;
        use tokio::sync::broadcast::error::RecvError;
        Box::pin(async move {
            loop {
                match self.rx.recv().await {
                    Ok(entity) if entity == MERGED || self.entities.contains(&entity) => {
                        return ChangeSignal::Changed;
                    }
                    Ok(_) => {}
                    Err(RecvError::Lagged(_)) => return ChangeSignal::Lagged,
                    Err(RecvError::Closed) => return ChangeSignal::Closed,
                }
            }
        })
    }
}

#[must_use]
pub fn changes(entities: &'static [&'static str]) -> Box<dyn contract::resource::ChangeFeed> {
    Box::new(ReplicatedChanges {
        entities,
        rx: subscribe(),
    })
}
