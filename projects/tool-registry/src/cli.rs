use std::future::Future;
use std::io::Write;
use std::pin::Pin;
use std::sync::{Arc, OnceLock};

use anyhow::Result;
use clap::{ArgMatches, Command};
use contract::{OrcaTool, OrcaToolDef, RemoteExec, ToolCtx};

use crate::ToolDispatcher;

pub trait DaemonClient: Send + Sync {
    #[expect(
        clippy::disallowed_types,
        reason = "posts arbitrary tool args to the daemon and returns its untyped JSON reply"
    )]
    fn post_tool<'a>(
        &'a self,
        daemon: &'a DaemonEndpoint,
        name: &'a str,
        args: serde_json::Value,
        correlation_id: Option<String>,
    ) -> Pin<Box<dyn Future<Output = Result<serde_json::Value>> + Send + 'a>>;

    #[expect(
        clippy::disallowed_types,
        reason = "generic daemon GET returns untyped JSON for the caller to decode"
    )]
    fn get_json<'a>(
        &'a self,
        daemon: &'a DaemonEndpoint,
        path: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<serde_json::Value>> + Send + 'a>>;
}

static DAEMON_CLIENT: OnceLock<Box<dyn DaemonClient>> = OnceLock::new();

pub fn set_daemon_client(client: Box<dyn DaemonClient>) {
    if DAEMON_CLIENT.set(client).is_err() {
        tracing::warn!("daemon client already installed; ignoring second install");
    }
}

pub fn daemon_client() -> Option<&'static dyn DaemonClient> {
    DAEMON_CLIENT.get().map(AsRef::as_ref)
}

