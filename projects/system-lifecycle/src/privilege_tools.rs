use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[orca::object(description = "One parsed privilege rule, from either sudoers or doas.")]
pub struct PrivilegeRule {
    #[orca(description = "File the rule came from.")]
    pub source: String,
    #[orca(description = "1-indexed line within that file.")]
    pub line: usize,
    #[orca(description = "`sudoers` or `doas`.")]
    pub system: String,
    #[orca(
        description = "Who the rule grants to: a username, or `%group` / `:group` for a group."
    )]
    pub principal: String,
    #[orca(description = "True when `principal` names a group rather than a user.")]
    pub is_group: bool,
    #[orca(description = "Whether the rule skips password entry (`NOPASSWD:` / doas `nopass`).")]
    pub nopasswd: bool,
    #[orca(description = "Commands granted. `[\"ALL\"]` means unrestricted.")]
    pub commands: Vec<String>,
    #[orca(description = "Verbatim line, for operator context.")]
    pub raw: String,
}

#[orca::object(description = "A finding worth acting on.")]
pub struct PrivilegeFinding {
    #[orca(
        description = "Machine-readable class: `dangling_target`, `sole_grant`, `nopasswd_all`, or `no_group_grant`."
    )]
    pub kind: String,
    #[orca(description = "`high` | `medium` | `info`.")]
    pub severity: String,
    pub principal: String,
    #[orca(description = "Where it was found, when tied to a specific rule.")]
    pub source: Option<String>,
    pub line: Option<usize>,
    #[orca(description = "What is wrong, in one sentence.")]
    pub detail: String,
}

#[orca::object(default, description = "Result of an audit on one host.")]
pub struct PrivilegeAudit {
    pub host: String,
    #[orca(description = "Every rule parsed, in discovery order.")]
    pub rules: Vec<PrivilegeRule>,
    #[orca(description = "Findings, most severe first.")]
    pub findings: Vec<PrivilegeFinding>,
    #[orca(
        description = "Files that exist but could not be read (usually `0440 root:root` while the daemon runs unprivileged). Coverage is PARTIAL whenever this is non-empty."
    )]
    pub unreadable: Vec<String>,
    #[orca(description = "True when every discovered file was readable.")]
    pub complete: bool,
}

fn strip_comment(line: &str) -> &str {
    line.split('#').next().unwrap_or("").trim()
}

fn parse_sudoers_line(raw: &str) -> Option<(String, bool, bool, Vec<String>)> {
    let line = strip_comment(raw);
    if line.is_empty() || line.starts_with("Defaults") || line.starts_with('@') {
        return None;
    }
    for alias in ["User_Alias", "Runas_Alias", "Host_Alias", "Cmnd_Alias"] {
        if line.starts_with(alias) {
            return None;
        }
    }
    let (left, right) = line.split_once('=')?;
    let principal = left.split_whitespace().next()?.to_owned();
    if principal.is_empty() {
        return None;
    }
    let is_group = principal.starts_with('%') || principal.starts_with('+');

    let mut rest = right.trim();
    if rest.starts_with('(') {
        rest = rest.split_once(')')?.1.trim();
    }
    let mut nopasswd = false;
    loop {
        let upper = rest.to_ascii_uppercase();
        let tag = [
            "NOPASSWD:",
            "PASSWD:",
            "NOEXEC:",
            "EXEC:",
            "SETENV:",
            "NOSETENV:",
        ]
        .into_iter()
        .find(|t| upper.starts_with(t));
        match tag {
            Some(t) => {
                if t == "NOPASSWD:" {
                    nopasswd = true;
                }
                rest = rest.get(t.len()..).unwrap_or_default().trim();
            }
            None => break,
        }
    }
    let commands: Vec<String> = rest
        .split(',')
        .map(|c| c.trim().to_owned())
        .filter(|c| !c.is_empty())
        .collect();
    if commands.is_empty() {
        return None;
    }
    Some((principal, is_group, nopasswd, commands))
}

