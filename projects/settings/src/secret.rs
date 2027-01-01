use anyhow::Result;

const PREFIX: &str = "secrets.";

fn stored(name: &str, suffix: &str) -> String {
    format!("{PREFIX}{name}{suffix}")
}

pub fn get(name: &str) -> Result<Option<String>> {
    crate::get(&stored(name, ""))
}

pub fn set(name: &str, value: &str) -> Result<()> {
    crate::set(&stored(name, ""), value)
}

pub fn delete(name: &str) -> Result<bool> {
    crate::delete(&stored(name, ""))
}

pub fn previous_get(name: &str) -> Result<Option<String>> {
    crate::get(&stored(name, "#previous"))
}

pub fn previous_set(name: &str, value: &str) -> Result<()> {
    crate::set(&stored(name, "#previous"), value)
}

pub fn previous_delete(name: &str) -> Result<bool> {
    crate::delete(&stored(name, "#previous"))
}

pub fn restore_marker_get(name: &str) -> Result<Option<String>> {
    crate::get(&stored(name, "#restore"))
}

pub fn restore_marker_set(name: &str, marker: &str) -> Result<()> {
    crate::set(&stored(name, "#restore"), marker)
}

pub fn restore_marker_delete(name: &str) -> Result<bool> {
    crate::delete(&stored(name, "#restore"))
}
