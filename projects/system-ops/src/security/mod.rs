pub mod store;

use contract::paging::{Page, PageParams};
use contract::security::Severity;
use derive_tool::orca_tool;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use utils::id::Id;

use store::{DAY_MS, DetailQuery, Finding, ListQuery, Retention, ScanSummary};

pub const RESOLVED_RETENTION_DAYS_SETTING: &str = "security.findings.resolved_retention_days";
pub const MAX_RESOLVED_PER_UNIT_SETTING: &str = "security.findings.max_resolved_per_unit";

fn setting<T: std::str::FromStr>(key: &str, valid: impl Fn(&T) -> bool) -> Option<T> {
    let raw = match db::pool::with_pooled_or_open(|conn| db::settings::get(conn, key)) {
        Ok(raw) => raw?,
        Err(e) => {
            tracing::warn!(setting = key, error = %e, "read security retention setting; using default");
            return None;
        }
    };
    match raw.trim().parse::<T>() {
        Ok(v) if valid(&v) => Some(v),
        _ => {
            tracing::warn!(setting = key, value = %raw, "invalid security retention setting; using default");
            None
        }
    }
}

fn retention() -> Retention {
    let mut r = Retention::default();
    if let Some(days) = setting::<i64>(RESOLVED_RETENTION_DAYS_SETTING, |d| *d >= 0) {
        r.resolved_max_age_ms = days * DAY_MS;
    }
    if let Some(cap) = setting::<usize>(MAX_RESOLVED_PER_UNIT_SETTING, |c| *c > 0) {
        r.max_resolved_per_unit = cap;
    }
    r
}

fn unit_known(id: &str, this_member: Option<&str>) -> anyhow::Result<bool> {
    if this_member == Some(id) || system::unit_identity::exists(id)? {
        return Ok(true);
    }
    db::pool::with_read_pooled_or_open(|conn| db::mesh::peerdb::peer_exists(conn, id))
}

fn require_known_unit(id: &str, this_member: Option<&str>) -> anyhow::Result<()> {
    if unit_known(id, this_member)? {
        Ok(())
    } else {
        Err(contract::OrcaError::not_found(format!("no unit with id {id}")).into())
    }
}

fn severity_parser() -> clap::builder::PossibleValuesParser {
    clap::builder::PossibleValuesParser::new(Severity::ALL.map(Severity::as_str))
}

fn parse_severity(raw: Option<String>) -> anyhow::Result<Option<Severity>> {
    raw.map(|s| s.parse::<Severity>().map_err(|e| anyhow::anyhow!(e)))
        .transpose()
}

fn require_verified_dispatch(tool: &str) -> anyhow::Result<()> {
    let Some(verb) = utils::invocation_scope::current_core_verb() else {
        return Err(contract::OrcaError::invalid(format!(
            "{tool}: daemon required; run it through the orca daemon"
        ))
        .into());
    };
    if !dispatch::tool_roles::satisfies(&verb.caller().role, "admin") {
        return Err(contract::OrcaError::forbidden(contract::refusal::deny(
            tool,
            &format!("requires role 'admin'; caller has '{}'", verb.caller().role),
        ))
        .into());
    }
    Ok(())
}

#[derive(Debug, clap::Args, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SecurityScanArgs {
    #[arg(long)]
    pub unit_id: Id,
    #[arg(long)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scanner: Option<String>,
}