fn parse_doas_line(raw: &str) -> Option<(String, bool, bool, Vec<String>)> {
    let line = strip_comment(raw);
    if line.is_empty() {
        return None;
    }
    let mut it = line.split_whitespace();
    let action = it.next()?;
    if action != "permit" {
        return None;
    }
    let mut nopasswd = false;
    let mut principal: Option<String> = None;
    let mut command: Option<String> = None;
    while let Some(tok) = it.next() {
        match tok {
            "nopass" => nopasswd = true,
            "persist" | "keepenv" | "setenv" => {}
            "as" => {
                it.next();
            }
            "cmd" => {
                command = it.next().map(str::to_owned);
                break;
            }
            other if principal.is_none() => principal = Some(other.to_owned()),
            _ => {}
        }
    }
    let principal = principal?;
    let is_group = principal.starts_with(':');
    let commands = vec![command.unwrap_or_else(|| "ALL".to_owned())];
    Some((principal, is_group, nopasswd, commands))
}

fn candidate_files(root: &Path) -> Vec<PathBuf> {
    let mut out = vec![root.join("etc/sudoers")];
    let dir = root.join("etc/sudoers.d");
    if let Ok(entries) = std::fs::read_dir(&dir) {
        let mut found: Vec<PathBuf> = entries
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| p.is_file())
            .filter(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| !n.ends_with('~') && !n.contains(".bak") && !n.contains('.'))
            })
            .collect();
        found.sort();
        out.extend(found);
    }
    out.push(root.join("etc/doas.conf"));
    out
}

fn is_dangling(root: &Path, cmd: &str) -> bool {
    let bare = cmd.split_whitespace().next().unwrap_or(cmd);
    if !bare.starts_with('/') {
        return false;
    }
    if bare.contains('*') || bare.contains('?') {
        return false;
    }
    let joined = root.join(bare.trim_start_matches('/'));
    !joined.exists()
}

fn severity_rank(s: &str) -> u8 {
    match s {
        "high" => 0,
        "medium" => 1,
        _ => 2,
    }
}

#[cfg(target_os = "linux")]
fn sudoers_finding(check: crate::sysadmin::SudoersCheck) -> PrivilegeFinding {
    use crate::sysadmin::SudoersCheck;
    let (kind, severity, principal, detail) = match check {
        SudoersCheck::Drift { user, diff } => (
            "sudoers_drift",
            "medium",
            user,
            format!(
                "the orca drop-in differs from the one rendered for this binary ({} line(s)); \
                 run `orca identity privilege repair`",
                diff.len()
            ),
        ),
        SudoersCheck::UnsafeBinary { user, reason } => {
            ("sudoers_unsafe_binary", "high", user, reason)
        }
        SudoersCheck::StalePrivilegedCopy { user } => (
            "sudoers_privileged_copy_stale",
            "medium",
            user,
            format!(
                "{} differs from the running orca binary, so the privileged helpers run \
                 another version; run `sudo orca identity privilege repair`",
                utils::path::PRIVILEGED_BIN
            ),
        ),
        SudoersCheck::Unreadable { reason } => (
            "sudoers_unreadable",
            "medium",
            "-".to_owned(),
            format!("the orca drop-in could not be audited: {reason}"),
        ),
    };
    PrivilegeFinding {
        kind: kind.into(),
        severity: severity.into(),
        principal,
        source: Some("/etc/sudoers.d/orca".into()),
        line: None,
        detail,
    }
}

fn collect_rules(root: &Path) -> (Vec<PrivilegeRule>, Vec<String>) {
    let mut rules: Vec<PrivilegeRule> = Vec::new();
    let mut unreadable: Vec<String> = Vec::new();
    for path in candidate_files(root) {
        if !path.exists() {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            unreadable.push(path.display().to_string());
            continue;
        };
        let is_doas = path.file_name().and_then(|n| n.to_str()) == Some("doas.conf");
        for (idx, raw) in text.lines().enumerate() {
            let parsed = if is_doas {
                parse_doas_line(raw)
            } else {
                parse_sudoers_line(raw)
            };
            if let Some((principal, is_group, nopasswd, commands)) = parsed {
                rules.push(PrivilegeRule {
                    source: path.display().to_string(),
                    line: idx + 1,
                    system: if is_doas { "doas" } else { "sudoers" }.to_owned(),
                    principal,
                    is_group,
                    nopasswd,
                    commands,
                    raw: raw.trim().to_owned(),
                });
            }
        }
    }
    (rules, unreadable)
}

