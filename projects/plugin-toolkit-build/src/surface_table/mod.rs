pub mod graphql;
pub mod openapi;

#[cfg(test)]
mod golden;
#[cfg(test)]
mod golden_graphql;

use std::path::{Path, PathBuf};

use ::openapi::surface::{ApiSurface, Policy, ToolRole};
use anyhow::{Context, Result, bail};

use crate::surface::common::ToolPolicy;

pub fn write(surface: &ApiSurface, out_dir: &Path) -> Result<PathBuf> {
    let text = serde_json::to_string(surface).context("serialize api surface")?;
    if text.len() > plugin_proto::MAX_API_SURFACE_BYTES {
        bail!(
            "api surface `{}` is {} bytes, over the {} byte cap",
            surface.surface,
            text.len(),
            plugin_proto::MAX_API_SURFACE_BYTES
        );
    }
    ApiSurface::parse(&text)
        .with_context(|| format!("api surface `{}` does not round-trip", surface.surface))?;
    let path = out_dir.join(format!("{}.api-surface.json", surface.surface));
    std::fs::write(&path, &text).with_context(|| format!("write {}", path.display()))?;
    crate::cargo_out::warning(format_args!(
        "surface_table[{}]: {} op(s), {} def(s), {} bytes",
        surface.surface,
        surface.ops.len(),
        surface.defs.len(),
        text.len()
    ))?;
    Ok(path)
}

pub(crate) fn derived_policy(tail: &str, is_write: bool, tool: ToolPolicy) -> Policy {
    let read_shaped = orca_macros_impl::verb_shape::is_read_shaped(tail);
    let role = if tool.role.is_empty() && read_shaped {
        ToolRole::Read
    } else {
        ToolRole::Admin
    };
    Policy {
        role,
        core_planned: is_write || !read_shaped,
        data_mutation: tool.data_mutation,
        local_only: ::openapi::surface::Reach::Mesh,
    }
}
