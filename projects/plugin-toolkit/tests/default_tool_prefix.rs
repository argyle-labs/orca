#![allow(clippy::disallowed_types)]

use std::os::unix::net::UnixStream;
use std::thread;

use plugin_proto::{Frame, PROTOCOL_VERSION, read_frame, write_frame};
use plugin_toolkit::plugin::Plugin;
use plugin_toolkit::prelude::*;
use plugin_toolkit::serve::{UncoveredTools, serve_on};

#[orca_struct(args)]
pub struct PingArgs {}

#[orca_struct]
pub struct PingOut {
    pub ok: bool,
}

#[orca_tool(
    domain = "dflt",
    verb = "ping",
    id = "019a5c1e-7b3a-7c4d-8e2f-000000000101",
    description = "Ping."
)]
async fn ping(_args: PingArgs, _ctx: &ToolCtx) -> Result<PingOut> {
    Ok(PingOut { ok: true })
}

fn hello_from(plugin: fn() -> Plugin) -> Frame {
    let (plugin_end, mut orca_end) = UnixStream::pair().unwrap();
    let served = thread::spawn(move || {
        serve_on(
            plugin_end,
            plugin().into_spec(&tool_registry::INVENTORY_DISPATCHER),
        )
    });
    let hello = read_frame(&mut orca_end).unwrap().unwrap();
    write_frame(
        &mut orca_end,
        &Frame::Welcome {
            protocol: PROTOCOL_VERSION.into(),
            capabilities: plugin_toolkit::abi::REQUIRED_CAPABILITIES
                .iter()
                .map(std::string::ToString::to_string)
                .collect(),
        },
    )
    .unwrap();
    write_frame(&mut orca_end, &Frame::Shutdown).unwrap();
    drop(orca_end);
    served.join().unwrap().unwrap();
    hello
}

fn tool_names(hello: &Frame) -> (Vec<String>, usize) {
    let Frame::Hello {
        manifest,
        inventory_count,
        ..
    } = hello
    else {
        panic!("expected Hello, got {hello:?}");
    };
    (
        manifest.iter().map(|d| d.name.clone()).collect(),
        *inventory_count,
    )
}

#[test]
fn plugin_without_tools_call_advertises_its_own_namespace() {
    let (names, count) = tool_names(&hello_from(|| Plugin::named("dflt")));
    assert_eq!(names, ["dflt.ping"]);
    assert_eq!(count, 1);
}

#[test]
fn explicit_prefix_overrides_the_default() {
    let (names, _) = tool_names(&hello_from(|| Plugin::named("other").tools(["dflt."])));
    assert_eq!(names, ["dflt.ping"]);
}

#[test]
fn uncovered_linked_tool_refuses_to_serve() {
    let (plugin_end, _orca_end) = UnixStream::pair().unwrap();
    let err = serve_on(
        plugin_end,
        Plugin::named("other").into_spec(&tool_registry::INVENTORY_DISPATCHER),
    )
    .unwrap_err();
    let uncovered = err.downcast_ref::<UncoveredTools>().expect("typed error");
    assert_eq!(uncovered.tools, ["dflt.ping"]);
}