fn dangling_target_findings(root: &Path, rules: &[PrivilegeRule]) -> Vec<PrivilegeFinding> {
    rules
        .iter()
        .flat_map(|r| r.commands.iter().map(move |cmd| (r, cmd)))
        .filter(|(_, cmd)| is_dangling(root, cmd))
        .map(|(r, cmd)| PrivilegeFinding {
            kind: "dangling_target".into(),
            severity: if r.nopasswd { "high" } else { "medium" }.into(),
            principal: r.principal.clone(),
            source: Some(r.source.clone()),
            line: Some(r.line),
            detail: format!(
                "grants {} on `{}`, which does not exist — anything able to create \
                 that path gains this privilege",
                if r.nopasswd {
                    "passwordless root"
                } else {
                    "root"
                },
                cmd
            ),
        })
        .collect()
}

fn sole_grant_findings(rules: &[PrivilegeRule]) -> Vec<PrivilegeFinding> {
    let mut per_principal: BTreeMap<&str, Vec<&PrivilegeRule>> = BTreeMap::new();
    for r in rules {
        per_principal
            .entry(r.principal.as_str())
            .or_default()
            .push(r);
    }
    let mut findings = Vec::new();
    for (principal, prules) in &per_principal {
        if *principal == "root" {
            continue;
        }
        if let [r] = prules.as_slice()
            && !r.is_group
        {
            findings.push(PrivilegeFinding {
                kind: "sole_grant".into(),
                severity: "medium".into(),
                principal: (*principal).to_owned(),
                source: Some(r.source.clone()),
                line: Some(r.line),
                detail: format!(
                    "this is the ONLY rule granting `{principal}` privilege on this host — \
                     removing {} would lock them out",
                    r.source
                ),
            });
        }
    }
    findings
}

fn nopasswd_all_findings(rules: &[PrivilegeRule]) -> Vec<PrivilegeFinding> {
    rules
        .iter()
        .filter(|r| r.nopasswd && r.commands.iter().any(|c| c == "ALL"))
        .map(|r| PrivilegeFinding {
            kind: "nopasswd_all".into(),
            severity: "info".into(),
            principal: r.principal.clone(),
            source: Some(r.source.clone()),
            line: Some(r.line),
            detail: format!("`{}` has unrestricted passwordless root", r.principal),
        })
        .collect()
}

#[must_use]
pub fn audit_root(root: &Path, host: String) -> PrivilegeAudit {
    let (rules, unreadable) = collect_rules(root);
    let mut findings = dangling_target_findings(root, &rules);
    findings.extend(sole_grant_findings(&rules));
    findings.extend(nopasswd_all_findings(&rules));
    if !rules.is_empty() && !rules.iter().any(|r| r.is_group) {
        findings.push(PrivilegeFinding {
            kind: "no_group_grant".into(),
            severity: "info".into(),
            principal: "-".into(),
            source: None,
            line: None,
            detail: "no group-based rule (%sudo/%wheel/:wheel) grants privilege here, so every \
                     grant is per-user and individually load-bearing"
                .into(),
        });
    }
    findings.sort_by_key(|f| severity_rank(&f.severity));

    PrivilegeAudit {
        host,
        rules,
        findings,
        complete: unreadable.is_empty(),
        unreadable,
    }
}

const AUDIT: &str = "identity-privilege";

fn live_audit() -> PrivilegeAudit {
    let mut audit = audit_root(Path::new("/"), system::host_identity::hostname().to_owned());
    #[cfg(target_os = "linux")]
    for check in crate::sysadmin::sudoers_drift() {
        audit.findings.push(sudoers_finding(check));
    }
    audit.findings.sort_by_key(|f| severity_rank(&f.severity));
    audit
}

