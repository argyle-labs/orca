mod report;
mod value;

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fmt;
use std::time::Duration;

pub use report::{EnvReport, Problem};
use value::Kind;
pub use value::Secret;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryPoint {
    Daemon,
    Cli,
    Plugin,
    Tool,
}

impl fmt::Display for EntryPoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Daemon => "the daemon",
            Self::Cli => "the CLI",
            Self::Plugin => "a plugin process",
            Self::Tool => "this tool",
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Declaration {
    pub name: &'static str,
    pub expected: &'static str,
    pub secret: bool,
    pub defaulted: bool,
    pub required: &'static [EntryPoint],
}

struct Raw(BTreeMap<OsString, OsString>);

impl Raw {
    fn new(vars: impl IntoIterator<Item = (OsString, OsString)>) -> Self {
        Self(vars.into_iter().filter(|(_, v)| !v.is_empty()).collect())
    }

    fn take(&mut self, name: &str) -> Option<OsString> {
        self.0.remove(std::ffi::OsStr::new(name))
    }

    fn take_prefix(&mut self, prefix: &str) -> Vec<(String, OsString)> {
        let (taken, rest): (BTreeMap<_, _>, BTreeMap<_, _>) = std::mem::take(&mut self.0)
            .into_iter()
            .partition(|(k, _)| k.to_str().is_some_and(|k| k.starts_with(prefix)));
        self.0 = rest;
        taken
            .into_iter()
            .filter_map(|(k, v)| Some((k.into_string().ok()?, v)))
            .collect()
    }

    fn unknown_orca(&self) -> Vec<String> {
        self.0
            .keys()
            .filter_map(|k| k.to_str())
            .filter(|k| k.starts_with("ORCA_") && !KNOWN.contains(k))
            .map(str::to_owned)
            .collect()
    }
}

macro_rules! declare {
    (@ty $kind:ident) => { Option<<value::$kind as Kind>::Out> };
    (@ty $kind:ident, $default:expr) => { <value::$kind as Kind>::Out };
    (@absent) => { None };
    (@absent $default:expr) => { $default };
    (@present $v:ident) => { Some($v) };
    (@present $v:ident, $default:expr) => { $v };
    (@defaulted) => { false };
    (@defaulted $default:expr) => { true };
    ($( $field:ident : $kind:ident = $name:literal $(=> $default:expr)? $(, required [$($entry:ident),+])? ; )*) => {
        #[derive(Debug, Clone)]
        pub struct OrcaEnv {
            $( pub $field: declare!(@ty $kind $(, $default)?), )*
            pub locale: Vec<(String, OsString)>,
            set: BTreeSet<&'static str>,
        }

        impl Default for OrcaEnv {
            fn default() -> Self {
                Self {
                    $( $field: declare!(@absent $($default)?), )*
                    locale: Vec::new(),
                    set: BTreeSet::new(),
                }
            }
        }

        pub const DECLARED: &[Declaration] = &[$(
            Declaration {
                name: $name,
                expected: <value::$kind as Kind>::EXPECTED,
                secret: <value::$kind as Kind>::SECRET,
                defaulted: declare!(@defaulted $($default)?),
                required: &[$($(EntryPoint::$entry),+)?],
            },
        )*];

        impl OrcaEnv {
            fn parse_declared(raw: &mut Raw, problems: &mut Vec<Problem>) -> Self {
                let mut set = BTreeSet::new();
                Self {
                    $( $field: match raw.take($name) {
                        None => declare!(@absent $($default)?),
                        Some(v) => {
                            set.insert($name);
                            if let Some(parsed) = <value::$kind as Kind>::parse(&v) {
                                declare!(@present parsed $(, $default)?)
                            } else {
                                problems.push(Problem::Malformed {
                                    name: $name,
                                    expected: <value::$kind as Kind>::EXPECTED,
                                });
                                declare!(@absent $($default)?)
                            }
                        }
                    }, )*
                    locale: raw.take_prefix("LC_"),
                    set,
                }
            }
        }
    };
}

