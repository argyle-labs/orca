use anyhow::bail;
use derive_tool::orca_tool;
use rand::Rng;
use utils::hash;

const ANTHROPIC_KEY: &str = "anthropic_api_key";

#[derive::orca_struct(verbatim)]
pub struct AuthProviderStatus {
    #[orca(description = "\"anthropic\" | \"github\" | \"atlassian\"")]
    pub provider: String,
    #[orca(description = "True iff a credential is currently stored for this provider.")]
    pub configured: bool,
    #[orca(
        optional,
        description = "Masked identifier (masked API key, account login, etc.) when configured."
    )]
    pub identity: Option<String>,
}

#[derive::orca_struct(verbatim)]
pub struct AuthStatusReport {
    pub providers: Vec<AuthProviderStatus>,
}

#[derive::orca_struct(args, copy, verbatim, no_default)]
pub struct AuthStatusArgs {}

#[derive::orca_struct(args, verbatim, no_clone, no_default)]
pub struct AuthLogoutArgs {
    #[orca(description = "\"anthropic\" | \"github\" | \"atlassian\"")]
    #[arg(help = "\"anthropic\" | \"github\" | \"atlassian\"")]
    pub provider: String,
}

#[derive::orca_struct(verbatim, no_clone)]
pub struct AuthLogoutOutput {
    pub provider: String,
    pub removed: bool,
}

#[derive::orca_struct(args, verbatim, no_clone, no_debug, no_default)]
pub struct AuthLoginArgs {
    #[orca(description = "\"anthropic\" | \"github\" | \"atlassian\"")]
    #[arg(help = "\"anthropic\" | \"github\" | \"atlassian\"")]
    pub provider: String,
    #[orca(
        optional,
        description = "Required for `provider=\"anthropic\"`. Ignored for OAuth providers."
    )]
    #[arg(help = "Required for `provider=\"anthropic\"`. Ignored for OAuth providers.")]
    #[schemars(extend("x-orca-secret" = true))]
    pub key: Option<String>,
}

impl std::fmt::Debug for AuthLoginArgs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AuthLoginArgs")
            .field("provider", &self.provider)
            .field("key", &self.key.as_ref().map(|_| "<redacted>"))
            .finish()
    }
}

#[derive::orca_struct(verbatim, no_clone)]
pub struct AuthLoginOutput {
    pub provider: String,
    pub stored: bool,
    #[orca(optional)]
    pub identity: Option<String>,
}

#[orca_tool(
    id = "e1230f7e-6cb8-76b8-ba4c-b7b509703249",
    domain = "auth.session",
    verb = "detail",
    description = "Snapshot every configured credential the host knows about (Anthropic key + OAuth tokens)."
)]
fn auth_session_detail(
    _args: AuthStatusArgs,
    _ctx: &contract::ToolCtx,
) -> anyhow::Result<AuthStatusReport> {
    let conn = db::open_default()?;
    let anthropic = db::settings::secret_get(&conn, ANTHROPIC_KEY)?;
    let github = crate::oauth::load_github_token();
    let atlassian = crate::oauth::load_atlassian_access_token();
    Ok(AuthStatusReport {
        providers: vec![
            AuthProviderStatus {
                provider: "anthropic".into(),
                configured: anthropic.is_some(),
                identity: anthropic.as_deref().map(db::settings::mask_key),
            },
            AuthProviderStatus {
                provider: "github".into(),
                configured: github.is_some(),
                identity: github.as_deref().map(db::settings::mask_key),
            },
            AuthProviderStatus {
                provider: "atlassian".into(),
                configured: atlassian.is_some(),
                identity: atlassian.as_deref().map(db::settings::mask_key),
            },
        ],
    })
}

