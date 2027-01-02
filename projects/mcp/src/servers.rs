use anyhow::Result;
use db::table::{Json, Table, Where};
use std::collections::HashMap;

#[orca::object(table = "mcp_servers")]
#[derive(Debug, Clone)]
pub struct ServerRow {
    #[orca(key)]
    pub name: String,
    pub command: String,
    #[orca(default = "[]")]
    pub args: Json<Vec<String>>,
    #[orca(default = "{}")]
    pub env: Json<HashMap<String, String>>,
    #[orca(default = true)]
    pub enabled: bool,
    #[orca(default = now)]
    pub created_at: String,
}

pub fn enabled() -> Result<Vec<ServerRow>> {
    let mut rows = Table::<ServerRow>::matching(
        &Where::<ServerRow>::new().is(ServerRowColumn::Enabled, &true)?,
    )?;
    rows.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(rows)
}

pub fn upsert(server: &ServerRow) -> Result<()> {
    Table::<ServerRow>::upsert(server)
}

pub fn remove(name: &str) -> Result<bool> {
    Table::<ServerRow>::delete(name)
}

#[cfg(test)]
#[must_use]
pub fn row(name: &str, command: &str, args: Vec<String>) -> ServerRow {
    ServerRow {
        name: name.into(),
        command: command.into(),
        args: Json(args),
        env: Json(HashMap::new()),
        enabled: true,
        created_at: String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upsert_replaces_and_remove_deletes() {
        let dir = std::env::temp_dir().join(format!("orca-mcp-servers-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        db::with_thread_db_path(&dir.join("orca.db"), || {
            upsert(&row("s", "cmd1", vec!["a.js".into()])).unwrap();
            upsert(&row("s", "cmd2", vec![])).unwrap();
            let rows = enabled().unwrap();
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].command, "cmd2");
            assert!(remove("s").unwrap());
            assert!(!remove("s").unwrap());
            assert!(enabled().unwrap().is_empty());
        });
        drop(std::fs::remove_dir_all(&dir));
    }
}
