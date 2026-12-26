use std::sync::Arc;

pub const OWNER_READ_TIMEOUT_SECS: u64 = 5;

pub use contract::owner::{Answers, answers_for};

pub async fn ask_owner<T: contract::OrcaToolDef>(
    owner: &str,
    args: T::Args,
    ctx: &contract::ToolCtx,
) -> Option<T::Output> {
    let svc = ctx.service::<Arc<dyn contract::RemoteExec>>().ok()?;
    let args = serde_json::to_value(&args).ok()?;
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(OWNER_READ_TIMEOUT_SECS),
        svc.exec(
            owner,
            T::NAME,
            args,
            contract::RemoteCallOrigin {
                caller: ctx.relay_caller(),
                correlation_id: ctx.correlation_id().map(str::to_owned),
            },
        ),
    )
    .await
    .ok()?
    .ok()?;
    serde_json::from_value(result).ok()
}

pub const OWNER_MUTATION_TIMEOUT_SECS: u64 = 300;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotDone {
    NotAttempted(String),
    OutcomeUnknown(String),
}

impl std::fmt::Display for NotDone {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotAttempted(m) => write!(f, "not attempted, nothing ran: {m}"),
            Self::OutcomeUnknown(m) => write!(f, "dispatched but outcome unknown: {m}"),
        }
    }
}

impl std::error::Error for NotDone {}

pub async fn tell_owner<T: contract::OrcaToolDef>(
    owner: &str,
    args: T::Args,
    ctx: &contract::ToolCtx,
) -> Result<T::Output, NotDone> {
    let svc = ctx
        .service::<Arc<dyn contract::RemoteExec>>()
        .map_err(|e| NotDone::NotAttempted(format!("no mesh transport on this call: {e}")))?;
    let args = serde_json::to_value(&args)
        .map_err(|e| NotDone::NotAttempted(format!("could not encode args: {e}")))?;
    let sent = tokio::time::timeout(
        std::time::Duration::from_secs(OWNER_MUTATION_TIMEOUT_SECS),
        svc.exec(
            owner,
            T::NAME,
            args,
            contract::RemoteCallOrigin {
                caller: ctx.relay_caller(),
                correlation_id: ctx.correlation_id().map(str::to_owned),
            },
        ),
    )
    .await;
    let value = match sent {
        Err(_) => {
            return Err(NotDone::OutcomeUnknown(format!(
                "`{}` on `{owner}` did not answer within {OWNER_MUTATION_TIMEOUT_SECS}s; it may still be running",
                T::NAME
            )));
        }
        Ok(Err(e)) => {
            return Err(NotDone::OutcomeUnknown(format!(
                "`{}` on `{owner}` failed in transport: {e}",
                T::NAME
            )));
        }
        Ok(Ok(v)) => v,
    };
    serde_json::from_value(value).map_err(|e| {
        NotDone::OutcomeUnknown(format!(
            "`{}` on `{owner}` answered with something undecodable: {e}",
            T::NAME
        ))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mutation_failure_says_whether_anything_ran() {
        assert!(
            NotDone::NotAttempted("no transport".into())
                .to_string()
                .contains("nothing ran")
        );
        assert!(
            NotDone::OutcomeUnknown("timeout".into())
                .to_string()
                .contains("outcome unknown")
        );
    }

    #[test]
    fn this_systems_own_resource_is_answered_here() {
        assert_eq!(answers_for("kolvo", "kolvo"), Answers::Locally);
        assert_eq!(answers_for("KOLVO", "kolvo"), Answers::Locally);
        assert_eq!(answers_for(" kolvo ", "kolvo"), Answers::Locally);
    }

    #[test]
    fn another_systems_resource_is_answered_by_that_system() {
        assert_eq!(
            answers_for("harlo", "kolvo"),
            Answers::Owner("harlo".to_owned())
        );
    }

    #[test]
    fn an_unrecorded_owner_answers_here_rather_than_dialing_nowhere() {
        assert_eq!(answers_for("", "kolvo"), Answers::Locally);
        assert_eq!(answers_for("   ", "kolvo"), Answers::Locally);
    }
}