#[orca_tool(
    id = "68ff2943-f9eb-78ce-8258-777a96cc2f33",
    domain = "auth.session",
    verb = "delete",
    data_mutation = false,
    description = "Remove a stored credential. `removed=false` if nothing was stored."
)]
fn auth_session_delete(
    args: AuthLogoutArgs,
    _ctx: &contract::ToolCtx,
) -> anyhow::Result<AuthLogoutOutput> {
    let removed = match args.provider.as_str() {
        "anthropic" => {
            let conn = db::open_default()?;
            db::settings::secret_delete(&conn, ANTHROPIC_KEY)?
        }
        "github" => crate::oauth::delete_oauth_silent("github"),
        "atlassian" => crate::oauth::delete_oauth_silent("atlassian"),
        other => bail!("unknown provider '{other}' (want: anthropic|github|atlassian)"),
    };
    Ok(AuthLogoutOutput {
        provider: args.provider,
        removed,
    })
}

#[orca_tool(
    id = "61fe0dbf-2d91-7d59-8a0c-8f5278b435ec",
    domain = "auth.session",
    verb = "create",
    data_mutation = false,
    description = "Authenticate with a provider. Anthropic: pass `key`. GitHub: device-flow. Atlassian: PKCE."
)]
async fn auth_session_create(
    args: AuthLoginArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<AuthLoginOutput> {
    let provider = args.provider.as_str();
    match provider {
        "anthropic" => {
            let key = args
                .key
                .as_deref()
                .ok_or_else(|| anyhow::anyhow!("`key` is required when provider=anthropic"))?;
            let conn = db::open_default()?;
            db::settings::secret_set(&conn, ANTHROPIC_KEY, key)?;
            Ok(AuthLoginOutput {
                provider: provider.into(),
                stored: true,
                identity: Some(db::settings::mask_key(key)),
            })
        }
        "github" => {
            crate::oauth::cmd_oauth_github(&ctx.config.env).await?;
            let id = crate::oauth::load_github_token()
                .as_deref()
                .map(db::settings::mask_key);
            Ok(AuthLoginOutput {
                provider: provider.into(),
                stored: id.is_some(),
                identity: id,
            })
        }
        "atlassian" => {
            crate::oauth::cmd_oauth_atlassian(&ctx.config.env).await?;
            let id = crate::oauth::load_atlassian_access_token()
                .as_deref()
                .map(db::settings::mask_key);
            Ok(AuthLoginOutput {
                provider: provider.into(),
                stored: id.is_some(),
                identity: id,
            })
        }
        other => bail!("unknown provider '{other}' (want: anthropic|github|atlassian)"),
    }
}

fn mint_token(raw: &[u8]) -> (String, String) {
    let plaintext = format!("orca_{}", hash::hex_encode(raw));
    let token_hash = hash::sha256_hex(plaintext.as_bytes());
    (plaintext, token_hash)
}

fn compute_expires_at(base: utils::time::Timestamp, days: Option<u32>) -> Option<String> {
    let days = days?;
    Some(
        base.plus(std::time::Duration::from_secs(u64::from(days) * 86_400))
            .to_rfc3339(),
    )
}

pub(crate) fn mint(
    name: &str,
    role: &str,
    expires_in_days: Option<u32>,
    can_mutate: bool,
    user_id: &str,
) -> anyhow::Result<(String, String)> {
    let mut raw = [0u8; 16];
    rand::rng().fill_bytes(&mut raw);
    let (plaintext, token_hash) = mint_token(&raw);
    let id = utils::id::new();
    let now = utils::time::now_rfc3339();
    let expires_at = compute_expires_at(utils::time::now(), expires_in_days);
    let conn = db::open_default()?;
    crate::api_tokens::insert(
        &conn,
        &crate::api_tokens::NewApiToken {
            id: &id,
            name,
            token_hash: &token_hash,
            role,
            created_at: &now,
            expires_at: expires_at.as_deref(),
            user_id: Some(user_id),
            can_mutate,
        },
    )?;
    Ok((id, plaintext))
}

pub const CLI_SESSION_TTL_SECS: u64 = 24 * 60 * 60;

#[derive::orca_struct(args, verbatim, no_clone, no_debug, no_default)]
pub struct LoginArgs {
    #[orca(
        optional,
        description = "Operator username (matches the web `users` table). Omit both `username` and `password` to launch the browser flow: the CLI opens `/signin`, you sign in, and the resulting session is mirrored back to `$ORCA_HOME/session` automatically."
    )]
    #[arg(
        help = "Operator username (matches the web `users` table). Omit both `username` and `password` to launch the browser flow: the CLI opens `/signin`, you sign in, and the resulting session is mirrored back to `$ORCA_HOME/session` automatically."
    )]
    pub username: Option<String>,
    #[orca(
        optional,
        description = "Password. Omit alongside `username` for the browser flow. When supplied directly, prefer stdin to keep credentials out of shell history."
    )]
    #[arg(
        help = "Password. Omit alongside `username` for the browser flow. When supplied directly, prefer stdin to keep credentials out of shell history."
    )]
    #[schemars(extend("x-orca-secret" = true))]
    pub password: Option<String>,
}