declare! {
    home: Path = "HOME", required [Daemon, Cli];
    path: Os = "PATH";
    user: Text = "USER";
    logname: Text = "LOGNAME";
    tmpdir: Path = "TMPDIR";
    lang: Text = "LANG";
    tz: Text = "TZ";
    term: Text = "TERM";
    shell: Path = "SHELL";
    sudo_uid: Id = "SUDO_UID";
    https_proxy: Text = "HTTPS_PROXY";
    http_proxy: Text = "HTTP_PROXY";
    no_proxy: Text = "NO_PROXY";
    all_proxy: Text = "ALL_PROXY";
    https_proxy_lower: Text = "https_proxy";
    http_proxy_lower: Text = "http_proxy";
    no_proxy_lower: Text = "no_proxy";
    all_proxy_lower: Text = "all_proxy";
    ssl_cert_file: Path = "SSL_CERT_FILE";
    ssl_cert_dir: Path = "SSL_CERT_DIR";
    rust_log: Text = "RUST_LOG";
    rust_backtrace: Text = "RUST_BACKTRACE";
    docker_config: Path = "DOCKER_CONFIG";
    docker_host: Text = "DOCKER_HOST";
    docker_context: Text = "DOCKER_CONTEXT";
    docker_tls_verify: Text = "DOCKER_TLS_VERIFY";
    docker_cert_path: Path = "DOCKER_CERT_PATH";
    nut_upsd_host: Text = "NUT_UPSD_HOST";
    github_token: Token = "GITHUB_TOKEN";
    anthropic_api_key: Token = "ANTHROPIC_API_KEY";
    github_oauth_client_id: Text = "GITHUB_OAUTH_CLIENT_ID";
    atlassian_oauth_client_id: Text = "ATLASSIAN_OAUTH_CLIENT_ID";
    atlassian_oauth_client_secret: Token = "ATLASSIAN_OAUTH_CLIENT_SECRET";
    lmstudio_url: Url = "LMSTUDIO_URL" => "http://localhost:1234".to_owned();
    ollama_url: Url = "OLLAMA_URL" => "http://localhost:11434".to_owned();
    dotfiles_root: Path = "DOTFILES_ROOT";
    pbs_repository: Text = "PBS_REPOSITORY";
    pbs_password: Token = "PBS_PASSWORD";
    pbs_fingerprint: Text = "PBS_FINGERPRINT";
    cargo: Path = "CARGO";
    cargo_home: Path = "CARGO_HOME";
    cargo_build_target: Text = "CARGO_BUILD_TARGET";
    cargo_manifest_dir: Path = "CARGO_MANIFEST_DIR";
    cargo_target_tmpdir: Path = "CARGO_TARGET_TMPDIR";
    cargo_encoded_rustflags: Text = "CARGO_ENCODED_RUSTFLAGS";
    out_dir: Path = "OUT_DIR";
    nextest: Present = "NEXTEST" => false;
    nextest_run_id: Present = "NEXTEST_RUN_ID" => false;
    nextest_bin_exe_orca: Path = "NEXTEST_BIN_EXE_orca";
    jellyfin_cdylib: Path = "JELLYFIN_CDYLIB";
    orca_home: Path = "ORCA_HOME";
    config: Path = "ORCA_CONFIG";
    db_path: Path = "ORCA_DB_PATH";
    specs_dir: Path = "ORCA_SPECS_DIR";
    code_root: Path = "ORCA_CODE_ROOT";
    agents_dir: Path = "ORCA_AGENTS_DIR";
    http_port: Port = "ORCA_HTTP_PORT";
    https_port: Port = "ORCA_HTTPS_PORT";
    mesh_port: Port = "ORCA_MESH_PORT";
    daemon_url: Url = "ORCA_DAEMON_URL";
    token: Token = "ORCA_TOKEN";
    mcp_token: Token = "ORCA_MCP_TOKEN";
    join_token: Token = "ORCA_JOIN_TOKEN";
    log: Text = "ORCA_LOG";
    profile: Text = "ORCA_PROFILE";
    dev: Flag = "ORCA_DEV" => false;
    dev_parent_pid: Id = "ORCA_DEV_PARENT_PID";
    dev_overlay: Present = "ORCA_DEV_OVERLAY" => false;
    test_fast_kdf: Present = "ORCA_TEST_FAST_KDF" => false;
    privileged_refuse: Present = "ORCA_PRIVILEGED_REFUSE" => false;
    hook_test_child: Text = "ORCA_HOOK_TEST_CHILD";
    codesign_identity: Text = "ORCA_CODESIGN_IDENTITY";
    codesign_require_identity: Flag = "ORCA_CODESIGN_REQUIRE_IDENTITY" => false;
    rss_ceiling_mb: Megabytes = "ORCA_RSS_CEILING_MB";
    dns_expected_nameserver: Ip = "ORCA_DNS_EXPECTED_NAMESERVER";
    dns_expected_search_domain: Text = "ORCA_DNS_EXPECTED_SEARCH_DOMAIN";
    router_guard_ip: Ip = "ORCA_ROUTER_GUARD_IP";
    plugin_socket: Path = "ORCA_PLUGIN_SOCKET", required [Plugin];
    plugin_dump_manifest: Present = "ORCA_PLUGIN_DUMP_MANIFEST" => false;
    plugin_dump_surface: Present = "ORCA_PLUGIN_DUMP_SURFACE" => false;
    plugin_instrument: Flag = "ORCA_PLUGIN_INSTRUMENT" => false;
    plugin_permit_wait: Seconds = "ORCA_PLUGIN_PERMIT_WAIT_SECS" => Duration::from_mins(1);
    plugin_idle_timeout: Seconds = "ORCA_PLUGIN_IDLE_TIMEOUT_SECS" => Duration::from_mins(5);
    plugin_max_invoke: Seconds = "ORCA_PLUGIN_MAX_INVOKE_SECS" => Duration::from_hours(1);
    unit_resolve_timeout: Seconds = "ORCA_UNIT_RESOLVE_TIMEOUT_SECS" => Duration::from_secs(15);
    plugin_invoke_threads: Count = "ORCA_PLUGIN_INVOKE_THREADS" => std::num::NonZeroUsize::MIN.saturating_add(31);
    bin: Path = "ORCA_BIN";
    caller_uid: Id = "ORCA_CALLER_UID";
    op_bin: Path = "ORCA_OP_BIN";
    rclone_bin: Path = "ORCA_RCLONE_BIN";
    pbs_storage: Text = "ORCA_PBS_STORAGE";
    pbs_client_image: Text = "ORCA_PBS_CLIENT_IMAGE";
    pbs_image: Text = "ORCA_PBS_IMAGE";
    pbs_volume_root: Path = "ORCA_PBS_VOLUME_ROOT";
    docker_backup_roots: Text = "ORCA_DOCKER_BACKUP_ROOTS";
    docker_managed_roots: Text = "ORCA_DOCKER_MANAGED_ROOTS";
    gitea_runner_release_source: Text = "ORCA_GITEA_RUNNER_RELEASE_SOURCE";
    gitea_runner_release_hosts: Text = "ORCA_GITEA_RUNNER_RELEASE_HOSTS";
    gitea_runner_plaintext_origins: Text = "ORCA_GITEA_RUNNER_PLAINTEXT_ORIGINS";
    unraid_icon_hosts: Text = "ORCA_UNRAID_ICON_HOSTS";
    sig_asset: Path = "ORCA_SIG_ASSET";
    sig_plugin: Text = "ORCA_SIG_PLUGIN";
}

