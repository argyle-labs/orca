# Environment variables

The `orca-env` crate (`projects/env`) is the only code that reads the process
environment. It declares every variable orca uses exactly once, as a typed,
validated field of `OrcaEnv`. Each entry point reads the environment once, at
startup, with `OrcaEnv::load(EntryPoint)`; nothing else calls `std::env`, and
clippy enforces that.

## How values reach code

There is no lookup by name. Each entry point loads one `OrcaEnv` and hands it
on:

- `Config` carries the `OrcaEnv` and the values resolved from it (state dir,
  database path, ports, model URLs). Tools reach it through `ToolCtx`.
- Code without a `ToolCtx` takes the field it needs as a parameter.
- Tests build `OrcaEnv` (or `Config`) directly. They never read or mutate the
  process environment.

## Startup validation

`OrcaEnv::load` collects every problem before it returns, and the entry point
prints the whole report and exits:

- **Required variables.** Each entry point declares its own set (see the
  table). A missing one stops the process.
- **Malformed values.** A value that doesn't parse as its declared type is an
  error. It never falls back to the default.
- **Unknown `ORCA_*` variables.** Any `ORCA_*` name that is neither declared
  nor listed as known is an error, with the nearest declared name suggested.
  A typo can't silently leave a setting at its default.
- **Empty values** count as unset (`FOO= orca …` clears `FOO`).
- **Secrets** are never echoed. A report names the variable and the expected
  format; no value appears in any error, and secret fields print as
  `<redacted>`.
- **Pass-through variables** (`USER`, `LOGNAME`, `LANG`, `TZ`, `TERM`, the
  proxy variables, `RUST_LOG`, `RUST_BACKTRACE`, the `DOCKER_*` connection
  settings, `NUT_UPSD_HOST`) accept any bytes. orca only hands them to
  children, so a non-UTF-8 value is never an error.
- **Validated variables** are the ones orca itself acts on: ports, durations,
  ids, flags, addresses, `LMSTUDIO_URL` and `OLLAMA_URL` (which need an
  `http://` or `https://` scheme), and `ORCA_LOG` (which must be a valid
  tracing filter).

`orca` prints the report on stderr and exits with status 78 (`EX_CONFIG`).
The generated systemd units set `RestartPreventExitStatus=78` and the Unraid
respawn wrapper stops on 78, so a bad environment stops the daemon instead of
putting it in a restart loop. launchd has no equivalent; its 30-second
`ThrottleInterval` bounds the retries. Every generated unit sets `HOME`, the
daemon's one required variable.

A plugin process loads with `EntryPoint::Tool` and then calls
`require(EntryPoint::Plugin)` unless it was started only to dump its manifest
or surface, which needs no socket.