impl std::fmt::Debug for LoginArgs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LoginArgs")
            .field("username", &self.username)
            .field("password", &self.password.as_ref().map(|_| "<redacted>"))
            .finish()
    }
}

#[derive::snake_aliases]
#[derive::orca_struct(no_clone)]
pub struct LoginOutput {
    pub user_id: String,
    pub username: String,
    #[orca(description = "\"admin\" | \"read\" — whatever role the user holds in `users`.")]
    pub role: String,
    #[orca(description = "RFC3339 expiry of the on-disk session.")]
    pub expires_at: String,
}

#[orca_tool(
    id = "dfcaa69e-53cd-7a20-9814-2f3cdf723297",
    domain = "auth",
    verb = "login",
    role = "any",
    cli = manual,
    core_planned = false,
    description = "Authenticate the operator on THIS host and persist a CLI session at `$ORCA_HOME/session` (mode 0600). Replaces the legacy `first_admin` ambient-identity fallback on CLI + MCP-stdio. Omitting `username`/`password` is reserved for the CLI's browser flow; the daemon body refuses missing creds so an unauth'd REST caller can't trip the side effect.",
)]
fn auth_login(
    LoginArgs { username, password }: LoginArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<LoginOutput> {
    let username = username.as_deref().ok_or_else(|| {
        anyhow::anyhow!(
            "username required (or run `orca auth login` with no args to use the browser flow)"
        )
    })?;
    let password = password
        .as_deref()
        .ok_or_else(|| anyhow::anyhow!("password required"))?;
    let ip = "127.0.0.1";

    let conn = db::open_default()?;
    let row = match crate::login::verify_credentials(&conn, ip, username, password)? {
        crate::login::VerifyOutcome::Verified(row) => row,
        crate::login::VerifyOutcome::Throttled { retry_after_secs } => {
            bail!("signin throttled — retry in {retry_after_secs}s")
        }
        crate::login::VerifyOutcome::Invalid => bail!("invalid credentials"),
    };

    let session_path = ctx.config.app_dir.join("session");

    if let Ok(prev) = std::fs::read_to_string(&session_path) {
        let prev = prev.trim();
        if !prev.is_empty() {
            let now = utils::time::now_rfc3339();
            crate::sessions::revoke(&conn, prev, &now).ok();
        }
    }

    let mut sid_bytes = [0u8; 32];
    rand::rng().fill_bytes(&mut sid_bytes);
    let sid = hash::hex_encode(&sid_bytes);
    let now = utils::time::now();
    let exp = now.plus(std::time::Duration::from_secs(CLI_SESSION_TTL_SECS));
    crate::sessions::insert(&conn, &sid, &row.id, &now.to_rfc3339(), &exp.to_rfc3339())?;

    if let Some(parent) = session_path.parent() {
        std::fs::create_dir_all(parent)?;
        utils::path::chmod_dir_owner_only(parent).ok();
    }
    std::fs::write(&session_path, &sid)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = std::fs::metadata(&session_path)?.permissions();
        perms.set_mode(0o600);
        std::fs::set_permissions(&session_path, perms)?;
    }
    Ok(LoginOutput {
        user_id: row.id,
        username: row.username,
        role: row.role,
        expires_at: exp.to_rfc3339(),
    })
}

