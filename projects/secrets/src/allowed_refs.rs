use anyhow::Result;
use rusqlite::Connection;

#[must_use]
pub fn setting_key(backend: &str) -> String {
    format!("secrets.backends.{backend}.allowed_refs")
}

fn parse(raw: &str) -> Vec<String> {
    raw.split(',')
        .map(str::trim)
        .filter(|e| !e.is_empty())
        .map(str::to_owned)
        .collect()
}

pub fn validate_backend_name(backend: &str) -> Result<()> {
    if backend.is_empty()
        || !backend
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
    {
        anyhow::bail!("invalid backend name '{backend}'");
    }
    Ok(())
}

pub fn validate(entries: &[String]) -> Result<()> {
    if let Some(bad) = entries
        .iter()
        .find(|e| e.contains(char::is_whitespace) || e.split('/').any(str::is_empty))
    {
        anyhow::bail!("invalid entry '{bad}': expected '/'-separated segments with no whitespace");
    }
    Ok(())
}

#[must_use]
pub fn allows(allowlist: &[String], scope: &[String]) -> bool {
    allowlist.iter().any(|entry| {
        let segments: Vec<&str> = entry.split('/').collect();
        segments.len() <= scope.len() && segments.iter().zip(scope).all(|(a, b)| *a == b)
    })
}

pub fn load(conn: &Connection, backend: &str) -> Result<Vec<String>> {
    Ok(db::settings::get(conn, &setting_key(backend))?
        .map(|raw| parse(&raw))
        .unwrap_or_default())
}

pub fn store(conn: &Connection, backend: &str, entries: &[String]) -> Result<()> {
    validate_backend_name(backend)?;
    validate(entries)?;
    db::settings::set(conn, &setting_key(backend), &entries.join(","))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entries(raw: &[&str]) -> Vec<String> {
        raw.iter().map(|e| (*e).to_owned()).collect()
    }

    #[test]
    fn an_entry_allows_every_scope_it_prefixes() {
        let allowlist = entries(&["orca/gitea"]);
        assert!(allows(&allowlist, &entries(&["orca", "gitea", "token"])));
        assert!(!allows(&allowlist, &entries(&["orca"])));
        assert!(!allows(&allowlist, &entries(&["orca", "plex"])));
        assert!(!allows(&[], &entries(&["orca"])));
    }

    #[test]
    fn entries_with_whitespace_or_empty_segments_are_refused() {
        assert!(validate(&entries(&["orca/ok"])).is_ok());
        assert!(validate(&entries(&["orca//x"])).is_err());
        assert!(validate(&entries(&["orca x"])).is_err());
        assert!(validate_backend_name("one-password_2").is_ok());
        assert!(validate_backend_name("bad/name").is_err());
    }

    #[test]
    fn stored_entries_load_back_in_order() {
        let conn = db::testing::test_conn().unwrap();
        store(&conn, "onepassword", &entries(&["orca/a", "orca/b"])).unwrap();
        assert_eq!(
            load(&conn, "onepassword").unwrap(),
            entries(&["orca/a", "orca/b"])
        );
        assert!(load(&conn, "vault").unwrap().is_empty());
    }
}
