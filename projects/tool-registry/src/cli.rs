use std::future::Future;
use std::io::Write;
use std::pin::Pin;
use std::sync::{Arc, OnceLock};

use anyhow::Result;
use clap::{ArgMatches, Command};
use contract::{OrcaTool, OrcaToolDef, RemoteExec, ToolCtx};
use utils::json::JsonRpcValue;

use crate::ToolDispatcher;
use crate::resource::V1Call;

pub type FrameFn<'a> = dyn FnMut(Vec<u8>) -> Result<()> + Send + 'a;

pub trait DaemonClient: Send + Sync {
    fn call<'a>(
        &'a self,
        daemon: &'a DaemonEndpoint,
        call: V1Call,
        correlation_id: Option<String>,
    ) -> Pin<Box<dyn Future<Output = Result<JsonRpcValue>> + Send + 'a>>;

    fn watch<'a>(
        &'a self,
        daemon: &'a DaemonEndpoint,
        call: V1Call,
        frames: &'a mut FrameFn<'a>,
    ) -> Pin<Box<dyn Future<Output = Result<()>> + Send + 'a>>;
}

pub const OUTPUT_FLAG: &str = "output";

#[orca_macros::object(
    args,
    copy,
    eq,
    default,
    rename_all = "lowercase",
    description = "How the CLI prints a reply."
)]
pub enum OutputFormat {
    #[default]
    #[orca(description = "Aligned columns, one row per item.")]
    Table,
    #[orca(description = "The reply as pretty-printed JSON.")]
    Json,
}

#[must_use]
pub fn output_format(m: &ArgMatches) -> OutputFormat {
    m.try_get_one::<OutputFormat>(OUTPUT_FLAG)
        .ok()
        .flatten()
        .copied()
        .unwrap_or_default()
}

pub fn print(value: &JsonRpcValue, format: OutputFormat) -> std::io::Result<()> {
    let text = match format {
        OutputFormat::Json => {
            serde_json::to_string_pretty(value).unwrap_or_else(|_| value.to_string())
        }
        OutputFormat::Table => table(value),
    };
    writeln!(std::io::stdout().lock(), "{text}")
}

fn cell(value: &JsonRpcValue) -> String {
    match value {
        JsonRpcValue::Null => String::new(),
        JsonRpcValue::String(text) => text.clone(),
        other @ (JsonRpcValue::Bool(_)
        | JsonRpcValue::Number(_)
        | JsonRpcValue::Array(_)
        | JsonRpcValue::Object(_)) => other.to_string(),
    }
}