const _: () = {
    use ::clap::ArgMatches;
    use ::contract::ToolCtx;
    use ::contract::{OrcaTool, OrcaToolDef};
    use ::std::sync::Arc;
    use ::tool_registry::ToolDispatcher;
    use ::tool_registry::cli::{CliOp, CliRunFuture};

    fn build() -> ::clap::Command {
        let cmd = ::clap::Command::new("login").about(<AuthLogin as OrcaToolDef>::DESCRIPTION);
        <<AuthLogin as OrcaToolDef>::Args as ::clap::Args>::augment_args(cmd)
    }

    fn run(m: &ArgMatches, ctx: Arc<ToolCtx>, dispatcher: &'static ToolDispatcher) -> CliRunFuture {
        let m = m.clone();
        Box::pin(async move {
            let peer = ctx.peer().map(str::to_owned);
            let mut args = ::tool_registry::cli::parse_op_args::<AuthLogin>(&m)?;

            if peer.is_none() && args.username.is_none() && args.password.is_none() {
                use ::std::io::IsTerminal;
                if ::std::io::stdin().is_terminal() {
                    let (u, p) = prompt_login_credentials()?;
                    args.username = Some(u);
                    args.password = Some(p);
                } else {
                    browser_login_flow(&::tool_registry::cli::DaemonEndpoint::for_ctx(&ctx))
                        .await?;
                    return Ok(());
                }
            }

            let out: LoginOutput = if let Some(peer) = peer {
                ::tool_registry::cli::exec_remote::<AuthLogin>(&peer, args, &ctx).await?
            } else if <AuthLogin as OrcaToolDef>::LOCAL_ONLY
                || !::tool_registry::cli::DaemonEndpoint::for_ctx(&ctx).reachable()
            {
                <AuthLogin as OrcaTool>::run(args, &ctx).await?
            } else {
                ::tool_registry::cli::exec_local_daemon::<AuthLogin>(dispatcher, args, &ctx).await?
            };
            let s = ::serde_json::to_string_pretty(&out)
                .unwrap_or_else(|e| format!("<unserializable output: {e}>"));
            say(&s)?;
            Ok(())
        })
    }

    ::inventory::submit! {
        CliOp {
            domain: "auth",
            verb: "login",
            summary: <AuthLogin as OrcaToolDef>::DESCRIPTION,
            build,
            run,
        }
    }
};

pub(crate) fn say(line: &str) -> std::io::Result<()> {
    use std::io::Write as _;
    writeln!(std::io::stdout().lock(), "{line}")
}

fn prompt(label: &str) {
    use std::io::Write as _;
    let mut stdout = std::io::stdout().lock();
    if write!(stdout, "{label}").is_ok() {
        stdout.flush().ok();
    }
}

fn prompt_login_credentials() -> anyhow::Result<(String, String)> {
    prompt("Username: ");
    let mut username = String::new();
    std::io::stdin()
        .read_line(&mut username)
        .map_err(|e| anyhow::anyhow!("read username: {e}"))?;
    let username = username.trim().to_owned();
    if username.is_empty() {
        anyhow::bail!("username required");
    }
    prompt("Password: ");
    let password = rpassword::read_password().map_err(|e| anyhow::anyhow!("read password: {e}"))?;
    if password.is_empty() {
        anyhow::bail!("password required");
    }
    Ok((username, password))
}

