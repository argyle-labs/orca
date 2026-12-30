use std::sync::Arc;
use utils::json::JsonRpcValue;

use crate::invocation_scope::BackendCall;

pub type InvokeThunk = Arc<
    dyn Fn(&str, JsonRpcValue, Option<BackendCall>) -> Result<JsonRpcValue, JsonRpcValue>
        + Send
        + Sync
        + 'static,
>;

pub type IgnoredReply = serde::de::IgnoredAny;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackendTarget {
    pub domain: &'static str,
    pub name: String,
    pub op: &'static str,
}

impl std::fmt::Display for BackendTarget {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} '{}' {}", self.domain, self.name, self.op)
    }
}

#[derive(Debug)]
pub enum SeamCallError {
    Encode {
        target: BackendTarget,
        source: serde_json::Error,
    },
    Rejected {
        target: BackendTarget,
        reason: String,
    },
    Transport {
        target: BackendTarget,
        source: anyhow::Error,
    },
    Reply {
        target: BackendTarget,
        raw: Box<JsonRpcValue>,
    },
    Decode {
        target: BackendTarget,
        source: serde_json::Error,
        raw: Box<JsonRpcValue>,
    },
}

impl SeamCallError {
    #[must_use]
    pub const fn target(&self) -> &BackendTarget {
        match self {
            Self::Encode { target, .. }
            | Self::Rejected { target, .. }
            | Self::Transport { target, .. }
            | Self::Reply { target, .. }
            | Self::Decode { target, .. } => target,
        }
    }

    #[must_use]
    pub fn invalid_reply_as(self, what: &str) -> anyhow::Error {
        match self {
            Self::Decode { target, source, .. } => anyhow::anyhow!(
                "{} '{}' returned invalid {what}: {source}",
                target.domain,
                target.name
            ),
            other @ (Self::Encode { .. }
            | Self::Rejected { .. }
            | Self::Transport { .. }
            | Self::Reply { .. }) => anyhow::Error::new(other),
        }
    }
}

impl std::fmt::Display for SeamCallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Encode { target, source } => write!(f, "{target} encode args: {source}"),
            Self::Rejected { target, reason } => {
                write!(f, "{} '{}' {reason}", target.domain, target.name)
            }
            Self::Transport { source, .. } => write!(f, "{source}"),
            Self::Reply { target, raw } => {
                write!(f, "{target} failed: {}", crate::render_invoke_error(raw))
            }
            Self::Decode { target, source, .. } => {
                write!(f, "{target} returned invalid JSON: {source}")
            }
        }
    }
}

impl std::error::Error for SeamCallError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Encode { source, .. } | Self::Decode { source, .. } => Some(source),
            Self::Transport { source, .. } => Some(&**source),
            Self::Rejected { .. } | Self::Reply { .. } => None,
        }
    }
}

#[derive(Debug)]
pub struct WireHooks<C> {
    pub before: fn(&'static str, &mut JsonRpcValue) -> Result<C, String>,
    pub reply: fn(&C, &mut JsonRpcValue),
}

impl WireHooks<()> {
    pub const NONE: Self = Self {
        before: |_, _| Ok(()),
        reply: |(), _| {},
    };
}

pub fn encode_arg<T: serde::Serialize + ?Sized>(value: &T) -> serde_json::Result<JsonRpcValue> {
    serde_json::to_value(value)
}

pub fn named_args<const N: usize>(
    fields: [(&str, serde_json::Result<JsonRpcValue>); N],
) -> serde_json::Result<JsonRpcValue> {
    fields
        .into_iter()
        .map(|(key, value)| value.map(|value| (key.to_owned(), value)))
        .collect::<serde_json::Result<serde_json::Map<_, _>>>()
        .map(JsonRpcValue::Object)
}

#[must_use]
pub fn default_on_error<T: Default>(error: impl std::fmt::Display) -> T {
    tracing::debug!("{error:#}");
    T::default()
}

struct PreparedCall<C> {
    target: BackendTarget,
    args: JsonRpcValue,
    context: C,
    reply: fn(&C, &mut JsonRpcValue),
}

fn prepare<C>(
    target: BackendTarget,
    args: serde_json::Result<JsonRpcValue>,
    WireHooks { before, reply }: WireHooks<C>,
) -> Result<PreparedCall<C>, SeamCallError> {
    let mut args = match args {
        Ok(args) => args,
        Err(source) => return Err(SeamCallError::Encode { target, source }),
    };
    match before(target.op, &mut args) {
        Ok(context) => Ok(PreparedCall {
            target,
            args,
            context,
            reply,
        }),
        Err(reason) => Err(SeamCallError::Rejected { target, reason }),
    }
}

fn exchange<R: serde::de::DeserializeOwned, C>(
    invoke: &InvokeThunk,
    prepared: PreparedCall<C>,
    call: Option<BackendCall>,
) -> Result<R, SeamCallError> {
    let PreparedCall {
        target,
        args,
        context,
        reply,
    } = prepared;
    let mut out = match invoke(target.op, args, call) {
        Ok(out) => out,
        Err(raw) => {
            return Err(SeamCallError::Reply {
                target,
                raw: Box::new(raw),
            });
        }
    };
    reply(&context, &mut out);
    match R::deserialize(&out) {
        Ok(value) => Ok(value),
        Err(source) => Err(SeamCallError::Decode {
            target,
            source,
            raw: Box::new(out),
        }),
    }
}

#[must_use]
pub fn call_backend<R, C, E>(
    invoke: &InvokeThunk,
    target: BackendTarget,
    args: serde_json::Result<JsonRpcValue>,
    hooks: WireHooks<C>,
) -> crate::BoxFuture<'static, Result<R, E>>
where
    R: serde::de::DeserializeOwned + Send + 'static,
    C: Send + 'static,
    E: From<SeamCallError> + 'static,
{
    let invoke = Arc::clone(invoke);
    let prepared = prepare(target.clone(), args, hooks);
    Box::pin(async move {
        let prepared = prepared?;
        let call = crate::invocation_scope::capture(target.domain, &target.name);
        let label = target.clone();
        let reply = utils::task::blocking(
            move || label.to_string(),
            move || exchange(&invoke, prepared, call),
        )
        .await;
        match reply {
            Ok(reply) => reply.map_err(E::from),
            Err(source) => Err(SeamCallError::Transport { target, source }.into()),
        }
    })
}

pub fn call_backend_blocking<R, C, E>(
    invoke: &InvokeThunk,
    target: BackendTarget,
    args: serde_json::Result<JsonRpcValue>,
    hooks: WireHooks<C>,
) -> Result<R, E>
where
    R: serde::de::DeserializeOwned,
    E: From<SeamCallError>,
{
    let call = crate::invocation_scope::capture(target.domain, &target.name);
    let prepared = prepare(target, args, hooks)?;
    exchange(invoke, prepared, call).map_err(E::from)
}
