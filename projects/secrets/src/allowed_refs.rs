use anyhow::Result;
use db::table::Tx;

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

pub fn load(tx: Tx<'_>, backend: &str) -> Result<Vec<String>> {
    Ok(settings::get_in(tx, &setting_key(backend))?
        .map(|raw| parse(&raw))
        .unwrap_or_default())
}

pub fn store(tx: Tx<'_>, backend: &str, entries: &[String]) -> Result<()> {
    validate_backend_name(backend)?;
    validate(entries)?;
    settings::set_in(tx, &setting_key(backend), &entries.join(","))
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
        let dir = tempfile::tempdir().unwrap();
        db::with_thread_db_path(&dir.path().join("orca.db"), || {
            drop(db::open_default().unwrap());
            db::table::in_transaction(|tx| {
                store(tx, "onepassword", &entries(&["orca/a", "orca/b"]))?;
                assert_eq!(load(tx, "onepassword")?, entries(&["orca/a", "orca/b"]));
                assert!(load(tx, "vault")?.is_empty());
                Ok(())
            })
            .unwrap();
        });
    }
}