async fn browser_login_flow(daemon: &tool_registry::cli::DaemonEndpoint) -> anyhow::Result<()> {
    if !daemon.reachable() {
        anyhow::bail!(
            "local daemon not reachable at {} — start it with `orca daemon start`",
            daemon.url()
        );
    }

    let session_path = daemon
        .state_dir()
        .map(|d| d.join("session"))
        .ok_or_else(|| anyhow::anyhow!("no ORCA_HOME/HOME — cannot persist session"))?;
    let prior = std::fs::read_to_string(&session_path)
        .ok()
        .map(|s| s.trim().to_owned());

    let url = format!("{}/signin", daemon.url());
    say(&format!("Opening {url} in your browser …"))?;
    let opener = if cfg!(target_os = "macos") {
        "open"
    } else if cfg!(target_os = "windows") {
        "explorer"
    } else {
        "xdg-open"
    };
    if let Err(e) = utils::command::new(opener).arg(&url).spawn() {
        say(&format!(
            "  (couldn't launch `{opener}`: {e}) — open the URL manually."
        ))?;
    }

    say("Waiting for sign-in …")?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_mins(5);
    loop {
        if std::time::Instant::now() >= deadline {
            anyhow::bail!("timed out waiting for sign-in after 5 minutes");
        }
        tokio::time::sleep(std::time::Duration::from_millis(750)).await;
        let Ok(cur) = std::fs::read_to_string(&session_path) else {
            continue;
        };
        let cur = cur.trim().to_owned();
        if cur.is_empty() {
            continue;
        }
        if prior.as_deref() == Some(cur.as_str()) {
            continue;
        }
        say("Signed in — session mirrored to $ORCA_HOME/session.")?;
        return Ok(());
    }
}

#[derive::orca_struct(args, copy, verbatim, no_default)]
pub struct LogoutArgs {}

#[derive::orca_struct(copy, verbatim)]
pub struct LogoutOutput {
    pub revoked: bool,
}

#[orca_tool(
    id = "21d8cb08-6e45-7525-929b-176fce4d23bc",
    domain = "auth",
    verb = "logout",
    core_planned = false,
    data_mutation = false,
    description = "Revoke the on-disk CLI session and remove `$ORCA_HOME/session`. Idempotent — `revoked=false` means there was no active session to clear."
)]
fn auth_logout(_args: LogoutArgs, ctx: &contract::ToolCtx) -> anyhow::Result<LogoutOutput> {
    let session_path = Some(ctx.config.app_dir.join("session"));
    let mut revoked = false;
    if let Some(ref path) = session_path
        && let Ok(sid) = std::fs::read_to_string(path)
    {
        let sid = sid.trim();
        if !sid.is_empty() {
            let conn = db::open_default()?;
            let now = utils::time::now_rfc3339();
            revoked = crate::sessions::revoke(&conn, sid, &now)?;
        }
    }
    if let Some(path) = session_path
        && path.exists()
    {
        std::fs::remove_file(path)?;
    }
    Ok(LogoutOutput { revoked })
}

#[cfg(test)]
mod tests {
    use super::*;
    use utils::time::Timestamp;

    #[test]
    fn auth_and_pki_writes_are_not_data_mutations() {
        use contract::OrcaToolDef;
        const { assert!(!<AuthSessionCreate as OrcaToolDef>::DATA_MUTATION) };
        const { assert!(!<AuthSessionDelete as OrcaToolDef>::DATA_MUTATION) };
        const { assert!(!<AuthLogout as OrcaToolDef>::DATA_MUTATION) };
        const { assert!(!<crate::pki::PkiCreate as OrcaToolDef>::DATA_MUTATION) };
    }

    #[test]
    fn mint_token_has_orca_prefix_and_32_hex_body() {
        let raw = [0u8; 16];
        let (plaintext, _hash) = mint_token(&raw);
        assert!(plaintext.starts_with("orca_"));
        let body = plaintext.strip_prefix("orca_").unwrap();
        assert_eq!(body.len(), 32);
        assert!(body.chars().all(|c| c.is_ascii_hexdigit()));
        assert_eq!(body, "00000000000000000000000000000000");
    }

