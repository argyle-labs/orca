#![expect(
    clippy::disallowed_types,
    reason = "the action sink rewrites a dispatched tool's raw JSON output"
)]
//! Where a call's manual steps go to become pending action items. Core installs
//! one sink at startup; until then calls pass through untouched.

use std::sync::OnceLock;

use serde_json::Value;

pub trait ActionSink: Send + Sync {
    /// A call failed with manual steps: persist them and stamp `action_id`.
    fn blocked(
        &self,
        tool: &str,
        caller: Option<&contract::CallerIdentity>,
        err: &mut contract::OrcaError,
    );
    /// A call succeeded with follow-up steps under
    /// [`contract::ACTION_REQUIRED_FIELD`]: persist them and stamp `actionId`.
    fn follow_up(&self, tool: &str, caller: Option<&contract::CallerIdentity>, out: &mut Value);
}

static SINK: OnceLock<Box<dyn ActionSink>> = OnceLock::new();

pub fn set_action_sink(sink: Box<dyn ActionSink>) {
    drop(SINK.set(sink));
}

pub(crate) fn sink() -> Option<&'static dyn ActionSink> {
    SINK.get().map(AsRef::as_ref)
}

pub(crate) fn record(
    sink: &dyn ActionSink,
    tool: &str,
    caller: Option<&contract::CallerIdentity>,
    result: anyhow::Result<Value>,
) -> anyhow::Result<Value> {
    match result {
        Ok(mut out) => {
            sink.follow_up(tool, caller, &mut out);
            Ok(out)
        }
        Err(mut e) => {
            if let Some(oe) = e.downcast_mut::<contract::OrcaError>() {
                sink.blocked(tool, caller, oe);
            }
            Err(e)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    struct Stamp;

    impl ActionSink for Stamp {
        fn blocked(
            &self,
            _tool: &str,
            _caller: Option<&contract::CallerIdentity>,
            err: &mut contract::OrcaError,
        ) {
            if let Some(contract::Remediation::Manual(m)) = err.remediation.as_deref_mut() {
                m.action_id = Some("a1".into());
            }
        }
        fn follow_up(
            &self,
            _tool: &str,
            _caller: Option<&contract::CallerIdentity>,
            out: &mut Value,
        ) {
            out["seen"] = json!(true);
        }
    }

    #[test]
    fn blocked_errors_reach_the_sink_through_context() {
        let err = anyhow::Error::from(contract::OrcaError::blocked(
            "x.off",
            "off",
            contract::ManualSteps::new("why").step("Do", "it"),
        ))
        .context("calling x");
        let e = record(&Stamp, "x.do", None, Err(err)).unwrap_err();
        let oe = e.downcast_ref::<contract::OrcaError>().unwrap();
        let Some(contract::Remediation::Manual(m)) = oe.remediation.as_deref() else {
            panic!("expected manual steps")
        };
        assert_eq!(m.action_id.as_deref(), Some("a1"));
    }

    #[test]
    fn successes_reach_the_sink() {
        let out = record(&Stamp, "x.do", None, Ok(json!({}))).unwrap();
        assert_eq!(out["seen"], true);
    }
}