pub const KNOWN: &[&str] = &[
    "ORCA_ADMIN_PUBKEY",
    "ORCA_API",
    "ORCA_CODESIGN_IDENTIFIER",
    "ORCA_CODESIGN_KEYCHAIN",
    "ORCA_CODESIGN_KEYCHAIN_PASSWORD",
    "ORCA_CODESIGN_P12_PASSWORD",
    "ORCA_DEV_SETUP",
    "ORCA_DEV_SETUP_ONLY",
    "ORCA_FETCH_TOKEN",
    "ORCA_FORBIDDEN_IP_PATTERNS",
    "ORCA_FROM_FILE",
    "ORCA_HOME_DIR",
    "ORCA_HOME_TARGET",
    "ORCA_INSTALL_DIR",
    "ORCA_OAUTH_CLIENT_SECRET",
    "ORCA_PRERELEASE",
    "ORCA_PREPUSH_SKIP_FRESH",
    "ORCA_RELEASE_LIB_SOURCED",
    "ORCA_RELEASE_TOKEN",
    "ORCA_RELEASE_VERSION",
    "ORCA_SERVICE_BIN",
    "ORCA_SKIP_SHA",
    "ORCA_TAG",
    "ORCA_TARGET",
    "ORCA_TEST_ENV",
    "ORCA_TEST_SECRET",
    "ORCA_USER",
    "ORCA_VERSION",
];

impl OrcaEnv {
    pub fn load(entry: EntryPoint) -> Result<Self, EnvReport> {
        Self::from_vars(entry, std::env::vars_os())
    }

    pub fn from_vars(
        entry: EntryPoint,
        vars: impl IntoIterator<Item = (OsString, OsString)>,
    ) -> Result<Self, EnvReport> {
        let mut raw = Raw::new(vars);
        let mut problems = Vec::new();
        let env = Self::parse_declared(&mut raw, &mut problems);
        problems.extend(env.missing_for(entry));
        problems.extend(raw.unknown_orca().into_iter().map(|name| {
            let suggestion = report::nearest(
                &name,
                DECLARED
                    .iter()
                    .map(|d| d.name)
                    .chain(KNOWN.iter().copied())
                    .filter(|n| n.starts_with("ORCA_")),
            );
            Problem::Unknown { name, suggestion }
        }));
        if problems.is_empty() {
            Ok(env)
        } else {
            Err(EnvReport { problems })
        }
    }

    pub fn require(&self, entry: EntryPoint) -> Result<(), EnvReport> {
        let problems = self.missing_for(entry);
        if problems.is_empty() {
            Ok(())
        } else {
            Err(EnvReport { problems })
        }
    }

    fn missing_for(&self, entry: EntryPoint) -> Vec<Problem> {
        DECLARED
            .iter()
            .filter(|d| d.required.contains(&entry) && !self.set.contains(d.name))
            .map(|d| Problem::Missing {
                name: d.name,
                expected: d.expected,
                entry,
            })
            .collect()
    }
}

#[cfg(test)]
mod tests;