    #[test]
    fn mint_token_hash_is_deterministic_and_sha256_of_plaintext() {
        let raw: [u8; 16] = [
            0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef, 0xfe, 0xdc, 0xba, 0x98, 0x76, 0x54,
            0x32, 0x10,
        ];
        let (plaintext, token_hash) = mint_token(&raw);
        assert_eq!(plaintext, "orca_0123456789abcdeffedcba9876543210");
        assert_eq!(token_hash, hash::sha256_hex(plaintext.as_bytes()));
        assert_eq!(token_hash.len(), 64);
        let (p2, h2) = mint_token(&raw);
        assert_eq!((plaintext, token_hash), (p2, h2));
    }

    #[test]
    fn mint_token_differs_with_input() {
        let (_, h_a) = mint_token(&[0u8; 16]);
        let (_, h_b) = mint_token(&[1u8; 16]);
        assert_ne!(h_a, h_b);
    }

    fn base() -> Timestamp {
        Timestamp::from_unix_seconds(1_609_459_200).unwrap()
    }

    #[test]
    fn compute_expires_at_none_never_expires() {
        assert_eq!(compute_expires_at(base(), None), None);
    }

    #[test]
    fn compute_expires_at_one_day_adds_86400s() {
        let got = compute_expires_at(base(), Some(1)).unwrap();
        assert_eq!(got, "2021-01-02T00:00:00Z");
    }

    #[test]
    fn compute_expires_at_thirty_days() {
        let got = compute_expires_at(base(), Some(30)).unwrap();
        assert_eq!(got, "2021-01-31T00:00:00Z");
    }

    #[test]
    fn compute_expires_at_zero_days_is_base_instant() {
        let got = compute_expires_at(base(), Some(0)).unwrap();
        assert_eq!(got, "2021-01-01T00:00:00Z");
    }

    #[test]
    fn compute_expires_at_is_parseable_rfc3339() {
        let got = compute_expires_at(base(), Some(7)).unwrap();
        let parsed = Timestamp::parse_rfc3339(&got).unwrap();
        assert_eq!(parsed.unix_seconds(), 1_609_459_200 + 7 * 86_400);
    }

    #[test]
    fn auth_login_output_serializes_all_fields() {
        let out = LoginOutput {
            user_id: "u1".into(),
            username: "scott".into(),
            role: "admin".into(),
            expires_at: "2021-01-02T00:00:00Z".into(),
        };
        let v = serde_json::to_value(&out).unwrap();
        assert_eq!(v["userId"], "u1");
        assert_eq!(v["username"], "scott");
        assert_eq!(v["role"], "admin");
        assert_eq!(v["expiresAt"], "2021-01-02T00:00:00Z");
    }

    #[test]
    fn auth_provider_status_masks_identity_optionally() {
        let configured = AuthProviderStatus {
            provider: "anthropic".into(),
            configured: true,
            identity: Some("sk-…abcd".into()),
        };
        let v = serde_json::to_value(&configured).unwrap();
        assert_eq!(v["configured"], serde_json::json!(true));
        assert_eq!(v["identity"], "sk-…abcd");

        let unconfigured = AuthProviderStatus {
            provider: "github".into(),
            configured: false,
            identity: None,
        };
        let v = serde_json::to_value(&unconfigured).unwrap();
        assert!(v.get("identity").is_none());
    }

    #[test]
    fn cli_session_ttl_is_24h() {
        assert_eq!(CLI_SESSION_TTL_SECS, 86_400);
    }

    #[test]
    fn auth_provider_status_skips_none_identity_in_json() {
        let s = serde_json::to_string(&AuthProviderStatus {
            provider: "github".into(),
            configured: false,
            identity: None,
        })
        .unwrap();
        assert!(
            !s.contains("identity"),
            "None identity must be omitted: {s}"
        );
        assert!(s.contains("\"configured\":false"), "{s}");
        assert!(s.contains("\"provider\":\"github\""), "{s}");
    }

    #[test]
    fn auth_provider_status_emits_some_identity() {
        let s = serde_json::to_string(&AuthProviderStatus {
            provider: "anthropic".into(),
            configured: true,
            identity: Some("sk-…9f2a".into()),
        })
        .unwrap();
        assert!(s.contains("\"identity\":\"sk-…9f2a\""), "{s}");
        assert!(s.contains("\"configured\":true"), "{s}");
    }

