use std::ffi::OsString;
use std::path::PathBuf;
use std::time::Duration;

use super::*;

fn vars(pairs: &[(&str, &str)]) -> Vec<(OsString, OsString)> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).into(), (*v).into()))
        .collect()
}

fn load(entry: EntryPoint, pairs: &[(&str, &str)]) -> Result<OrcaEnv, EnvReport> {
    OrcaEnv::from_vars(entry, vars(pairs))
}

#[test]
fn every_declared_name_is_unique() {
    let mut names: Vec<&str> = DECLARED
        .iter()
        .map(|d| d.name)
        .chain(KNOWN.iter().copied())
        .collect();
    let total = names.len();
    names.sort_unstable();
    names.dedup();
    assert_eq!(names.len(), total);
}

#[test]
fn typed_values_parse_and_defaults_apply() {
    let env = load(
        EntryPoint::Daemon,
        &[
            ("HOME", "/home/orca"),
            ("ORCA_HTTP_PORT", "8080"),
            ("ORCA_DEV", "yes"),
            ("ORCA_PLUGIN_IDLE_TIMEOUT_SECS", "9"),
            ("LMSTUDIO_URL", "http://lm:1234/"),
            ("LC_ALL", "C.UTF-8"),
        ],
    )
    .unwrap();
    assert_eq!(env.home, Some(PathBuf::from("/home/orca")));
    assert_eq!(env.http_port, Some(8080));
    assert!(env.dev);
    assert_eq!(env.plugin_idle_timeout, Duration::from_secs(9));
    assert_eq!(env.plugin_permit_wait, Duration::from_mins(1));
    assert_eq!(env.plugin_invoke_threads.get(), 32);
    assert_eq!(env.lmstudio_url, "http://lm:1234");
    assert_eq!(env.ollama_url, "http://localhost:11434");
    assert_eq!(env.https_port, None);
    assert_eq!(
        env.locale,
        [("LC_ALL".to_owned(), OsString::from("C.UTF-8"))]
    );
}

#[test]
fn an_empty_value_counts_as_unset() {
    let env = load(EntryPoint::Tool, &[("ORCA_HTTP_PORT", "")]).unwrap();
    assert_eq!(env.http_port, None);
}

#[test]
fn a_missing_required_variable_refuses_to_start() {
    let report = load(EntryPoint::Daemon, &[]).unwrap_err();
    assert_eq!(
        report.problems,
        [Problem::Missing {
            name: "HOME",
            expected: "a filesystem path",
            entry: EntryPoint::Daemon,
        }]
    );
    assert!(
        report
            .to_string()
            .contains("HOME: required by the daemon but not set")
    );
}

#[test]
fn requirements_are_per_entry_point() {
    assert!(load(EntryPoint::Tool, &[]).is_ok());
    let plugin = load(EntryPoint::Plugin, &[]).unwrap_err();
    assert_eq!(plugin.problems.len(), 1);
    assert!(plugin.to_string().contains("ORCA_PLUGIN_SOCKET"));
    let dumping = load(EntryPoint::Tool, &[("ORCA_PLUGIN_DUMP_MANIFEST", "1")]).unwrap();
    assert!(dumping.plugin_dump_manifest);
    assert!(dumping.require(EntryPoint::Plugin).is_err());
}

#[test]
fn a_malformed_value_is_an_error_not_a_default() {
    let report = load(
        EntryPoint::Tool,
        &[
            ("ORCA_HTTP_PORT", "eighty"),
            ("ORCA_PLUGIN_MAX_INVOKE_SECS", "0"),
        ],
    )
    .unwrap_err();
    assert_eq!(
        report.problems,
        [
            Problem::Malformed {
                name: "ORCA_HTTP_PORT",
                expected: "a TCP port (1-65535)",
            },
            Problem::Malformed {
                name: "ORCA_PLUGIN_MAX_INVOKE_SECS",
                expected: "a positive whole number of seconds",
            },
        ]
    );
}