#[orca_tool(
    id = "818631a1-8737-7cb6-8118-70e7d8e94e23",
    domain = "security",
    verb = "scan",
    role = "admin",
    execute_gated = true,
    description = "Run registered security scanners against one unit and record their findings on this system. Requires the daemon."
)]
async fn security_scan(
    args: SecurityScanArgs,
    _ctx: &contract::ToolCtx,
) -> anyhow::Result<ScanSummary> {
    require_verified_dispatch("security.scan")?;
    let member = system::host_identity::try_machine_id().ok_or_else(|| {
        anyhow::anyhow!("security.scan: this system's identity is not initialized")
    })?;
    require_known_unit(args.unit_id.as_str(), Some(member))?;
    store::scan_into(
        &store::store_path()?,
        member,
        &args.unit_id,
        args.scanner.as_deref(),
        retention(),
    )
    .await
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase", default)]
#[derive(Debug)]
pub struct SecurityFindingsListArgs {
    #[arg(long)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unit_id: Option<Id>,
    #[arg(long)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scanner: Option<String>,
    #[arg(long, value_parser = severity_parser())]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_severity: Option<String>,
    #[arg(long)]
    pub include_resolved: bool,
    #[arg(long)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
    #[arg(long)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
}

#[orca_tool(
    id = "e05fbea8-0f04-7dcd-aaeb-9672e29ff58a",
    domain = "security.findings",
    verb = "list",
    role = "admin",
    remote_admin = true,
    description = "Security findings recorded on this system, open by default, highest severity first."
)]
fn security_findings_list(
    args: SecurityFindingsListArgs,
    _ctx: &contract::ToolCtx,
) -> anyhow::Result<Page<Finding>> {
    let query = ListQuery {
        unit_id: args.unit_id,
        scanner: args.scanner,
        min_severity: parse_severity(args.min_severity)?,
        include_resolved: args.include_resolved,
        page: PageParams {
            limit: args.limit,
            cursor: args.cursor,
        },
    };
    store::FindingsStore::load(&store::store_path()?)?.list(&query)
}

#[derive(Debug, clap::Args, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SecurityFindingsDetailArgs {
    #[arg(long)]
    pub unit_id: Id,
    #[arg(long)]
    pub scanner: String,
    #[arg(long)]
    pub id: String,
    #[arg(long)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package: Option<String>,
}

#[orca_tool(
    id = "2f1cb52a-9a42-7a50-b57b-300942d30abf",
    domain = "security.findings",
    verb = "detail",
    role = "admin",
    description = "One security finding by unit, scanner, CVE/check id and package."
)]
fn security_findings_detail(
    args: SecurityFindingsDetailArgs,
    _ctx: &contract::ToolCtx,
) -> anyhow::Result<Finding> {
    let query = DetailQuery {
        unit_id: args.unit_id,
        scanner: args.scanner,
        id: args.id,
        package: args.package,
    };
    store::FindingsStore::load(&store::store_path()?)?
        .detail(&query)
        .cloned()
        .ok_or_else(|| {
            contract::OrcaError::not_found(format!(
                "no finding {} from {} on unit {}",
                query.id, query.scanner, query.unit_id
            ))
            .into()
        })
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase", default)]
#[derive(Debug, Clone, Copy)]
pub struct HardeningListArgs {}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HardeningReport {
    pub outcomes: Vec<contract::hardening::RepairOutcome>,
}

#[orca_tool(
    id = "019b5a10-7c2e-7d41-9f0a-3b6e8c1d2a47",
    domain = "security.hardening",
    verb = "list",
    role = "admin",
    description = "Audit docker hosts and LXC guests reported by runtime plugins for privilege, socket, mount and daemon hardening gaps. Each finding carries its repair plan; nothing changes."
)]
async fn security_hardening_list(
    _args: HardeningListArgs,
    _ctx: &contract::ToolCtx,
) -> anyhow::Result<HardeningReport> {
    Ok(HardeningReport {
        outcomes: contract::hardening::repair(false).await?,
    })
}