    #[test]
    fn auth_status_report_nests_providers() {
        let s = serde_json::to_string(&AuthStatusReport {
            providers: vec![AuthProviderStatus {
                provider: "atlassian".into(),
                configured: false,
                identity: None,
            }],
        })
        .unwrap();
        assert!(s.starts_with("{\"providers\":["), "{s}");
        assert!(s.contains("\"provider\":\"atlassian\""), "{s}");
    }

    #[test]
    fn auth_logout_output_round_trips() {
        let s = serde_json::to_string(&AuthLogoutOutput {
            provider: "github".into(),
            removed: true,
        })
        .unwrap();
        assert_eq!(s, "{\"provider\":\"github\",\"removed\":true}");
        let back: AuthLogoutOutput = serde_json::from_str(&s).unwrap();
        assert_eq!(back.provider, "github");
        assert!(back.removed);
    }

    #[test]
    fn auth_login_args_key_optional_and_skipped_when_none() {
        let a: AuthLoginArgs = serde_json::from_str("{\"provider\":\"github\"}").unwrap();
        assert_eq!(a.provider, "github");
        assert_eq!(a.key, None);
        let s = serde_json::to_string(&a).unwrap();
        assert!(!s.contains("key"), "None key must be omitted: {s}");
    }

    #[test]
    fn auth_login_args_key_present_round_trips() {
        let a: AuthLoginArgs =
            serde_json::from_str("{\"provider\":\"anthropic\",\"key\":\"sk-abc\"}").unwrap();
        assert_eq!(a.key.as_deref(), Some("sk-abc"));
        let s = serde_json::to_string(&a).unwrap();
        assert!(s.contains("\"key\":\"sk-abc\""), "{s}");
    }

    #[test]
    fn auth_login_output_skips_none_identity() {
        let s = serde_json::to_string(&AuthLoginOutput {
            provider: "github".into(),
            stored: false,
            identity: None,
        })
        .unwrap();
        assert_eq!(s, "{\"provider\":\"github\",\"stored\":false}");
    }

    #[test]
    fn auth_login_output_emits_some_identity() {
        let s = serde_json::to_string(&AuthLoginOutput {
            provider: "anthropic".into(),
            stored: true,
            identity: Some("sk-…9f2a".into()),
        })
        .unwrap();
        assert!(s.contains("\"stored\":true"), "{s}");
        assert!(s.contains("\"identity\":\"sk-…9f2a\""), "{s}");
    }

    #[test]
    fn login_args_optional_fields_skipped_when_none() {
        let a: LoginArgs = serde_json::from_str("{}").unwrap();
        assert_eq!(a.username, None);
        assert_eq!(a.password, None);
        let s = serde_json::to_string(&a).unwrap();
        assert_eq!(s, "{}");
    }

    #[test]
    fn login_args_present_round_trips() {
        let a: LoginArgs =
            serde_json::from_str("{\"username\":\"scott\",\"password\":\"pw\"}").unwrap();
        assert_eq!(a.username.as_deref(), Some("scott"));
        assert_eq!(a.password.as_deref(), Some("pw"));
    }

    #[test]
    fn logout_output_round_trips() {
        let s = serde_json::to_string(&LogoutOutput { revoked: true }).unwrap();
        assert_eq!(s, "{\"revoked\":true}");
        let back: LogoutOutput = serde_json::from_str("{\"revoked\":false}").unwrap();
        assert!(!back.revoked);
    }

    fn test_ctx() -> contract::ToolCtx {
        use contract::config::Config;
        use std::sync::Arc;
        contract::ToolCtx::new(Arc::new(Config::under(std::path::Path::new("/tmp"))))
    }

