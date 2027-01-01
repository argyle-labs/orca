use std::os::unix::net::UnixStream;
use std::thread;

use plugin_proto::{Frame, PROTOCOL_VERSION, read_frame, write_frame};
use plugin_toolkit::plugin::PluginServer;
use plugin_toolkit::prelude::*;
use plugin_toolkit::serve::{UncoveredTools, serve_on};

#[orca::object(args, copy, verbatim)]
pub struct PingArgs {}

#[orca::object(copy, verbatim)]
pub struct PingOut {
    pub ok: bool,
}

#[orca::tool(
    domain = "dflt",
    verb = "ping",
    id = "019a5c1e-7b3a-7c4d-8e2f-000000000101",
    description = "Ping."
)]
async fn ping(_args: PingArgs, _ctx: &ToolCtx) -> Result<PingOut> {
    std::future::ready(Ok(PingOut { ok: true })).await
}

fn hello_from(plugin: fn() -> PluginServer) -> Result<Frame> {
    let (plugin_end, mut orca_end) = UnixStream::pair()?;
    let served = thread::spawn(move || {
        serve_on(
            plugin_end,
            plugin().into_spec(&tool_registry::INVENTORY_DISPATCHER)?,
        )
    });
    let hello = read_frame(&mut orca_end)?.context("peer closed")?;
    write_frame(
        &mut orca_end,
        &Frame::Welcome {
            protocol: PROTOCOL_VERSION.into(),
            capabilities: plugin_toolkit::abi::REQUIRED_CAPABILITIES
                .iter()
                .map(ToString::to_string)
                .collect(),
        },
    )?;
    write_frame(&mut orca_end, &Frame::Shutdown)?;
    drop(orca_end);
    served
        .join()
        .map_err(|_| anyhow::anyhow!("serve thread panicked"))??;
    Ok(hello)
}

fn tool_names(hello: &Frame) -> Result<(Vec<String>, usize)> {
    let Frame::Hello {
        manifest,
        inventory_count,
        ..
    } = hello
    else {
        anyhow::bail!("expected Hello, got {hello:?}");
    };
    Ok((
        manifest.iter().map(|d| d.name.clone()).collect(),
        *inventory_count,
    ))
}

#[test]
fn plugin_without_tools_call_advertises_its_own_namespace() -> Result<()> {
    let (names, count) = tool_names(&hello_from(|| {
        PluginServer::named("dflt", plugin_toolkit::plugin_version!())
    })?)?;
    assert_eq!(names, ["dflt.ping"]);
    assert_eq!(count, 1);
    Ok(())
}

#[test]
fn explicit_prefix_overrides_the_default() -> Result<()> {
    let (names, _) = tool_names(&hello_from(|| {
        PluginServer::named("other", plugin_toolkit::plugin_version!()).tools(["dflt."])
    })?)?;
    assert_eq!(names, ["dflt.ping"]);
    Ok(())
}

#[test]
fn uncovered_linked_tool_refuses_to_serve() {
    let (plugin_end, _orca_end) = UnixStream::pair().unwrap();
    let err = serve_on(
        plugin_end,
        PluginServer::named("other", plugin_toolkit::plugin_version!())
            .into_spec(&tool_registry::INVENTORY_DISPATCHER)
            .unwrap(),
    )
    .unwrap_err();
    let uncovered = err.downcast_ref::<UncoveredTools>().expect("typed error");
    assert_eq!(uncovered.tools, ["dflt.ping"]);
}