fn aligned(rows: &[Vec<String>]) -> String {
    let widths: Vec<usize> = (0..rows.first().map_or(0, Vec::len))
        .map(|col| {
            rows.iter()
                .filter_map(|row| row.get(col))
                .map(|text| text.chars().count())
                .max()
                .unwrap_or(0)
        })
        .collect();
    rows.iter()
        .map(|row| {
            row.iter()
                .zip(&widths)
                .map(|(text, width)| format!("{text:<width$}"))
                .collect::<Vec<_>>()
                .join("  ")
                .trim_end()
                .to_owned()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn table(value: &JsonRpcValue) -> String {
    let (items, next) = if let JsonRpcValue::Array(items) = value {
        (items, None)
    } else if let Some(items) = value.get("items").and_then(JsonRpcValue::as_array) {
        (
            items,
            value.get("nextCursor").and_then(JsonRpcValue::as_str),
        )
    } else {
        let Some(fields) = value.as_object() else {
            return cell(value);
        };
        let rows: Vec<Vec<String>> = fields
            .iter()
            .map(|(key, field)| vec![key.clone(), cell(field)])
            .collect();
        return aligned(&rows);
    };
    let mut columns: Vec<&str> = Vec::new();
    for key in items
        .iter()
        .filter_map(JsonRpcValue::as_object)
        .flat_map(|row| row.keys())
    {
        if !columns.contains(&key.as_str()) {
            columns.push(key.as_str());
        }
    }
    let mut rows = vec![
        columns
            .iter()
            .map(|col| col.to_uppercase())
            .collect::<Vec<_>>(),
    ];
    rows.extend(items.iter().map(|item| {
        columns
            .iter()
            .map(|col| item.get(*col).map(cell).unwrap_or_default())
            .collect()
    }));
    let text = aligned(&rows);
    match next {
        Some(cursor) => format!("{text}\nnext cursor: {cursor}"),
        None => text,
    }
}

pub async fn call_v1(name: &str, args: JsonRpcValue, ctx: &ToolCtx) -> Result<JsonRpcValue> {
    let client =
        daemon_client().ok_or_else(|| anyhow::anyhow!("no daemon client installed for {name}"))?;
    let call = crate::resource::v1_call(name, args)?;
    client
        .call(
            &DaemonEndpoint::for_ctx(ctx),
            call,
            ctx.correlation_id().map(str::to_owned),
        )
        .await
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
    args: T::Args,
    ctx: &ToolCtx,
) -> Result<T::Output> {
    const { assert!(T::REMOTE_OK, "this tool does not address a system") };
    exec_named_peer::<T>(peer, args, ctx).await
}

async fn exec_named_peer<T: OrcaToolDef>(
    peer: &str,
    mut args: T::Args,
    ctx: &ToolCtx,
) -> Result<T::Output> {
    crate::require_relayable::<T>()?;
    let dry_run = ctx.dry_run() && (T::CORE_PLANNED || T::DRY_RUN_AWARE);
    if dry_run {
        T::neutralize_for_dry_run(&mut args);
    }
    let mut args_value =
        serde_json::to_value(&args).map_err(|e| anyhow::anyhow!("serialize args: {e}"))?;
    if dry_run && let Some(obj) = args_value.as_object_mut() {
        obj.insert(
            contract::plan::DRY_RUN_FIELD.into(),
            serde_json::Value::Bool(true),
        );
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

pub async fn exec_gated<T: OrcaToolDef>(
    dispatcher: &ToolDispatcher,
    mut args: T::Args,
    dry_run: bool,
    peer: Option<&str>,
    ctx: &ToolCtx,
) -> Result<JsonRpcValue> {
    if dry_run && peer.is_some() {
        T::neutralize_for_dry_run(&mut args);
    }
    let mut body =
        serde_json::to_value(&args).map_err(|e| anyhow::anyhow!("serialize args: {e}"))?;
    if dry_run && let Some(obj) = body.as_object_mut() {
        obj.insert(contract::plan::DRY_RUN_FIELD.to_owned(), true.into());
    }
    if let Some(peer) = peer {
        crate::require_relayable::<T>()?;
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
    call_v1(T::NAME, body, ctx).await
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DaemonEndpoint {
    url: String,
    state_dir: Option<std::path::PathBuf>,
}

impl DaemonEndpoint {
    #[must_use]
    pub fn from_env(env: &contract::config::OrcaEnv) -> Self {
        let orca_home = contract::config::paths::home_env(env).orca_home();
        Self {
            state_dir: orca_home.clone(),
            ..Self::resolve(env.daemon_url.clone(), env.http_port, orca_home.as_deref())
        }
    }

    #[must_use]
    pub fn resolve(
        daemon_url: Option<String>,
        http_port: Option<u16>,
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
                .unwrap_or_else(|_| Self::from_env(&ctx.config.env))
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
pub fn resolve_http_port(http_port: Option<u16>, orca_home: Option<&std::path::Path>) -> u16 {
    if let Some(p) = http_port {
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
pub fn local_daemon_url(env: &contract::config::OrcaEnv) -> String {
    DaemonEndpoint::from_env(env).url
}

#[must_use]
pub fn local_http_port(env: &contract::config::OrcaEnv) -> u16 {
    resolve_http_port(
        env.http_port,
        contract::config::paths::home_env(env)
            .orca_home()
            .as_deref(),
    )
}

#[must_use]
pub fn local_daemon_reachable(env: &contract::config::OrcaEnv) -> bool {
    DaemonEndpoint::from_env(env).reachable()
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
    if T::CORE_PLANNED || T::DRY_RUN_AWARE {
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
    <T::Args as clap::Args>::augment_args(cmd)
}

pub fn parse_op_args<T: OrcaToolDef>(m: &ArgMatches) -> Result<T::Args>
where
    T::Args: clap::FromArgMatches,
{
    <T::Args as clap::FromArgMatches>::from_arg_matches(m).map_err(|e| anyhow::anyhow!("{e}"))
}

pub fn run_op_with<T: OrcaTool>(
    m: &ArgMatches,
    ctx: Arc<ToolCtx>,
    dispatcher: &'static ToolDispatcher,
    render: fn(T::Output, OutputFormat),
    parse: fn(&ArgMatches) -> Result<T::Args>,
) -> CliRunFuture {
    let m = m.clone();
    Box::pin(async move {
        let format = output_format(&m);
        let peer = ctx.peer().map(str::to_owned);
        let args = parse(&m)?;
        let dry_run =
            (T::CORE_PLANNED || T::DRY_RUN_AWARE) && m.get_flag(contract::plan::DRY_RUN_FIELD);
        if T::CORE_PLANNED || dry_run {
            let value = exec_gated::<T>(dispatcher, args, dry_run, peer.as_deref(), &ctx).await?;
            if dry_run && T::CORE_PLANNED {
                print(&value, format)?;
                return Ok(());
            }
            let out = serde_json::from_value(value)
                .map_err(|e| anyhow::anyhow!("decode {} output: {e}", T::NAME))?;
            render(out, format);
            return Ok(());
        }
        let out = if let Some(peer) = peer {
            exec_named_peer::<T>(&peer, args, &ctx).await?
        } else if T::LOCAL_ONLY || !DaemonEndpoint::for_ctx(&ctx).reachable() {
            T::run(args, &ctx).await?
        } else {
            exec_local_daemon::<T>(dispatcher, args, &ctx).await?
        };
        render(out, format);
        Ok(())
    })
}

#[must_use]
pub fn post_daemon<'a>(
    name: &'a str,
    body: contract::JsonAny,
    ctx: &'a ToolCtx,
) -> futures::future::BoxFuture<'a, Result<contract::JsonAny>> {
    Box::pin(async move { call_v1(name, body.0, ctx).await.map(contract::JsonAny) })
}
