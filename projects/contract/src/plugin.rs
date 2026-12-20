//! Plugin identity rules shared by the loader and the seams plugins register on.

pub const RESERVED_PLUGIN_IDS: &[&str] = &[
    "orca",
    "core",
    "system",
    "auth",
    "secret",
    "secrets",
    "mesh",
    "model",
    "notify",
    "plugin",
    "db",
    "github",
    "github_token",
    "anthropic",
    "anthropic_api_key",
    "release_source_api",
    "ui",
    "unit",
    "diagnostics",
    "ups",
    "tunnel",
    "vpn",
    "account",
];

#[must_use]
pub fn is_reserved_plugin_id(id: &str) -> bool {
    RESERVED_PLUGIN_IDS.contains(&id)
}

#[must_use]
pub fn is_valid_plugin_id(id: &str) -> bool {
    id.len() <= 64
        && id.bytes().next().is_some_and(|b| b.is_ascii_lowercase())
        && id
            .bytes()
            .all(|b| b == b'-' || b.is_ascii_lowercase() || b.is_ascii_digit())
        && !id.ends_with('-')
        && !id.contains("--")
}
