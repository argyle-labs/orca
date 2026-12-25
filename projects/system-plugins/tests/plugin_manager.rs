//! Slice-4 integration proof: the `plugin.*` install surface on top of the
//! proven slice-3 cdylib loader.
//!
//! Exercises the *real* registered tools through `dispatch::dispatch` (the same
//! entrypoint REST/MCP/CLI use), against a temp `$ORCA_HOME` so nothing touches
//! the operator's real install dir. The cdylib-invocability seam is wired by
//! installing the same dynamic-dispatch fallback the daemon installs at startup.
//!
//! Four proofs, in one test (the plugin registry is process-global, so order
//! matters and a single test keeps it deterministic):
//!   (i)   `plugin.list` shows jellyfin in the embedded catalog.
//!   (ii)  `plugin.install --file <libjellyfin>` passes the gate, lands in the
//!         install dir, and `jellyfin.*` tools become invocable.
//!   (iii) `plugin.install --file <bogus>` is cleanly REFUSED and NOT installed.
//!   (iv)  the startup scan loads an already-installed plugin.
//!
//! Gated on `JELLYFIN_CDYLIB` (absolute path to `libjellyfin.dylib`). When unset
//! the test early-returns so CI without the artifact stays green.

use std::path::Path;
use std::sync::Arc;
use utils::json::JsonRpcValue;

use anyhow::{Context, bail, ensure};
use contract::ToolCtx;
use serde_json::json;

fn ctx(home: &Path) -> ToolCtx {
    ToolCtx::new(Arc::new(contract::config::Config::under(home)))
}

async fn call(name: &str, args: JsonRpcValue, ctx: &ToolCtx) -> anyhow::Result<JsonRpcValue> {
    dispatch::dispatch(name, args, ctx).await
}

fn at<'a>(value: &'a JsonRpcValue, pointer: &str) -> &'a JsonRpcValue {
    value.pointer(pointer).unwrap_or(&JsonRpcValue::Null)
}

async fn listed_plugin(name: &str, ctx: &ToolCtx) -> anyhow::Result<JsonRpcValue> {
    let listed = call("plugin.list", json!({}), ctx).await?;
    at(&listed, "/plugins")
        .as_array()
        .context("plugins array")?
        .iter()
        .find(|p| *at(p, "/name") == name)
        .cloned()
        .with_context(|| format!("{name} must be in the catalog"))
}

async fn the_catalog_lists_jellyfin_as_not_installed(ctx: &ToolCtx) -> anyhow::Result<()> {
    let jellyfin = listed_plugin("jellyfin", ctx).await?;
    ensure!(*at(&jellyfin, "/catalog/targetSoftware") == "jellyfin");
    ensure!(*at(&jellyfin, "/catalog/status") == "available");
    ensure!(*at(&jellyfin, "/status") == "notInstalled");
    Ok(())
}

async fn a_bogus_file_is_refused_and_not_installed(
    home: &Path,
    ctx: &ToolCtx,
) -> anyhow::Result<()> {
    let bogus = home.join("libbogus.dylib");
    std::fs::write(&bogus, b"not a real cdylib, just bytes")?;
    let file = bogus.to_str().context("utf-8 temp path")?;
    let Err(err) = call("plugin.install", json!({ "file": file }), ctx).await else {
        bail!("a non-cdylib must be refused");
    };
    let msg = format!("{err:#}");
    ensure!(
        msg.contains("compatibility gate failed") || msg.contains("ABI/layout"),
        "refusal must cite the compat gate: {msg}"
    );
    let install_dir = system_plugins::plugin_manager::install_dir_in(home);
    ensure!(
        !install_dir.join("libjellyfin.dylib").exists(),
        "refused install must not have created a jellyfin artifact"
    );
    Ok(())
}

async fn a_sideload_lands_and_its_tools_are_invocable(
    cdylib: &str,
    ctx: &ToolCtx,
) -> anyhow::Result<()> {
    let installed = call("plugin.install", json!({ "file": cdylib }), ctx)
        .await
        .context("sideload install must pass the gate")?;
    ensure!(*at(&installed, "/software") == "jellyfin");
    ensure!(*at(&installed, "/loadedLive") == true);
    let landed = at(&installed, "/installedPath")
        .as_str()
        .context("installedPath")?;
    ensure!(
        Path::new(landed).is_file(),
        "cdylib must be copied into the install dir: {landed}"
    );
    ensure!(landed.ends_with("libjellyfin.dylib"));

    let Err(invoke_err) = call(
        "jellyfin.transcode_health",
        json!({ "endpoint": "nope" }),
        ctx,
    )
    .await
    else {
        bail!("unregistered endpoint surfaces as error");
    };
    let invoke_msg = format!("{invoke_err:#}");
    ensure!(
        invoke_msg.contains("jellyfin.transcode_health"),
        "FFI error names the tool: {invoke_msg}"
    );

    let jf2 = listed_plugin("jellyfin", ctx).await?;
    ensure!(*at(&jf2, "/status") == "loaded");
    ensure!(*at(&jf2, "/installedVersion") == "0.1.0");
    ensure!(
        at(&jf2, "/tools")
            .as_array()
            .context("tools array")?
            .iter()
            .any(|t| t == "jellyfin.transcode_health")
    );
    Ok(())
}

fn the_startup_scan_reloads_an_installed_plugin(home: &Path) -> anyhow::Result<()> {
    let removed = plugin_loader::unload_plugin("jellyfin");
    ensure!(removed == 1, "jellyfin should have been loaded");
    ensure!(!plugin_loader::is_loaded("jellyfin"));
    let (loaded, _) =
        system_plugins::plugin_manager::scan_and_load(&contract::config::Config::under(home));
    ensure!(
        loaded.contains(&"jellyfin".to_owned()),
        "startup scan must reload the installed plugin"
    );
    ensure!(plugin_loader::is_loaded("jellyfin"));
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn plugin_install_surface_end_to_end() -> anyhow::Result<()> {
    let Some(cdylib) = contract::config::OrcaEnv::load(contract::config::EntryPoint::Tool)
        .map_err(|report| anyhow::anyhow!("{report}"))?
        .jellyfin_cdylib
    else {
        eprintln!("JELLYFIN_CDYLIB unset — skipping plugin.* install-surface proof");
        return Ok(());
    };
    let tmp = tempfile::tempdir()?;
    let ctx = ctx(tmp.path());
    dispatch::set_dynamic_dispatch(
        Box::new(plugin_loader::invoke_plugin),
        Box::new(plugin_loader::loaded_tool_defs),
    );
    the_catalog_lists_jellyfin_as_not_installed(&ctx).await?;
    a_bogus_file_is_refused_and_not_installed(tmp.path(), &ctx).await?;
    a_sideload_lands_and_its_tools_are_invocable(&cdylib.to_string_lossy(), &ctx).await?;
    the_startup_scan_reloads_an_installed_plugin(tmp.path())
}