#[test]
fn an_unknown_orca_variable_suggests_the_nearest_name() {
    let report = load(
        EntryPoint::Tool,
        &[("ORCA_HTTP_PROT", "80"), ("ORCA_QQQQQQQQQQQQQQ", "1")],
    )
    .unwrap_err();
    assert_eq!(
        report.problems,
        [
            Problem::Unknown {
                name: "ORCA_HTTP_PROT".to_owned(),
                suggestion: Some("ORCA_HTTP_PORT"),
            },
            Problem::Unknown {
                name: "ORCA_QQQQQQQQQQQQQQ".to_owned(),
                suggestion: None,
            },
        ]
    );
    assert!(report.to_string().contains("did you mean ORCA_HTTP_PORT?"));
}

#[test]
fn known_but_unread_names_and_foreign_variables_are_accepted() {
    assert!(
        load(
            EntryPoint::Tool,
            &[("ORCA_RELEASE_TOKEN", "x"), ("EDITOR", "vi")]
        )
        .is_ok()
    );
}

#[test]
fn every_problem_is_reported_together() {
    let report = load(
        EntryPoint::Daemon,
        &[
            ("ORCA_MESH_PORT", "70000"),
            ("ORCA_DEVV", "1"),
            ("ORCA_DEV", "maybe"),
        ],
    )
    .unwrap_err();
    assert_eq!(report.problems.len(), 4);
    let text = report.to_string();
    assert!(text.starts_with("environment has 4 problems:"));
    for name in ["ORCA_MESH_PORT", "ORCA_DEVV", "ORCA_DEV:", "HOME"] {
        assert!(text.contains(name), "{name} missing from {text}");
    }
}

#[test]
fn secret_values_never_appear_in_errors_or_debug() {
    let secret = "hunter2-very-secret";
    let report = load(
        EntryPoint::Daemon,
        &[("ORCA_HTTP_PORT", secret), ("ORCA_TOKEN_2", secret)],
    )
    .unwrap_err();
    assert!(!report.to_string().contains(secret));
    assert!(!format!("{report:?}").contains(secret));
    let env = load(EntryPoint::Tool, &[("ORCA_TOKEN", secret)]).unwrap();
    assert_eq!(
        env.token.as_ref().map(|t| t.expose_secret().as_str()),
        Some(secret)
    );
    assert!(!format!("{env:?}").contains(secret));
}

#[test]
fn secret_kinds_are_marked() {
    let secrets: Vec<&str> = DECLARED
        .iter()
        .filter(|d| d.secret)
        .map(|d| d.name)
        .collect();
    for name in [
        "GITHUB_TOKEN",
        "ORCA_TOKEN",
        "ORCA_JOIN_TOKEN",
        "PBS_PASSWORD",
    ] {
        assert!(secrets.contains(&name), "{name}");
    }
}

fn names(child: ChildEnv) -> Vec<String> {
    let mut names: Vec<String> = child
        .into_vars()
        .into_iter()
        .filter_map(|(k, _)| k.into_string().ok())
        .collect();
    names.sort();
    names
}

#[test]
fn a_plugin_child_gets_its_allowlist_and_no_secrets() {
    let env = load(
        EntryPoint::Tool,
        &[
            ("PATH", "/usr/bin"),
            ("LC_ALL", "C.UTF-8"),
            ("https_proxy", "http://p"),
            ("ORCA_OP_BIN", "/opt/op"),
            ("TERM", "xterm"),
            ("ANTHROPIC_API_KEY", "sk"),
            ("GITHUB_TOKEN", "gh"),
            ("ORCA_TOKEN", "t"),
            ("ORCA_MCP_TOKEN", "t"),
            ("ORCA_OAUTH_CLIENT_SECRET", "s"),
            ("EDITOR", "vi"),
        ],
    )
    .unwrap();
    assert_eq!(
        names(env.plugin_child_env()),
        ["LC_ALL", "ORCA_OP_BIN", "PATH", "https_proxy"]
    );
}