    #[tokio::test(flavor = "current_thread")]
    async fn session_create_unknown_provider_bails() {
        use contract::OrcaTool;
        let err = AuthSessionCreate::run(
            AuthLoginArgs {
                provider: "gitlab".into(),
                key: None,
            },
            &test_ctx(),
        )
        .await
        .err()
        .unwrap()
        .to_string();
        assert!(err.contains("unknown provider 'gitlab'"), "{err}");
        assert!(err.contains("anthropic|github|atlassian"), "{err}");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn session_create_anthropic_requires_key() {
        use contract::OrcaTool;
        let err = AuthSessionCreate::run(
            AuthLoginArgs {
                provider: "anthropic".into(),
                key: None,
            },
            &test_ctx(),
        )
        .await
        .err()
        .unwrap()
        .to_string();
        assert!(
            err.contains("`key` is required when provider=anthropic"),
            "{err}"
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn session_delete_unknown_provider_bails() {
        use contract::OrcaTool;
        let err = AuthSessionDelete::run(
            AuthLogoutArgs {
                provider: "gitlab".into(),
            },
            &test_ctx(),
        )
        .await
        .err()
        .unwrap()
        .to_string();
        assert!(err.contains("unknown provider 'gitlab'"), "{err}");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn login_requires_username() {
        use contract::OrcaTool;
        let err = AuthLogin::run(
            LoginArgs {
                username: None,
                password: Some("pw".into()),
            },
            &test_ctx(),
        )
        .await
        .err()
        .unwrap()
        .to_string();
        assert!(err.contains("username required"), "{err}");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn login_requires_password_when_username_present() {
        use contract::OrcaTool;
        let err = AuthLogin::run(
            LoginArgs {
                username: Some("scott".into()),
                password: None,
            },
            &test_ctx(),
        )
        .await
        .err()
        .unwrap()
        .to_string();
        assert!(err.contains("password required"), "{err}");
    }

    fn temp_db() -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("orca.db");
        (dir, path)
    }

    #[tokio::test(flavor = "current_thread")]
    async fn session_create_anthropic_stores_and_masks_key() {
        use contract::OrcaTool;
        let (_dir, path) = temp_db();
        db::with_db_path(path, async {
            let out = AuthSessionCreate::run(
                AuthLoginArgs {
                    provider: "anthropic".into(),
                    key: Some("sk-ant-supersecret-1234".into()),
                },
                &test_ctx(),
            )
            .await
            .unwrap();
            assert_eq!(out.provider, "anthropic");
            assert!(out.stored);
            let ident = out.identity.expect("identity present");
            assert_ne!(ident, "sk-ant-supersecret-1234");
            assert_eq!(ident, db::settings::mask_key("sk-ant-supersecret-1234"));

            let conn = db::open_default().unwrap();
            assert_eq!(
                db::settings::secret_get(&conn, ANTHROPIC_KEY)
                    .unwrap()
                    .as_deref(),
                Some("sk-ant-supersecret-1234")
            );
        })
        .await;
    }

    #[tokio::test(flavor = "current_thread")]
    async fn session_delete_anthropic_reports_removed_state() {
        use contract::OrcaTool;
        let (_dir, path) = temp_db();
        db::with_db_path(path, async {
            let none = AuthSessionDelete::run(
                AuthLogoutArgs {
                    provider: "anthropic".into(),
                },
                &test_ctx(),
            )
            .await
            .unwrap();
            assert_eq!(none.provider, "anthropic");
            assert!(!none.removed);

            let conn = db::open_default().unwrap();
            db::settings::secret_set(&conn, ANTHROPIC_KEY, "sk-ant-xyz").unwrap();
            drop(conn);
            let some = AuthSessionDelete::run(
                AuthLogoutArgs {
                    provider: "anthropic".into(),
                },
                &test_ctx(),
            )
            .await
            .unwrap();
            assert!(some.removed);
            let conn = db::open_default().unwrap();
            assert!(
                db::settings::secret_get(&conn, ANTHROPIC_KEY)
                    .unwrap()
                    .is_none()
            );
        })
        .await;
    }
}