pub type CliRunFn = fn(&ArgMatches, Arc<ToolCtx>, &'static ToolDispatcher) -> CliRunFuture;

pub type CliRunFuture = Pin<Box<dyn Future<Output = Result<()>> + Send>>;

pub type CliBuildFn = fn() -> Command;

#[derive(Debug, Clone, Copy)]
pub struct CliOp {
    pub domain: &'static str,
    pub verb: &'static str,
    pub summary: &'static str,
    pub build: CliBuildFn,
    pub run: CliRunFn,
}

inventory::collect!(CliOp);

pub async fn exec_remote<T: OrcaToolDef>(
    peer: &str,
    mut args: T::Args,
    ctx: &ToolCtx,
) -> Result<T::Output> {
    let dry_run = ctx.dry_run() && (T::EXECUTE_GATED || T::DRY_RUN_AWARE);
    if dry_run {
        T::neutralize_for_dry_run(&mut args);
    }
    let mut args_value =
        serde_json::to_value(&args).map_err(|e| anyhow::anyhow!("serialize args: {e}"))?;
    if let Some(obj) = args_value.as_object_mut() {
        if dry_run {
            obj.insert(
                contract::plan::DRY_RUN_FIELD.into(),
                serde_json::Value::Bool(true),
            );
        } else if T::EXECUTE_GATED {
            obj.insert(
                contract::plan::EXECUTE_FIELD.into(),
                serde_json::Value::Bool(true),
            );
        }
    }
    let svc = ctx.service::<Arc<dyn RemoteExec>>()?;
    let outgoing = ctx.outgoing();
    let result = svc
        .exec(
            peer,
            T::NAME,
            args_value,
            contract::RemoteCallOrigin {
                caller: outgoing.caller,
                correlation_id: outgoing.correlation_id,
            },
        )
        .await?;
    let out: T::Output = serde_json::from_value(result)
        .map_err(|e| anyhow::anyhow!("decode {} output from peer {peer}: {e}", T::NAME))?;
    Ok(out)
}

pub const DRY_RUN_FLAG: &str = "dry-run";

#[expect(
    clippy::disallowed_types,
    reason = "forwards erased tool args to local or remote dispatch and returns the untyped result"
)]
pub async fn exec_gated<T: OrcaToolDef>(
    dispatcher: &ToolDispatcher,
    mut args: T::Args,
    dry_run: bool,
    peer: Option<&str>,
    ctx: &ToolCtx,
) -> Result<serde_json::Value> {
    if dry_run && peer.is_some() {
        T::neutralize_for_dry_run(&mut args);
    }
    let mut body =
        serde_json::to_value(&args).map_err(|e| anyhow::anyhow!("serialize args: {e}"))?;
    if dry_run && let Some(obj) = body.as_object_mut() {
        obj.insert(
            contract::plan::DRY_RUN_FIELD.to_owned(),
            serde_json::Value::Bool(true),
        );
    }
    if let Some(peer) = peer {
        if !dry_run
            && T::EXECUTE_GATED
            && let Some(obj) = body.as_object_mut()
        {
            obj.insert(
                contract::plan::EXECUTE_FIELD.to_owned(),
                serde_json::Value::Bool(true),
            );
        }
        let svc = ctx.service::<Arc<dyn RemoteExec>>()?;
        return svc
            .exec(
                peer,
                T::NAME,
                body,
                contract::RemoteCallOrigin {
                    caller: ctx.relay_caller(),
                    correlation_id: ctx.correlation_id().map(str::to_owned),
                },
            )
            .await;
    }
    let daemon = DaemonEndpoint::for_ctx(ctx);
    if T::LOCAL_ONLY || !daemon.reachable() {
        return (dispatcher.dispatch)(T::NAME, body.into(), ctx)
            .await
            .map(|out| out.0);
    }
    let client = daemon_client().ok_or_else(|| {
        anyhow::anyhow!(
            "no daemon client installed for local dispatch of {}",
            T::NAME
        )
    })?;
    client
        .post_tool(
            &daemon,
            T::NAME,
            body,
            ctx.correlation_id().map(str::to_owned),
        )
        .await
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DaemonEndpoint {
    url: String,
    state_dir: Option<std::path::PathBuf>,
}

impl DaemonEndpoint {
    #[must_use]
    pub fn from_process() -> Self {
        let orca_home = contract::config::orca_home();
        Self {
            state_dir: orca_home.clone(),
            ..Self::from_lookup(utils::env::var, orca_home.as_deref())
        }
    }

    #[must_use]
    pub fn from_lookup(
        var: impl Fn(&str) -> Option<String>,
        orca_home: Option<&std::path::Path>,
    ) -> Self {
        Self::resolve(var("ORCA_DAEMON_URL"), var("ORCA_HTTP_PORT"), orca_home)
    }

    #[must_use]
    pub fn resolve(
        daemon_url: Option<String>,
        http_port: Option<String>,
        orca_home: Option<&std::path::Path>,
    ) -> Self {
        if let Some(url) = daemon_url {
            let trimmed = url.trim_end_matches('/');
            if !trimmed.is_empty() {
                return Self::at(trimmed);
            }
        }
        Self::at(format!(
            "http://127.0.0.1:{}",
            resolve_http_port(http_port, orca_home)
        ))
    }

    #[must_use]
    pub fn at(url: impl Into<String>) -> Self {
        Self {
            url: url.into(),
            state_dir: None,
        }
    }

    #[must_use]
    pub fn for_ctx(ctx: &ToolCtx) -> Self {
        Self {
            state_dir: Some(ctx.config.app_dir.clone()),
            ..ctx
                .service::<Self>()
                .unwrap_or_else(|_| Self::from_process())
        }
    }

    #[must_use]
    pub fn state_dir(&self) -> Option<&std::path::Path> {
        self.state_dir.as_deref()
    }

    #[must_use]
    pub fn url(&self) -> &str {
        &self.url
    }

    #[must_use]
    pub fn reachable(&self) -> bool {
        use std::net::ToSocketAddrs;
        use std::time::Duration;
        let host_port = self
            .url
            .strip_prefix("http://")
            .or_else(|| self.url.strip_prefix("https://"))
            .unwrap_or(&self.url);
        let Some(addr) = host_port
            .to_socket_addrs()
            .ok()
            .and_then(|mut it| it.next())
        else {
            return false;
        };
        std::net::TcpStream::connect_timeout(&addr, Duration::from_millis(200)).is_ok()
    }
}

#[must_use]
pub fn resolve_http_port(http_port: Option<String>, orca_home: Option<&std::path::Path>) -> u16 {
    if let Some(p) = http_port.and_then(|raw| raw.trim().parse::<u16>().ok()) {
        return p;
    }
    if let Some(dir) = orca_home
        && let Ok(raw) = std::fs::read_to_string(dir.join("http.port"))
        && let Ok(p) = raw.trim().parse::<u16>()
    {
        return p;
    }
    contract::config::APP_REST_HTTP_PORT
}

#[must_use]
pub fn local_daemon_url() -> String {
    DaemonEndpoint::from_process().url
}

#[must_use]
pub fn local_http_port() -> u16 {
    resolve_http_port(
        utils::env::var("ORCA_HTTP_PORT"),
        contract::config::orca_home().as_deref(),
    )
}

#[must_use]
pub fn local_daemon_reachable() -> bool {
    DaemonEndpoint::from_process().reachable()
}

pub async fn exec_local_daemon<T: OrcaToolDef>(
    dispatcher: &ToolDispatcher,
    args: T::Args,
    ctx: &ToolCtx,
) -> Result<T::Output> {
    let body = serde_json::to_value(&args).map_err(|e| anyhow::anyhow!("serialize args: {e}"))?;
    let out = (dispatcher.post_local_daemon)(T::NAME, body.into(), ctx).await?;
    serde_json::from_value(out.0).map_err(|e| anyhow::anyhow!("decode {} output: {e}", T::NAME))
}

#[must_use]
pub fn build_op<T: OrcaToolDef>(verb: &'static str, summary: &'static str) -> Command
where
    T::Args: clap::Args,
{
    let mut cmd = Command::new(verb)
        .about(summary.split("\n\n").next().unwrap_or(summary))
        .long_about(summary);
    if T::EXECUTE_GATED || T::DRY_RUN_AWARE {
        cmd = cmd.arg(
            clap::Arg::new(contract::plan::DRY_RUN_FIELD)
                .long(DRY_RUN_FLAG)
                .action(clap::ArgAction::SetTrue)
                .help(
                    "Report what WOULD change and change nothing. Omitted, the \
                     change is applied.",
                ),
        );
    }
    if T::EXECUTE_GATED {
        cmd = cmd.arg(
            clap::Arg::new(contract::plan::EXECUTE_FIELD)
                .long(contract::plan::EXECUTE_FIELD)
                .action(clap::ArgAction::SetTrue)
                .hide(true),
        );
    }
    <T::Args as clap::Args>::augment_args(cmd)
}

pub fn parse_op_args<T: OrcaToolDef>(m: &ArgMatches) -> Result<T::Args>
where
    T::Args: clap::FromArgMatches,
{
    <T::Args as clap::FromArgMatches>::from_arg_matches(m).map_err(|e| anyhow::anyhow!("{e}"))
}

pub fn run_op<T: OrcaTool>(
    m: &ArgMatches,
    ctx: Arc<ToolCtx>,
    dispatcher: &'static ToolDispatcher,
    render: fn(T::Output),
) -> CliRunFuture
where
    T::Args: clap::FromArgMatches,
{
    let m = m.clone();
    Box::pin(async move {
        let peer = ctx.peer().map(str::to_owned);
        let args = parse_op_args::<T>(&m)?;
        let dry_run =
            (T::EXECUTE_GATED || T::DRY_RUN_AWARE) && m.get_flag(contract::plan::DRY_RUN_FIELD);
        if T::EXECUTE_GATED || dry_run {
            let value = exec_gated::<T>(dispatcher, args, dry_run, peer.as_deref(), &ctx).await?;
            if dry_run && T::EXECUTE_GATED {
                let plan =
                    serde_json::to_string_pretty(&value).unwrap_or_else(|_| value.to_string());
                writeln!(std::io::stdout().lock(), "{plan}")?;
                return Ok(());
            }
            let out = serde_json::from_value(value)
                .map_err(|e| anyhow::anyhow!("decode {} output: {e}", T::NAME))?;
            render(out);
            return Ok(());
        }
        let out = if let Some(peer) = peer {
            exec_remote::<T>(&peer, args, &ctx).await?
        } else if T::LOCAL_ONLY || !DaemonEndpoint::for_ctx(&ctx).reachable() {
            T::run(args, &ctx).await?
        } else {
            exec_local_daemon::<T>(dispatcher, args, &ctx).await?
        };
        render(out);
        Ok(())
    })
}

#[macro_export]
macro_rules! register_op {
    (
        tool: $tool:path,
        domain: $domain:expr,
        verb: $verb:expr,
        summary: $summary:expr $(,)?
    ) => {
        $crate::register_op! {
            crate_path: ::plugin_toolkit,
            tool: $tool,
            domain: $domain,
            verb: $verb,
            summary: $summary,
        }
    };
    (
        crate_path: $cp:path,
        tool: $tool:path,
        domain: $domain:expr,
        verb: $verb:expr,
        summary: $summary:expr $(,)?
    ) => {
        $crate::register_op! {
            crate_path: $cp,
            tool: $tool,
            domain: $domain,
            verb: $verb,
            summary: $summary,
            render: |out| {
                let s = __cp::serde_json::to_string_pretty(&out)
                    .unwrap_or_else(|e| format!("<unserializable output: {e}>"));
                println!("{s}");
            }
        }
    };
    (
        tool: $tool:path,
        domain: $domain:expr,
        verb: $verb:expr,
        summary: $summary:expr,
        render: |$out:ident| $render:block $(,)?
    ) => {
        $crate::register_op! {
            crate_path: ::plugin_toolkit,
            tool: $tool,
            domain: $domain,
            verb: $verb,
            summary: $summary,
            render: |$out| $render
        }
    };
    (
        crate_path: $cp:path,
        tool: $tool:path,
        domain: $domain:expr,
        verb: $verb:expr,
        summary: $summary:expr,
        render: |$out:ident| $render:block $(,)?
    ) => {
        const _: () = {
            use $cp as __cp;
            use __cp::tool_registry::cli::{CliBuildFn, CliOp, CliRunFn};

            fn build() -> __cp::clap::Command {
                __cp::tool_registry::cli::build_op::<$tool>($verb, $summary)
            }

            fn render($out: <$tool as __cp::contract::OrcaToolDef>::Output) $render

            fn run(
                m: &__cp::clap::ArgMatches,
                ctx: ::std::sync::Arc<__cp::contract::ToolCtx>,
                dispatcher: &'static __cp::tool_registry::ToolDispatcher,
            ) -> __cp::tool_registry::cli::CliRunFuture {
                __cp::tool_registry::cli::run_op::<$tool>(m, ctx, dispatcher, render)
            }

            __cp::inventory::submit! {
                CliOp {
                    domain: $domain,
                    verb: $verb,
                    summary: $summary,
                    build: build as CliBuildFn,
                    run: run as CliRunFn,
                }
            }
        };
    };
}

pub(crate) fn post_daemon<'a>(
    name: &'a str,
    body: contract::JsonAny,
    ctx: &'a ToolCtx,
) -> futures::future::BoxFuture<'a, Result<contract::JsonAny>> {
    Box::pin(async move {
        let client = daemon_client()
            .ok_or_else(|| anyhow::anyhow!("no daemon client installed for {name}"))?;
        let cid = ctx.correlation_id().map(str::to_owned);
        let daemon = DaemonEndpoint::for_ctx(ctx);
        client
            .post_tool(&daemon, name, body.0, cid)
            .await
            .map(contract::JsonAny)
    })
}
