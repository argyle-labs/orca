#[orca::object(copy, rename_all = "lowercase")]
pub enum FsNodeKind {
    File,
    Dir,
}

#[orca::object(omit_empty, verbatim, no_clone)]
pub struct FsEntry {
    pub name: String,
    pub path: String,
    #[orca(rename = "type")]
    pub kind: FsNodeKind,
    pub size: Option<u64>,
}

#[orca::object(omit_empty, verbatim, no_clone)]
pub struct FsTreeNode {
    pub name: String,
    pub path: String,
    #[orca(rename = "type")]
    pub kind: FsNodeKind,
    pub order: Option<u32>,
    pub children: Option<Vec<Self>>,
}

#[orca::object(verbatim, no_clone)]
pub struct FsSearchMatch {
    pub line: u32,
    pub text: String,
}

#[orca::object(verbatim, no_clone)]
pub struct FsSearchHit {
    pub root: String,
    pub path: String,
    pub matches: Vec<FsSearchMatch>,
}

#[orca::object(aliases = snake, no_clone)]
pub struct FsRootEntry {
    pub name: String,
    pub path: String,
    #[orca(optional)]
    pub description: Option<String>,
    pub enabled: bool,
    pub exists: bool,
    pub file_count: u32,
}

#[orca::object(args, verbatim, no_clone, no_default)]
pub struct FsListArgs {
    #[arg(long)]
    #[orca(
        optional,
        description = "Named root alias (e.g. \"orca\", \"docs\"). Omit to address path absolutely."
    )]
    #[arg(help = "Named root alias (e.g. \"orca\", \"docs\"). Omit to address path absolutely.")]
    pub root: Option<String>,
    #[orca(
        default,
        description = "Path within root, or absolute / `~/`-prefixed when no root."
    )]
    #[arg(help = "Path within root, or absolute / `~/`-prefixed when no root")]
    pub path: String,
    #[arg(long)]
    #[orca(description = "Max items to return this page (clamped to [1, 200]; default 50).")]
    #[arg(help = "Max items to return this page (clamped to [1, 200]; default 50)")]
    pub limit: Option<u32>,
    #[arg(long)]
    #[orca(
        description = "Opaque cursor from a previous page's `nextCursor`. Omit for the first page."
    )]
    #[arg(help = "Opaque cursor from a previous page's `nextCursor`. Omit for the first page.")]
    pub cursor: Option<String>,
}

#[orca::object(omit_empty, default, no_clone)]
#[orca(default)]
pub struct FsListOutput {
    #[orca(description = "Populated when listing a directory (path supplied).")]
    pub entries: Vec<FsEntry>,
    #[orca(description = "Populated when listing registered roots (no path/root supplied).")]
    pub roots: Vec<FsRootEntry>,
    #[orca(description = "Populated alongside `roots` — global ignore patterns.")]
    pub ignore_patterns: Vec<String>,
    #[orca(
        description = "Opaque cursor for the next page of `entries`, or absent on the last page."
    )]
    pub next_cursor: Option<String>,
    #[orca(description = "Total entries across all pages.")]
    pub total: Option<u64>,
}

#[orca::object(args, verbatim, no_clone, no_default)]
pub struct FsTreeArgs {
    #[arg(long)]
    #[orca(
        optional,
        description = "Named root alias. When omitted, `path` must be absolute or `~/`-prefixed."
    )]
    #[arg(help = "Named root alias. When omitted, `path` must be absolute or `~/`-prefixed.")]
    pub root: Option<String>,
    #[orca(
        default,
        description = "Subpath within root, or absolute path. Empty means the root itself."
    )]
    #[arg(help = "Subpath within root, or absolute path. Empty means the root itself.")]
    pub path: String,
    #[orca(
        optional,
        description = "Pass `true` to skip compaction and return the raw layout."
    )]
    #[arg(help = "Pass `true` to skip compaction and return the raw layout")]
    pub raw: Option<bool>,
}

#[orca::object(verbatim, no_clone)]
pub struct FsTreeOutput {
    pub nodes: Vec<FsTreeNode>,
}

#[orca::object(args, verbatim, no_clone, no_default)]
pub struct FsReadArgs {
    #[arg(long)]
    #[orca(
        optional,
        description = "Named root alias. Omit to read by absolute path."
    )]
    #[arg(help = "Named root alias. Omit to read by absolute path.")]
    pub root: Option<String>,
    #[orca(description = "Path within root, or absolute path.")]
    #[arg(help = "Path within root, or absolute path")]
    pub path: String,
    #[arg(long)]
    #[orca(
        optional,
        description = "`\"llm\"` strips decorative markdown to reduce tokens. `\"raw\"` returns bytes as base64 (binary support is v2). Default: plain text."
    )]
    #[arg(
        help = "`\"llm\"` strips decorative markdown to reduce tokens. `\"raw\"` returns bytes as base64 (binary support is v2). Default: plain text."
    )]
    pub format: Option<String>,
}

#[orca::object(verbatim, no_clone)]
pub struct FsReadOutput {
    pub root: Option<String>,
    pub path: String,
    pub content: String,
}