fn audit_findings() -> utils::BoxFuture<'static, anyhow::Result<Vec<contract::diagnostics::Finding>>>
{
    Box::pin(async {
        Ok(live_audit()
            .findings
            .into_iter()
            .map(|f| {
                let source = f.source.unwrap_or_default();
                contract::diagnostics::finding(
                    AUDIT,
                    format!("{}:{}:{source}", f.kind, f.principal),
                    match f.severity.as_str() {
                        "high" => contract::diagnostics::Severity::Crit,
                        "medium" => contract::diagnostics::Severity::Warn,
                        _ => contract::diagnostics::Severity::Info,
                    },
                    format!("{} grant for {}", f.kind, f.principal),
                    f.detail,
                )
            })
            .collect())
    })
}

pub fn register_audit() {
    contract::diagnostics::register_audit(AUDIT, audit_findings);
}

#[orca::object(
    args,
    copy,
    eq,
    default,
    rename_all = "snake_case",
    description = "What a repair fixes."
)]
pub enum RepairKind {
    #[default]
    #[orca(description = "The sudoers drop-in and, on a workstation, the power grants.")]
    Privilege,
    #[orca(description = "Remove rebuildable data: caches, build output, idle worktrees.")]
    DiskCleanup,
    #[orca(description = "Cap and rotate runaway logs.")]
    LogRepair,
}

#[orca::object(
    args,
    no_default,
    description = "Repair one thing on a system; `dryRun` returns the plan."
)]
pub struct RepairBody {
    #[arg(long)]
    #[orca(description = "Why the repair runs; kept in the audit log.")]
    pub reason: String,
    #[arg(long, value_enum, default_value = "privilege")]
    #[orca(default)]
    pub kind: RepairKind,
    #[arg(long)]
    #[orca(
        optional,
        description = "`privilege`: the service user; defaults to the one the sudoers drop-in names."
    )]
    pub service_user: Option<String>,
    #[command(flatten)]
    #[orca(flatten)]
    pub cleanup: system_storage::disk_guard::DiskCleanupArgs,
    #[command(flatten)]
    #[orca(flatten)]
    pub logs: system_storage::log_guard::DiskLogsRepairArgs,
}

#[orca::object(
    default,
    description = "What a privilege repair found and changed: the sudoers drop-in and, on a workstation, the power grants."
)]
pub struct PrivilegeRepair {
    pub sudoers: crate::sysadmin::SudoersRepairPlan,
    #[orca(default)]
    pub granted: Vec<String>,
    #[orca(default)]
    pub not_granted: Vec<String>,
}

#[orca::object(verbatim, description = "What a repair did, by kind.")]
#[orca(untagged)]
pub enum RepairOutput {
    Privilege(PrivilegeRepair),
    DiskCleanup(system_storage::disk_guard::DiskCleanupReport),
    LogRepair(system_storage::log_guard::LogRepairReport),
}

#[orca::object(plain, sub_of = "systems/repair")]
#[derive(Debug, Clone, Copy)]
pub struct SystemsRepair;

fn power_grants(user: &str) -> anyhow::Result<(Vec<String>, Vec<String>)> {
    let grants = mesh::power::grants::install(user)?;
    Ok((grants.granted, grants.not_granted))
}

fn repair_privilege(user: Option<String>, execute: bool) -> anyhow::Result<PrivilegeRepair> {
    let sudoers = crate::sysadmin::sudoers_repair(user, execute)?;
    let (granted, not_granted) = if execute {
        power_grants(&sudoers.user)?
    } else {
        (Vec::new(), Vec::new())
    };
    Ok(PrivilegeRepair {
        sudoers,
        granted,
        not_granted,
    })
}

const fn applied(value: RepairOutput) -> contract::api::Mutation<RepairOutput> {
    contract::api::Mutation::Applied { value }
}

fn planned(plan: contract::plan::ExecutionPlan) -> contract::api::Mutation<RepairOutput> {
    contract::api::Mutation::Plan {
        plan: Box::new(plan),
    }
}