#[orca_tool(
    id = "019b5a10-7c2e-7d41-9f0a-3b6e8c1d2a48",
    domain = "security.hardening",
    verb = "update",
    role = "admin",
    execute_gated = true,
    description = "Apply the repair plan for every hardening finding through the owning runtime plugin. Dry run by default; pass execute to apply."
)]
async fn security_hardening_update(
    _args: HardeningListArgs,
    _ctx: &contract::ToolCtx,
) -> anyhow::Result<HardeningReport> {
    require_verified_dispatch("security.hardening.update")?;
    Ok(HardeningReport {
        outcomes: contract::hardening::repair(true).await?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn verb(role: &str) -> utils::invocation_scope::CoreVerb {
        utils::invocation_scope::testing::verb(
            utils::invocation_scope::VerbCaller {
                user_id: "u".into(),
                username: "u".into(),
                role: role.into(),
                can_mutate: false,
            },
            "admin",
            utils::invocation_scope::VerbGates::NONE
                .execute_gated(true)
                .local(true),
        )
    }

    #[test]
    fn scan_refuses_without_verified_dispatch_or_below_admin() {
        let check = || require_verified_dispatch("security.hardening.update");
        let err = check().unwrap_err();
        assert!(
            err.to_string()
                .contains("security.hardening.update: daemon required"),
            "{err}"
        );
        let err =
            utils::invocation_scope::testing::sync_core_verb(verb("user"), check).unwrap_err();
        assert!(err.to_string().contains("permission denied (ref "), "{err}");
        utils::invocation_scope::testing::sync_core_verb(verb("admin"), check).unwrap();
    }

    #[test]
    fn known_units_are_minted_ids_this_member_and_peers() {
        let dir = tempfile::tempdir().unwrap();
        db::with_thread_db_path(&dir.path().join("orca.db"), || {
            let unit = system::unit_identity::resolve_or_mint("docker@h/container/web")
                .unwrap()
                .to_string();
            let member = utils::id::new();
            let peer = utils::id::new();
            {
                let conn = db::open_default().unwrap();
                db::mesh::peerdb::upsert_peer(
                    &conn,
                    db::mesh::peerdb::PeerEndpoint {
                        peer_id: &peer,
                        hostname: "p",
                        addr: "10.0.0.12",
                        port: 9443,
                    },
                    None,
                    "",
                )
                .unwrap();
            }
            for id in [&unit, &member, &peer] {
                require_known_unit(id, Some(&member)).unwrap();
            }
            let err = require_known_unit(&utils::id::new(), Some(&member)).unwrap_err();
            let orca = err
                .downcast_ref::<contract::OrcaError>()
                .expect("OrcaError");
            assert_eq!(orca.kind, contract::ErrorKind::NotFound, "{err}");
        });
    }

    #[tokio::test]
    async fn scan_dry_run_plans_without_running() {
        const _: () = assert!(<SecurityScan as contract::OrcaToolDef>::EXECUTE_GATED);
        let dir = tempfile::tempdir().unwrap();
        let ctx = contract::ToolCtx::new(std::sync::Arc::new(contract::config::Config {
            anthropic_api_key: None,
            lmstudio_url: String::new(),
            ollama_url: String::new(),
            default_model: contract::config::Model::LMStudio {
                id: String::new(),
                url: String::new(),
            },
            app_dir: dir.path().to_path_buf(),
            memory_root: dir.path().to_path_buf(),
            db_path: dir.path().join("t.db"),
            ports: contract::config::Ports::default(),
            env: contract::config::OrcaEnv::default(),
            dev_mode: contract::config::DevMode::Off,
        }));
        let plan = dispatch::dispatch(
            "security.scan",
            serde_json::json!({ "unitId": utils::id::new(), "dryRun": true }),
            &ctx,
        )
        .await
        .expect("a dry run plans instead of hitting the daemon gate");
        assert!(plan.to_string().contains("security.scan"), "{plan}");
    }

    #[test]
    fn severity_flag_accepts_only_severity_names() {
        use clap::Parser;
        #[derive(clap::Parser)]
        struct Cli {
            #[command(flatten)]
            args: SecurityFindingsListArgs,
        }
        let cli = Cli::try_parse_from(["t", "--min-severity", "high"]).unwrap();
        assert_eq!(
            parse_severity(cli.args.min_severity).unwrap(),
            Some(Severity::High)
        );
        assert!(Cli::try_parse_from(["t", "--min-severity", "severe"]).is_err());
    }

    #[test]
    fn all_three_verbs_are_admin() {
        use contract::OrcaToolDef;
        assert_eq!(<SecurityScan as OrcaToolDef>::REQUIRED_ROLE, "admin");
        assert_eq!(
            <SecurityFindingsList as OrcaToolDef>::REQUIRED_ROLE,
            "admin"
        );
        assert_eq!(
            <SecurityFindingsDetail as OrcaToolDef>::REQUIRED_ROLE,
            "admin"
        );
    }
}