#[orca::object(args, verbatim, no_clone, no_default)]
pub struct FsSearchArgs {
    #[orca(description = "Case-insensitive search term.")]
    #[arg(help = "Case-insensitive search term")]
    pub query: String,
    #[orca(
        optional,
        description = "Limit to one root (e.g. \"orca\"|\"docs\"). Default: search every registered root."
    )]
    #[arg(
        help = "Limit to one root (e.g. \"orca\"|\"docs\"). Default: search every registered root."
    )]
    pub root: Option<String>,
}

#[orca::object(no_clone)]
pub struct FsSearchOutput {
    pub query: String,
    pub hits: Vec<FsSearchHit>,
}

#[orca::object(args, verbatim, no_clone, no_default)]
pub struct FsStatArgs {
    #[arg(long)]
    #[orca(optional)]
    pub root: Option<String>,
    pub path: String,
}

#[orca::object(verbatim, no_clone)]
pub struct FsStatOutput {
    pub name: String,
    pub path: String,
    #[orca(rename = "type")]
    pub kind: FsNodeKind,
    pub size: u64,
    pub exists: bool,
}

#[orca::object(args, no_clone)]
#[orca(default)]
pub struct FsUpdateArgs {
    #[arg(long)]
    #[orca(description = "Write a file: provide `path` (absolute or `~/`-prefixed) + `content`.")]
    pub path: Option<String>,
    #[arg(long)]
    pub content: Option<String>,

    #[arg(long)]
    #[orca(
        description = "Register/update a root: provide `register_root_name` + `register_root_path` (+ optional `register_root_description`)."
    )]
    pub register_root_name: Option<String>,
    #[arg(long)]
    pub register_root_path: Option<String>,
    #[arg(long)]
    pub register_root_description: Option<String>,

    #[arg(long)]
    #[orca(description = "Add a global ignore pattern.")]
    pub add_ignore_pattern: Option<String>,

    #[arg(long)]
    #[orca(default)]
    #[orca(
        description = "Write the file even if the content does not parse as the format its extension declares. The escape hatch for repairing an already-broken file through an intermediate state; the forced write is logged at WARN and said so in the result."
    )]
    pub allow_unparseable: bool,
}

#[orca::object(default, no_clone)]
#[orca(default)]
pub struct FsUpdateOutput {
    pub applied: Vec<String>,
}

#[orca::object(args, no_clone)]
#[orca(default)]
pub struct FsDeleteArgs {
    #[arg(long)]
    #[orca(description = "Delete a file at `path` (absolute or `~/`-prefixed).")]
    pub path: Option<String>,

    #[arg(long)]
    #[orca(description = "Unregister a root by name.")]
    pub unregister_root: Option<String>,

    #[arg(long)]
    #[orca(description = "Remove a global ignore pattern.")]
    pub remove_ignore_pattern: Option<String>,
}

#[orca::object(default, no_clone)]
#[orca(default)]
pub struct FsDeleteOutput {
    pub applied: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use contract::config::Config;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;

    #[derive(clap::Parser)]
    struct ReadCli {
        #[command(flatten)]
        args: FsReadArgs,
    }

    #[test]
    fn read_takes_a_bare_path_when_no_root_is_given() {
        use clap::Parser;
        let cli = ReadCli::try_parse_from(["read", "/etc/hostname"]).unwrap();
        assert!(cli.args.root.is_none());
        assert_eq!(cli.args.path, "/etc/hostname");
        let cli = ReadCli::try_parse_from(["read", "--root", "docs", "a.md"]).unwrap();
        assert_eq!(cli.args.root.as_deref(), Some("docs"));
        assert_eq!(cli.args.path, "a.md");
    }

    fn process_home() -> PathBuf {
        contract::config::OrcaEnv::load(contract::config::EntryPoint::Tool)
            .unwrap()
            .home
            .unwrap()
    }

    fn ctx() -> contract::ToolCtx {
        let mut config = Config::sandboxed();
        config.env.home = Some(process_home());
        contract::ToolCtx::new(Arc::new(config))
    }

    fn scratch(tag: &str) -> PathBuf {
        let mut base = std::env::temp_dir();
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        base.push(format!("orca-files-tools-{tag}-{nanos}-{:p}", &base));
        std::fs::create_dir_all(&base).unwrap();
        register_root(&base);
        base
    }

    fn register_root(dir: &Path) {
        db::set_thread_db_path(Some(&format!("{}.db", dir.display())));
        let conn = db::open_default().unwrap();
        crate::docs::upsert_root(
            &conn,
            &crate::docs::RootRow {
                name: dir.file_name().unwrap().to_string_lossy().into_owned(),
                path: dir.to_string_lossy().into_owned(),
                description: None,
                enabled: true,
            },
        )
        .unwrap();
    }

    fn state_key() -> PathBuf {
        ctx().config.app_dir.join(".db_key")
    }

    fn assert_forbidden(err: &anyhow::Error) {
        let oe = err
            .downcast_ref::<contract::OrcaError>()
            .unwrap_or_else(|| panic!("not an OrcaError: {err}"));
        assert_eq!(oe.kind, contract::ErrorKind::Forbidden, "{oe}");
    }
}
