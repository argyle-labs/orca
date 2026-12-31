use contract::api::{Mutation, NoFilter, NoSortKey, Singleton};
use contract::plan::{ExecutionPlan, PlannedChange};
use contract::resource::{NoStore, Resource, ResourceDecl, StdinField};
use contract::roles::RoleName;
use contract::{OrcaError, ToolCtx};
use rand::Rng;
use utils::BoxFuture;
use utils::hash;

pub const CLI_SESSION_TTL_SECS: u64 = 24 * 60 * 60;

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

#[derive::orca_struct(
    description = "This host's CLI session: who it signs in and when it expires. It is kept at `$ORCA_HOME/session`."
)]
pub struct OrcaSession {
    pub user_id: String,
    pub username: String,
    pub role: RoleName,
    pub expires_at: String,
}

#[derive::orca_struct(
    args,
    no_debug,
    no_default,
    description = "The operator signing in on this host."
)]
pub struct SessionDraft {
    #[arg(long)]
    pub username: String,
    #[arg(long)]
    #[orca(description = "Write-only: it is never returned.")]
    #[schemars(extend("x-orca-secret" = true))]
    pub password: String,
}

impl std::fmt::Debug for SessionDraft {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionDraft")
            .field("username", &self.username)
            .field("password", &"<redacted>")
            .finish()
    }
}

tool_registry::orca_resource!(singleton OrcaSession = "sessions", [create, delete]);

fn session_path(ctx: &ToolCtx) -> std::path::PathBuf {
    ctx.config.app_dir.join("session")
}

fn stored_session(ctx: &ToolCtx) -> Option<String> {
    std::fs::read_to_string(session_path(ctx))
        .ok()
        .map(|sid| sid.trim().to_owned())
        .filter(|sid| !sid.is_empty())
}

fn planned(tool: &str, summary: &str, action: &str) -> Mutation<OrcaSession> {
    let plan = ExecutionPlan::generic(tool, serde_json::json!({}).into())
        .detailed(summary, vec![PlannedChange::new("sessions", action)]);
    Mutation::Plan {
        plan: Box::new(plan),
    }
}

fn write_session(ctx: &ToolCtx, sid: &str) -> anyhow::Result<()> {
    let path = session_path(ctx);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
        utils::path::chmod_dir_owner_only(parent).ok();
    }
    std::fs::write(&path, sid)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = std::fs::metadata(&path)?.permissions();
        perms.set_mode(0o600);
        std::fs::set_permissions(&path, perms)?;
    }
    Ok(())
}

fn sign_in(draft: &SessionDraft, ctx: &ToolCtx) -> anyhow::Result<OrcaSession> {
    let conn = db::open_default()?;
    let row = match crate::login::verify_credentials(
        &conn,
        "127.0.0.1",
        &draft.username,
        &draft.password,
    )? {
        crate::login::VerifyOutcome::Verified(row) => row,
        crate::login::VerifyOutcome::Throttled { retry_after_secs } => {
            return Err(OrcaError::forbidden(format!(
                "signin throttled; retry in {retry_after_secs}s"
            ))
            .into());
        }
        crate::login::VerifyOutcome::Invalid => {
            return Err(OrcaError::forbidden("invalid credentials").into());
        }
    };
    if let Some(prev) = stored_session(ctx) {
        crate::sessions::revoke(&conn, &prev, &utils::time::now_rfc3339()).ok();
    }
    let mut sid_bytes = [0u8; 32];
    rand::rng().fill_bytes(&mut sid_bytes);
    let sid = hash::hex_encode(&sid_bytes);
    let now = utils::time::now();
    let exp = now.plus(std::time::Duration::from_secs(CLI_SESSION_TTL_SECS));
    crate::sessions::insert(&conn, &sid, &row.id, &now.to_rfc3339(), &exp.to_rfc3339())?;
    write_session(ctx, &sid)?;
    Ok(OrcaSession {
        user_id: row.id,
        username: row.username,
        role: RoleName::of_stored(&row.role).unwrap_or(RoleName::Read),
        expires_at: exp.to_rfc3339(),
    })
}

fn sign_out(ctx: &ToolCtx) -> anyhow::Result<OrcaSession> {
    let sid = stored_session(ctx);
    let path = session_path(ctx);
    if path.exists() {
        std::fs::remove_file(path)?;
    }
    let sid = sid.ok_or_else(|| OrcaError::not_found("this host has no CLI session"))?;
    let conn = db::open_default()?;
    let active = crate::sessions::find_active(&conn, &sid)?;
    crate::sessions::revoke(&conn, &sid, &utils::time::now_rfc3339())?;
    let active = active.ok_or_else(|| OrcaError::not_found("the CLI session had already ended"))?;
    Ok(OrcaSession {
        user_id: active.user_id,
        username: active.username,
        role: RoleName::of_stored(&active.role).unwrap_or(RoleName::Read),
        expires_at: active.expires_at,
    })
}

impl Resource for OrcaSession {
    type Item = Self;
    type Filter = NoFilter;
    type SortKey = NoSortKey;
    type Store = NoStore;
    type Key = Singleton;
    type Draft = SessionDraft;
    type Changes = Singleton;
    const WRITE_ROLE: &'static str = "any";
    const STDIN_FIELDS: &'static [StdinField] = &[StdinField {
        field: "password",
        flag: "password-stdin",
    }];

    fn create(draft: SessionDraft, ctx: &ToolCtx) -> BoxFuture<'_, anyhow::Result<Mutation<Self>>> {
        Box::pin(async move {
            if draft.username.trim().is_empty() || draft.password.is_empty() {
                return Err(OrcaError::invalid("give a username and a password").into());
            }
            if ctx.dry_run() {
                return Ok(planned(
                    Self::TOOLS.create.name,
                    "a CLI session would be signed in",
                    "create",
                ));
            }
            Ok(Mutation::Applied {
                value: sign_in(&draft, ctx)?,
            })
        })
    }

    fn delete(_key: Singleton, ctx: &ToolCtx) -> BoxFuture<'_, anyhow::Result<Mutation<Self>>> {
        Box::pin(async move {
            if ctx.dry_run() {
                return Ok(planned(
                    Self::TOOLS.delete.name,
                    "the CLI session would be signed out",
                    "delete",
                ));
            }
            Ok(Mutation::Applied {
                value: sign_out(ctx)?,
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use utils::time::Timestamp;

    #[test]
    fn pki_writes_are_not_data_mutations() {
        use contract::OrcaToolDef;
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
    fn cli_session_ttl_is_24h() {
        assert_eq!(CLI_SESSION_TTL_SECS, 86_400);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_session_needs_a_username_and_a_password() {
        let ctx = ToolCtx::new(std::sync::Arc::new(contract::config::Config::under(
            std::path::Path::new("/tmp"),
        )));
        let err = OrcaSession::create(
            SessionDraft {
                username: String::new(),
                password: "pw".into(),
            },
            &ctx,
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(err.contains("username"), "{err}");
    }
}
