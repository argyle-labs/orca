use std::ffi::OsString;
use std::path::PathBuf;

use crate::OrcaEnv;

#[derive(Debug, Default)]
pub struct ChildEnv(Vec<(OsString, OsString)>);

impl ChildEnv {
    fn text(&mut self, name: &str, value: Option<&String>) -> &mut Self {
        if let Some(v) = value {
            self.0.push((name.into(), v.into()));
        }
        self
    }

    fn path(&mut self, name: &str, value: Option<&PathBuf>) -> &mut Self {
        if let Some(v) = value {
            self.0.push((name.into(), v.into()));
        }
        self
    }

    fn os(&mut self, name: &str, value: Option<&OsString>) -> &mut Self {
        if let Some(v) = value {
            self.0.push((name.into(), v.clone()));
        }
        self
    }

    fn locale(&mut self, env: &OrcaEnv) -> &mut Self {
        self.0.extend(
            env.locale
                .iter()
                .map(|(name, value)| (name.into(), value.clone())),
        );
        self
    }

    fn basics(&mut self, env: &OrcaEnv) -> &mut Self {
        self.os("PATH", env.path.as_ref())
            .path("HOME", env.home.as_ref())
            .path("TMPDIR", env.tmpdir.as_ref())
            .os("USER", env.user.as_ref())
            .os("LOGNAME", env.logname.as_ref())
            .os("LANG", env.lang.as_ref())
            .os("TZ", env.tz.as_ref())
            .locale(env)
    }

    fn network(&mut self, env: &OrcaEnv) -> &mut Self {
        self.os("HTTPS_PROXY", env.https_proxy.as_ref())
            .os("HTTP_PROXY", env.http_proxy.as_ref())
            .os("NO_PROXY", env.no_proxy.as_ref())
            .os("ALL_PROXY", env.all_proxy.as_ref())
            .os("https_proxy", env.https_proxy_lower.as_ref())
            .os("http_proxy", env.http_proxy_lower.as_ref())
            .os("no_proxy", env.no_proxy_lower.as_ref())
            .os("all_proxy", env.all_proxy_lower.as_ref())
            .path("SSL_CERT_FILE", env.ssl_cert_file.as_ref())
            .path("SSL_CERT_DIR", env.ssl_cert_dir.as_ref())
    }

    #[must_use]
    pub fn get(&self, name: &str) -> Option<String> {
        self.0
            .iter()
            .find(|(k, _)| k == name)
            .and_then(|(_, v)| v.to_str().map(str::to_owned))
    }

    #[must_use]
    pub fn into_vars(self) -> Vec<(OsString, OsString)> {
        self.0
    }
}

impl OrcaEnv {
    #[must_use]
    pub fn plugin_child_env(&self) -> ChildEnv {
        let mut child = ChildEnv::default();
        child
            .basics(self)
            .network(self)
            .text("ORCA_LOG", self.log.as_ref())
            .os("RUST_LOG", self.rust_log.as_ref())
            .os("RUST_BACKTRACE", self.rust_backtrace.as_ref())
            .path("ORCA_HOME", self.orca_home.as_ref())
            .path(utils::home::ENV_ORCA_DB_PATH, self.db_path.as_ref())
            .path("ORCA_OP_BIN", self.op_bin.as_ref())
            .path("ORCA_RCLONE_BIN", self.rclone_bin.as_ref())
            .text("ORCA_PBS_IMAGE", self.pbs_image.as_ref())
            .path("ORCA_PBS_VOLUME_ROOT", self.pbs_volume_root.as_ref())
            .text(
                "ORCA_DOCKER_BACKUP_ROOTS",
                self.docker_backup_roots.as_ref(),
            )
            .text(
                "ORCA_DOCKER_MANAGED_ROOTS",
                self.docker_managed_roots.as_ref(),
            )
            .text(
                "ORCA_GITEA_RUNNER_RELEASE_SOURCE",
                self.gitea_runner_release_source.as_ref(),
            )
            .text(
                "ORCA_GITEA_RUNNER_RELEASE_HOSTS",
                self.gitea_runner_release_hosts.as_ref(),
            )
            .text(
                "ORCA_GITEA_RUNNER_PLAINTEXT_ORIGINS",
                self.gitea_runner_plaintext_origins.as_ref(),
            )
            .text("ORCA_UNRAID_ICON_HOSTS", self.unraid_icon_hosts.as_ref())
            .text("ORCA_OP_WRITE_VAULTS", self.op_write_vaults.as_ref())
            .path("DOCKER_CONFIG", self.docker_config.as_ref())
            .os("DOCKER_HOST", self.docker_host.as_ref())
            .os("DOCKER_CONTEXT", self.docker_context.as_ref())
            .os("DOCKER_TLS_VERIFY", self.docker_tls_verify.as_ref())
            .path("DOCKER_CERT_PATH", self.docker_cert_path.as_ref())
            .os("NUT_UPSD_HOST", self.nut_upsd_host.as_ref());
        child
    }

    #[must_use]
    pub fn network_tool_child_env(&self) -> ChildEnv {
        let mut child = ChildEnv::default();
        child.basics(self).network(self);
        child
    }

    #[must_use]
    pub fn secrets_run_child_env(&self) -> ChildEnv {
        let mut child = ChildEnv::default();
        child
            .basics(self)
            .os("TERM", self.term.as_ref())
            .path("SHELL", self.shell.as_ref());
        child
    }
}
