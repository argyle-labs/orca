pub const APP_NAME: &str = "orca";
pub const APP_MCP_SERVER: &str = "orca";
pub const APP_MCP_SERVER_LEGACY: &str = "orca-local";
pub const APP_DB_FILE: &str = "orca.db";
pub use utils::home::APP_STATE_DIR;
pub const APP_PLIST_LABEL: &str = "com.orca.daemon";
pub const APP_LOGS_SUBDIR: &str = "logs";
pub const APP_PLUGINS_SUBDIR: &str = "plugins";

pub const APP_DAEMON_JSONL_FILE: &str = "daemon.jsonl";

pub const APP_DAEMON_STDERR_FILE: &str = "daemon.stderr.log";

pub const APP_DAEMON_LOG_FILE_LEGACY: &str = "daemon.log";
pub const APP_REPO_URL: &str = "https://github.com/argyle-labs/orca";
pub const APP_REPO_API_URL: &str = "https://api.github.com/repos/argyle-labs/orca";
pub const APP_REPO_GITEA_API_URL: &str = "https://gitea.scottkey.me/api/v1/repos/argyle-labs/orca";
pub const PLUGIN_SOURCE_GITEA_HOST: &str = "gitea.scottkey.me";
pub const PLUGIN_SOURCE_GITHUB_HOST: &str = "github.com";
pub const PLUGIN_SOURCE_ORG: &str = "argyle-labs";
pub const PLUGIN_SOURCE_PUBLIC_KEY: &str =
    "RWTVrqFS7EuVqssBkmxckIHagYOZcLz4beDvFcAxtiDSqqVvl3fjobl4";
pub const APP_SYSTEMD_SERVICE: &str = "orca-daemon";
pub const APP_SYSTEMD_SERVICE_LEGACY: &str = "orca";
pub const APP_KEYRING_SERVICE: &str = "orca";
pub const APP_PKI_DIR: &str = "pki";
pub const APP_PLUGIN_PORT: u16 = 12002;

pub const APP_REST_HTTP_PORT: u16 = 12000;

pub const APP_REST_HTTPS_PORT: u16 = 12443;

pub const APP_PROFILES_DIR: &str = "profiles";

pub const LOCAL_USER: &str = "local";