async fn repair_here(
    body: RepairBody,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<contract::api::Mutation<RepairOutput>> {
    use system_storage::{disk_guard, log_guard};
    let execute = !ctx.dry_run();
    Ok(match body.kind {
        RepairKind::Privilege => applied(RepairOutput::Privilege(repair_privilege(
            body.service_user,
            execute,
        )?)),
        RepairKind::DiskCleanup => {
            let cfg = tokio::task::spawn_blocking(disk_guard::load).await?;
            let env = disk_guard::CleanupEnv::from_ctx(ctx)
                .ok_or_else(|| anyhow::anyhow!("this system has no home directory to clean"))?;
            if !execute {
                return Ok(planned(
                    disk_guard::surveyed_plan(body.cleanup, cfg, env).await?,
                ));
            }
            let report = if body.cleanup.items.is_empty() {
                disk_guard::clean(body.cleanup.selected(), cfg, env).await?
            } else {
                disk_guard::execute(body.cleanup.items, cfg, env).await?
            };
            applied(RepairOutput::DiskCleanup(report))
        }
        RepairKind::LogRepair if !execute => planned(log_guard::repair_plan(&body.logs)?),
        RepairKind::LogRepair => {
            let actions = if body.logs.actions.is_empty() {
                let cfg = tokio::task::spawn_blocking(disk_guard::load).await?;
                log_guard::auto_actions(&log_guard::audit(&cfg).await.findings)
            } else {
                body.logs.actions
            };
            applied(RepairOutput::LogRepair(log_guard::repair(actions).await))
        }
    })
}

impl contract::resource::SubResource for SystemsRepair {
    type Of = mesh::MeshInstance;
    type Body = RepairBody;
    type Output = RepairOutput;
    const SENSITIVE: bool = true;

    fn reason(body: &RepairBody) -> Option<&str> {
        Some(&body.reason)
    }

    fn preview(output: &RepairOutput) -> Option<contract::plan::ExecutionPlan> {
        use contract::plan::{ExecutionPlan, PlannedChange};
        let RepairOutput::Privilege(repair) = output else {
            return None;
        };
        let sudoers = &repair.sudoers;
        let changes = sudoers
            .needs_repair()
            .then(|| {
                PlannedChange::new(sudoers.path.clone(), "overwrite")
                    .with_detail(sudoers.diff.join("\n"))
            })
            .into_iter()
            .collect();
        Some(
            ExecutionPlan::generic(
                <Self as contract::resource::SubResourceDecl>::TOOL.name,
                contract::JsonAny::default(),
            )
            .detailed(
                format!("the privileges of `{}` would be repaired", sudoers.user),
                changes,
            ),
        )
    }

    fn post(
        key: mesh::systems::SystemKey,
        body: RepairBody,
        ctx: &contract::ToolCtx,
    ) -> utils::BoxFuture<'_, anyhow::Result<contract::api::Mutation<RepairOutput>>> {
        Box::pin(async move {
            if key.id.as_str() != system::host_identity::machine_id() {
                let id = key.id.to_string();
                let args = orca::tool_registry::resource::PostArgs { key, body };
                return dispatch::cli::exec_remote::<
                    orca::tool_registry::resource::SubPostTool<Self>,
                >(&id, args, ctx)
                .await;
            }
            repair_here(body, ctx).await
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_a_nopasswd_all_rule() {
        let (p, g, np, cmds) = parse_sudoers_line("skey ALL=(ALL) NOPASSWD: ALL").unwrap();
        assert_eq!(p, "skey");
        assert!(!g);
        assert!(np);
        assert_eq!(cmds, vec!["ALL"]);
    }

    #[test]
    fn parses_a_scoped_command_rule() {
        let (p, _, np, cmds) = parse_sudoers_line("svc ALL=(ALL) NOPASSWD: /usr/sbin/pct").unwrap();
        assert_eq!(p, "svc");
        assert!(np);
        assert_eq!(cmds, vec!["/usr/sbin/pct"]);
    }

    #[test]
    fn recognises_group_rules_and_skips_non_grants() {
        let (p, g, _, _) = parse_sudoers_line("%sudo\tALL=(ALL:ALL) ALL").unwrap();
        assert_eq!(p, "%sudo");
        assert!(g);
        assert!(parse_sudoers_line("Defaults:svc !requiretty").is_none());
        assert!(parse_sudoers_line("# a comment").is_none());
        assert!(parse_sudoers_line("").is_none());
        assert!(parse_sudoers_line("User_Alias ADMINS = skey").is_none());
    }

    #[test]
    fn parses_doas_permit_and_ignores_deny() {
        let (p, _, np, cmds) =
            parse_doas_line("permit nopass svc cmd /usr/local/bin/halvor-agent.sh").unwrap();
        assert_eq!(p, "svc");
        assert!(np);
        assert_eq!(cmds, vec!["/usr/local/bin/halvor-agent.sh"]);
        assert!(parse_doas_line("deny svc").is_none());
    }

    #[test]
    fn reproduces_the_halvor_finding() {
        let tmp = std::env::temp_dir().join(format!("orca-priv-audit-{}", std::process::id()));
        let sudoers_d = tmp.join("etc/sudoers.d");
        std::fs::create_dir_all(&sudoers_d).unwrap();
        std::fs::create_dir_all(tmp.join("usr/sbin")).unwrap();
        std::fs::write(tmp.join("usr/sbin/pct"), "#!/bin/sh\n").unwrap();
        std::fs::write(
            sudoers_d.join("halvor"),
            "Defaults:svc !requiretty\n\
             skey ALL=(ALL) NOPASSWD: ALL\n\
             svc ALL=(ALL) NOPASSWD: /usr/sbin/pct\n\
             svc ALL=(ALL) NOPASSWD: /usr/local/bin/nfs-monitor.sh\n\
             svc ALL=(ALL) NOPASSWD: /usr/local/bin/nas-11-nfs-release.sh\n",
        )
        .unwrap();

        let audit = audit_root(&tmp, "fixture".into());

        assert_eq!(audit.rules.len(), 4);

        let dangling: Vec<_> = audit
            .findings
            .iter()
            .filter(|f| f.kind == "dangling_target")
            .collect();
        assert_eq!(dangling.len(), 2, "expected both absent paths flagged");
        assert!(dangling.iter().all(|f| f.severity == "high"));
        assert!(dangling.iter().all(|f| f.principal == "svc"));
        assert!(
            !audit
                .findings
                .iter()
                .any(|f| { f.kind == "dangling_target" && f.detail.contains("/usr/sbin/pct") }),
            "an existing target must not be reported as dangling"
        );

        let sole: Vec<_> = audit
            .findings
            .iter()
            .filter(|f| f.kind == "sole_grant")
            .collect();
        assert_eq!(sole.len(), 1);
        assert_eq!(sole[0].principal, "skey");

        assert!(audit.findings.iter().any(|f| f.kind == "no_group_grant"));
        assert!(audit.complete);

        std::fs::remove_dir_all(&tmp).ok();
    }

    #[test]
    fn root_is_never_a_sole_grant_finding() {
        let tmp = std::env::temp_dir().join(format!("orca-priv-root-{}", std::process::id()));
        std::fs::create_dir_all(tmp.join("etc")).unwrap();
        std::fs::write(
            tmp.join("etc/sudoers"),
            "root ALL=(ALL:ALL) ALL\nskey ALL=(ALL) NOPASSWD: ALL\n",
        )
        .unwrap();

        let audit = audit_root(&tmp, "fixture".into());
        let sole: Vec<_> = audit
            .findings
            .iter()
            .filter(|f| f.kind == "sole_grant")
            .map(|f| f.principal.as_str())
            .collect();
        assert_eq!(
            sole,
            vec!["skey"],
            "root must be excluded, skey must not be"
        );

        std::fs::remove_dir_all(&tmp).ok();
    }

    #[test]
    fn globs_and_relative_commands_are_not_dangling() {
        let root = Path::new("/nonexistent-root-for-test");
        assert!(!is_dangling(root, "ALL"));
        assert!(!is_dangling(root, "/usr/bin/apt-*"));
        assert!(is_dangling(root, "/definitely/not/here"));
    }
}