`ORCA_PLUGIN_DUMP_MANIFEST` makes a plugin print its tool manifest as JSON and
exit without a socket; the release gate fails on an empty manifest, which
catches a linker dead-strip of the `#[orca::tool]` inventory.
`ORCA_PLUGIN_DUMP_SURFACE` prints the full declared surface (tools, and
backends with their capabilities) so a release gate can compare the declared
capabilities with the target orca release (#605). They stay separate because
plugin CI parses the manifest dump as a bare tool array.

## Entry points

| Entry point | Who | Required |
|---|---|---|
| `Daemon` | `orca daemon`, `orca serve` | `HOME` |
| `Cli` | every other `orca` subcommand | nothing; a command that needs a state dir fails when it resolves one without `HOME` or `ORCA_HOME` |
| `Plugin` | a plugin process served by `plugin-toolkit` | `ORCA_PLUGIN_SOCKET` |
| `Tool` | auxiliary binaries (`orca-wol`, `lint-ratchet`) | nothing |

## Child processes

Children never inherit a copy of orca's environment. Each child gets an
explicit list built from `OrcaEnv` fields:

- **Plugin processes** (plugin supervisor): `PATH`, `HOME`, `TMPDIR`, `USER`,
  `LOGNAME`, `LANG`, `TZ`, every `LC_*`, the proxy variables
  (`HTTPS_PROXY`, `HTTP_PROXY`, `NO_PROXY`, `ALL_PROXY` and their lowercase
  forms), `SSL_CERT_FILE`, `SSL_CERT_DIR`, `ORCA_LOG`, `RUST_LOG`,
  `RUST_BACKTRACE`, `ORCA_HOME`, `ORCA_DB_PATH`, the per-plugin settings
  (`ORCA_OP_BIN`, `ORCA_RCLONE_BIN`, `ORCA_PBS_IMAGE`, `ORCA_PBS_VOLUME_ROOT`,
  `ORCA_DOCKER_BACKUP_ROOTS`, `ORCA_DOCKER_MANAGED_ROOTS`,
  `ORCA_GITEA_RUNNER_RELEASE_SOURCE`, `ORCA_GITEA_RUNNER_RELEASE_HOSTS`,
  `ORCA_GITEA_RUNNER_PLAINTEXT_ORIGINS`, `ORCA_UNRAID_ICON_HOSTS`,
  `ORCA_OP_WRITE_VAULTS`, `DOCKER_CONFIG`, `DOCKER_HOST`, `DOCKER_CONTEXT`, `DOCKER_TLS_VERIFY`,
  `DOCKER_CERT_PATH`, `NUT_UPSD_HOST`), plus `ORCA_PLUGIN_SOCKET` and
  `ORCA_BIN`, which the supervisor sets itself. Tokens, API keys and OAuth
  secrets are never passed.
- **`orca secrets run -- <command>`**: `PATH`, `HOME`, `USER`, `LOGNAME`,
  `TMPDIR`, `LANG`, `TZ`, `TERM`, `SHELL`, every `LC_*`, plus the variables
  resolved from the `--env-file`. Nothing else from orca's environment
  reaches the command. `${NAME}` in the env file expands only names from
  that same list.

## Declared variables

| Variable | Field | Type | Expected | Default | Required by | Secret |
|---|---|---|---|---|---|---|
| `HOME` | `home` | `Option<PathBuf>` | a filesystem path | unset | Daemon |  |
| `PATH` | `path` | `Option<OsString>` | any value | unset | - |  |
| `USER` | `user` | `Option<OsString>` | any value | unset | - |  |
| `LOGNAME` | `logname` | `Option<OsString>` | any value | unset | - |  |
| `TMPDIR` | `tmpdir` | `Option<PathBuf>` | a filesystem path | unset | - |  |
| `LANG` | `lang` | `Option<OsString>` | any value | unset | - |  |
| `TZ` | `tz` | `Option<OsString>` | any value | unset | - |  |
| `TERM` | `term` | `Option<OsString>` | any value | unset | - |  |
| `SHELL` | `shell` | `Option<PathBuf>` | a filesystem path | unset | - |  |
| `SUDO_UID` | `sudo_uid` | `Option<u32>` | a non-negative integer | unset | - |  |
| `HTTPS_PROXY` | `https_proxy` | `Option<OsString>` | any value | unset | - |  |
| `HTTP_PROXY` | `http_proxy` | `Option<OsString>` | any value | unset | - |  |
| `NO_PROXY` | `no_proxy` | `Option<OsString>` | any value | unset | - |  |
| `ALL_PROXY` | `all_proxy` | `Option<OsString>` | any value | unset | - |  |
| `https_proxy` | `https_proxy_lower` | `Option<OsString>` | any value | unset | - |  |
| `http_proxy` | `http_proxy_lower` | `Option<OsString>` | any value | unset | - |  |
| `no_proxy` | `no_proxy_lower` | `Option<OsString>` | any value | unset | - |  |
| `all_proxy` | `all_proxy_lower` | `Option<OsString>` | any value | unset | - |  |
| `SSL_CERT_FILE` | `ssl_cert_file` | `Option<PathBuf>` | a filesystem path | unset | - |  |
| `SSL_CERT_DIR` | `ssl_cert_dir` | `Option<PathBuf>` | a filesystem path | unset | - |  |
| `RUST_LOG` | `rust_log` | `Option<OsString>` | any value | unset | - |  |
| `RUST_BACKTRACE` | `rust_backtrace` | `Option<OsString>` | any value | unset | - |  |
| `DOCKER_CONFIG` | `docker_config` | `Option<PathBuf>` | a filesystem path | unset | - |  |
| `DOCKER_HOST` | `docker_host` | `Option<OsString>` | any value | unset | - |  |
| `DOCKER_CONTEXT` | `docker_context` | `Option<OsString>` | any value | unset | - |  |
| `DOCKER_TLS_VERIFY` | `docker_tls_verify` | `Option<OsString>` | any value | unset | - |  |
| `DOCKER_CERT_PATH` | `docker_cert_path` | `Option<PathBuf>` | a filesystem path | unset | - |  |
| `NUT_UPSD_HOST` | `nut_upsd_host` | `Option<OsString>` | any value | unset | - |  |
| `GITHUB_TOKEN` | `github_token` | `Option<Secret>` | a UTF-8 secret | unset | - | yes |
| `ANTHROPIC_API_KEY` | `anthropic_api_key` | `Option<Secret>` | a UTF-8 secret | unset | - | yes |
| `GITHUB_OAUTH_CLIENT_ID` | `github_oauth_client_id` | `Option<String>` | UTF-8 text | unset | - |  |
| `ATLASSIAN_OAUTH_CLIENT_ID` | `atlassian_oauth_client_id` | `Option<String>` | UTF-8 text | unset | - |  |
| `ATLASSIAN_OAUTH_CLIENT_SECRET` | `atlassian_oauth_client_secret` | `Option<Secret>` | a UTF-8 secret | unset | - | yes |
| `LMSTUDIO_URL` | `lmstudio_url` | `String` | an http:// or https:// URL | "http://localhost:1234" | - |  |
| `OLLAMA_URL` | `ollama_url` | `String` | an http:// or https:// URL | "http://localhost:11434" | - |  |
| `DOTFILES_ROOT` | `dotfiles_root` | `Option<PathBuf>` | a filesystem path | unset | - |  |
| `PBS_REPOSITORY` | `pbs_repository` | `Option<String>` | UTF-8 text | unset | - |  |
| `PBS_PASSWORD` | `pbs_password` | `Option<Secret>` | a UTF-8 secret | unset | - | yes |
| `PBS_FINGERPRINT` | `pbs_fingerprint` | `Option<String>` | UTF-8 text | unset | - |  |
| `CARGO` | `cargo` | `Option<PathBuf>` | a filesystem path | unset | - |  |
| `CARGO_HOME` | `cargo_home` | `Option<PathBuf>` | a filesystem path | unset | - |  |
| `CARGO_BUILD_TARGET` | `cargo_build_target` | `Option<String>` | UTF-8 text | unset | - |  |
| `CARGO_MANIFEST_DIR` | `cargo_manifest_dir` | `Option<PathBuf>` | a filesystem path | unset | - |  |
| `CARGO_TARGET_TMPDIR` | `cargo_target_tmpdir` | `Option<PathBuf>` | a filesystem path | unset | - |  |
| `CARGO_ENCODED_RUSTFLAGS` | `cargo_encoded_rustflags` | `Option<String>` | UTF-8 text | unset | - |  |
| `RUSTFLAGS` | `rustflags` | `Option<String>` | UTF-8 text | unset | - |  |
| `CARGO_BUILD_RUSTFLAGS` | `cargo_build_rustflags` | `Option<String>` | UTF-8 text | unset | - |  |
| `OUT_DIR` | `out_dir` | `Option<PathBuf>` | a filesystem path | unset | - |  |
| `TARGET` | `target` | `Option<String>` | UTF-8 text | unset | - |  |
| `NEXTEST` | `nextest` | `bool` | any value (presence is the signal) | false | - |  |
| `NEXTEST_RUN_ID` | `nextest_run_id` | `bool` | any value (presence is the signal) | false | - |  |
| `NEXTEST_BIN_EXE_orca` | `nextest_bin_exe_orca` | `Option<PathBuf>` | a filesystem path | unset | - |  |
| `JELLYFIN_CDYLIB` | `jellyfin_cdylib` | `Option<PathBuf>` | a filesystem path | unset | - |  |
| `ORCA_HOME` | `orca_home` | `Option<PathBuf>` | a filesystem path | unset | - |  |
| `ORCA_CONFIG` | `config` | `Option<PathBuf>` | a filesystem path | unset | - |  |
| `ORCA_DB_PATH` | `db_path` | `Option<PathBuf>` | a filesystem path | unset | - |  |
| `ORCA_SPECS_DIR` | `specs_dir` | `Option<PathBuf>` | a filesystem path | unset | - |  |
| `ORCA_CODE_ROOT` | `code_root` | `Option<PathBuf>` | a filesystem path | unset | - |  |
| `ORCA_AGENTS_DIR` | `agents_dir` | `Option<PathBuf>` | a filesystem path | unset | - |  |
| `ORCA_HTTP_PORT` | `http_port` | `Option<u16>` | a TCP port (1-65535) | unset | - |  |
| `ORCA_HTTPS_PORT` | `https_port` | `Option<u16>` | a TCP port (1-65535) | unset | - |  |
| `ORCA_MESH_PORT` | `mesh_port` | `Option<u16>` | a TCP port (1-65535) | unset | - |  |
| `ORCA_DAEMON_URL` | `daemon_url` | `Option<String>` | an http:// or https:// URL | unset | - |  |
| `ORCA_TOKEN` | `token` | `Option<Secret>` | a UTF-8 secret | unset | - | yes |
| `ORCA_MCP_TOKEN` | `mcp_token` | `Option<Secret>` | a UTF-8 secret | unset | - | yes |
| `ORCA_JOIN_TOKEN` | `join_token` | `Option<Secret>` | a UTF-8 secret | unset | - | yes |
| `ORCA_LOG` | `log` | `Option<String>` | UTF-8 text | unset | - |  |
| `ORCA_PROFILE` | `profile` | `Option<String>` | UTF-8 text | unset | - |  |
| `ORCA_DEV` | `dev` | `bool` | a boolean (1/0, true/false, yes/no) | false | - |  |
| `ORCA_DEV_PARENT_PID` | `dev_parent_pid` | `Option<u32>` | a non-negative integer | unset | - |  |
| `ORCA_DEV_OVERLAY` | `dev_overlay` | `bool` | a boolean (1/0, true/false, yes/no) | false | - |  |
| `ORCA_TEST_FAST_KDF` | `test_fast_kdf` | `bool` | any value (presence is the signal) | false | - |  |
| `ORCA_PRIVILEGED_REFUSE` | `privileged_refuse` | `bool` | any value (presence is the signal) | false | - |  |
| `ORCA_HOOK_TEST_CHILD` | `hook_test_child` | `Option<String>` | UTF-8 text | unset | - |  |
| `ORCA_CODESIGN_IDENTITY` | `codesign_identity` | `Option<String>` | UTF-8 text | unset | - |  |
| `ORCA_CODESIGN_REQUIRE_IDENTITY` | `codesign_require_identity` | `bool` | a boolean (1/0, true/false, yes/no) | false | - |  |
| `ORCA_RSS_CEILING_MB` | `rss_ceiling_mb` | `Option<u64>` | a whole number of megabytes (0 disables) | unset | - |  |
| `ORCA_DNS_EXPECTED_NAMESERVER` | `dns_expected_nameserver` | `Option<IpAddr>` | an IPv4 or IPv6 address | unset | - |  |
| `ORCA_DNS_EXPECTED_SEARCH_DOMAIN` | `dns_expected_search_domain` | `Option<String>` | UTF-8 text | unset | - |  |
| `ORCA_ROUTER_GUARD_IP` | `router_guard_ip` | `Option<IpAddr>` | an IPv4 or IPv6 address | unset | - |  |
| `ORCA_PLUGIN_SOCKET` | `plugin_socket` | `Option<PathBuf>` | a filesystem path | unset | Plugin |  |
| `ORCA_PLUGIN_DUMP_MANIFEST` | `plugin_dump_manifest` | `bool` | any value (presence is the signal) | false | - |  |
| `ORCA_PLUGIN_DUMP_SURFACE` | `plugin_dump_surface` | `bool` | any value (presence is the signal) | false | - |  |
| `ORCA_PLUGIN_INSTRUMENT` | `plugin_instrument` | `bool` | a boolean (1/0, true/false, yes/no) | false | - |  |
| `ORCA_PLUGIN_PERMIT_WAIT_SECS` | `plugin_permit_wait` | `Duration` | a positive whole number of seconds | 60s | - |  |
| `ORCA_PLUGIN_IDLE_TIMEOUT_SECS` | `plugin_idle_timeout` | `Duration` | a positive whole number of seconds | 300s | - |  |
| `ORCA_PLUGIN_MAX_INVOKE_SECS` | `plugin_max_invoke` | `Duration` | a positive whole number of seconds | 3600s | - |  |
| `ORCA_UNIT_RESOLVE_TIMEOUT_SECS` | `unit_resolve_timeout` | `Duration` | a positive whole number of seconds | 15s | - |  |
| `ORCA_PLUGIN_INVOKE_THREADS` | `plugin_invoke_threads` | `NonZeroUsize` | a positive whole number | 32 | - |  |
| `ORCA_BIN` | `bin` | `Option<PathBuf>` | a filesystem path | unset | - |  |
| `ORCA_CALLER_UID` | `caller_uid` | `Option<u32>` | a non-negative integer | unset | - |  |
| `ORCA_OP_BIN` | `op_bin` | `Option<PathBuf>` | a filesystem path | unset | - |  |
| `ORCA_RCLONE_BIN` | `rclone_bin` | `Option<PathBuf>` | a filesystem path | unset | - |  |
| `ORCA_PBS_STORAGE` | `pbs_storage` | `Option<String>` | UTF-8 text | unset | - |  |
| `ORCA_PBS_CLIENT_IMAGE` | `pbs_client_image` | `Option<String>` | UTF-8 text | unset | - |  |
| `ORCA_PBS_IMAGE` | `pbs_image` | `Option<String>` | UTF-8 text | unset | - |  |
| `ORCA_PBS_VOLUME_ROOT` | `pbs_volume_root` | `Option<PathBuf>` | a filesystem path | unset | - |  |
| `ORCA_DOCKER_BACKUP_ROOTS` | `docker_backup_roots` | `Option<String>` | UTF-8 text | unset | - |  |
| `ORCA_DOCKER_MANAGED_ROOTS` | `docker_managed_roots` | `Option<String>` | UTF-8 text | unset | - |  |
| `ORCA_GITEA_RUNNER_RELEASE_SOURCE` | `gitea_runner_release_source` | `Option<String>` | UTF-8 text | unset | - |  |
| `ORCA_GITEA_RUNNER_RELEASE_HOSTS` | `gitea_runner_release_hosts` | `Option<String>` | UTF-8 text | unset | - |  |
| `ORCA_GITEA_RUNNER_PLAINTEXT_ORIGINS` | `gitea_runner_plaintext_origins` | `Option<String>` | UTF-8 text | unset | - |  |
| `ORCA_UNRAID_ICON_HOSTS` | `unraid_icon_hosts` | `Option<String>` | UTF-8 text | unset | - |  |
| `ORCA_OP_WRITE_VAULTS` | `op_write_vaults` | `Option<String>` | UTF-8 text | unset | - |  |
| `ORCA_SIG_ASSET` | `sig_asset` | `Option<PathBuf>` | a filesystem path | unset | - |  |
| `ORCA_SIG_PLUGIN` | `sig_plugin` | `Option<String>` | UTF-8 text | unset | - |  |

Build scripts read environment only through `orca-build-env` (`projects/build-env`): `ORCA_BUILD_KIND` (`release` marks a release build; anything else, or unset, is a dev build) and `ORCA_BUILD_SHA` (the commit a dev build reports; CI pins `ci`). `orca-server`'s and `plugin-toolkit`'s build scripts read both; the version itself is always `CARGO_PKG_VERSION`.

**Known, not read by the binary** (accepted so scripts, CI, other argyle-labs repos and dotfiles that export them can still run `orca`): `ORCA_ADMIN_PUBKEY`, `ORCA_API`, `ORCA_API_URL`, `ORCA_BUILD_KIND`, `ORCA_BUILD_NUMBER`, `ORCA_BUILD_SHA`, `ORCA_BUILD_TARGET`, `ORCA_CODESIGN_IDENTIFIER`, `ORCA_CODESIGN_KEYCHAIN`, `ORCA_CODESIGN_KEYCHAIN_PASSWORD`, `ORCA_CODESIGN_P12_PASSWORD`, `ORCA_COMMANDS_DIR`, `ORCA_DEV_SETUP`, `ORCA_DEV_SETUP_ONLY`, `ORCA_DIR`, `ORCA_FETCH_TOKEN`, `ORCA_FORBIDDEN_IP_PATTERNS`, `ORCA_FROM_FILE`, `ORCA_GOLDEN_GITEA_SPECS`, `ORCA_GOLDEN_PROXMOX_SPECS`, `ORCA_GOLDEN_UNRAID`, `ORCA_HOME_DIR`, `ORCA_HOME_TARGET`, `ORCA_HOST`, `ORCA_INSTALL_DIR`, `ORCA_LIVE_DOCKER_SOCKET`, `ORCA_OAUTH_CLIENT_SECRET`, `ORCA_OP_BYPASS`, `ORCA_PLUGIN_DIR`, `ORCA_PREPUSH_SKIP_CLIPPY`, `ORCA_PREPUSH_SKIP_FRESH`, `ORCA_PREPUSH_SKIP_TEST`, `ORCA_PRERELEASE`, `ORCA_RELEASES_API`, `ORCA_RELEASE_LIB_SOURCED`, `ORCA_RELEASE_TOKEN`, `ORCA_ROOT`, `ORCA_SERVICE_BIN`, `ORCA_SKIP_SHA`, `ORCA_SMB_LIVE_HOST`, `ORCA_SMB_LIVE_PASS`, `ORCA_SMB_LIVE_PATH`, `ORCA_SMB_LIVE_SHARE`, `ORCA_SMB_LIVE_USER`, `ORCA_SOURCE`, `ORCA_SPEC_FILE`, `ORCA_SSH_BYPASS`, `ORCA_TAG`, `ORCA_TARGET`, `ORCA_TEST_ENV`, `ORCA_TEST_SCENARIO`, `ORCA_TEST_SECRET`, `ORCA_URL`, `ORCA_USER`, `ORCA_VERSION`