#[test]
fn a_secrets_run_child_gets_only_process_basics() {
    let env = load(
        EntryPoint::Tool,
        &[
            ("PATH", "/usr/bin"),
            ("HOME", "/home/orca"),
            ("TERM", "xterm"),
            ("SHELL", "/bin/zsh"),
            ("LC_CTYPE", "C"),
            ("ORCA_TOKEN", "t"),
            ("ORCA_OP_BIN", "/opt/op"),
            ("https_proxy", "http://p"),
        ],
    )
    .unwrap();
    assert_eq!(
        names(env.secrets_run_child_env()),
        ["HOME", "LC_CTYPE", "PATH", "SHELL", "TERM"]
    );
}

#[test]
fn home_is_required_by_the_daemon_only() {
    assert!(load(EntryPoint::Cli, &[]).is_ok());
    assert!(load(EntryPoint::Daemon, &[("HOME", "/home/orca")]).is_ok());
    assert!(load(EntryPoint::Daemon, &[]).is_err());
}

#[cfg(unix)]
#[test]
fn pass_through_variables_accept_any_bytes() {
    use std::os::unix::ffi::OsStringExt;
    let raw = OsString::from_vec(vec![0xff, 0xfe]);
    let env = OrcaEnv::from_vars(
        EntryPoint::Tool,
        [
            ("LANG".into(), raw.clone()),
            ("TERM".into(), raw.clone()),
            ("USER".into(), raw.clone()),
        ],
    )
    .unwrap();
    assert_eq!(env.lang, Some(raw));
}

#[test]
fn a_model_url_without_a_scheme_is_malformed() {
    let report = load(EntryPoint::Tool, &[("LMSTUDIO_URL", "localhost:1234")]).unwrap_err();
    assert_eq!(
        report.problems,
        [Problem::Malformed {
            name: "LMSTUDIO_URL",
            expected: "an http:// or https:// URL",
        }]
    );
}

fn orca_names_in(path: &std::path::Path, out: &mut Vec<(String, PathBuf)>) {
    let Ok(text) = std::fs::read_to_string(path) else {
        return;
    };
    let bytes = text.as_bytes();
    let word = |b: u8| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_';
    for (start, _) in text.match_indices("ORCA_") {
        if start > 0 && bytes.get(start - 1).copied().is_some_and(word) {
            continue;
        }
        let len = bytes
            .get(start..)
            .unwrap_or_default()
            .iter()
            .take_while(|b| word(**b))
            .count();
        let name = text
            .get(start..start + len)
            .unwrap_or_default()
            .trim_end_matches('_');
        out.push((name.to_owned(), path.to_path_buf()));
    }
}

fn scan(dir: &std::path::Path, out: &mut Vec<(String, PathBuf)>) {
    const EXTENSIONS: &[&str] = &[
        "sh", "yml", "yaml", "toml", "plist", "service", "tpl", "env",
    ];
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name();
        if path.is_dir() {
            if name != "target" && name != "node_modules" && name != ".git" {
                scan(&path, out);
            }
        } else if dir.ends_with(".githooks")
            || path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| EXTENSIONS.contains(&e))
        {
            orca_names_in(&path, out);
        }
    }
}

#[test]
fn every_orca_name_the_repo_exports_is_declared() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut found = Vec::new();
    for top in [
        ".github",
        ".githooks",
        ".cargo",
        ".config",
        "scripts",
        "projects",
    ] {
        scan(&root.join(top), &mut found);
    }
    assert!(found.len() > 10, "the scan found almost nothing: {found:?}");
    let undeclared: Vec<_> = found
        .into_iter()
        .filter(|(name, _)| {
            !DECLARED.iter().any(|d| d.name == name) && !KNOWN.contains(&name.as_str())
        })
        .collect();
    assert!(
        undeclared.is_empty(),
        "undeclared ORCA_* names: {undeclared:?}"
    );
}

#[test]
fn tmp_dir_is_tmpdir_or_the_platform_default() {
    let set = load(EntryPoint::Tool, &[("TMPDIR", "/var/tmp/x")]).unwrap();
    assert_eq!(set.tmp_dir(), PathBuf::from("/var/tmp/x"));
    assert_eq!(OrcaEnv::default().tmp_dir(), PathBuf::from("/tmp"));
}
