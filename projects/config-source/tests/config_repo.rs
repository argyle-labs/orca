use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use config_source::authority::{Approver, RequiredAuthority, SignatureState};
use config_source::git::Git;
use config_source::pipeline::{self, ChangeAction, RunOutcome, RunReport, RunRequest};
use config_source::repo::ConfigRepo;
use config_source::store::{self, PipelineStep};
use config_source::sync::{self, SourceSync};
use config_source::watcher::{self, AcceptedPush, Throttle, WebhookDelivery, WebhookVerdict};
use contract::config::{EntryPoint, OrcaEnv};
use rusqlite::Connection;

const LOCAL: &str = "01a2a5a3-c85b-72a6-b130-4f590c4463d9";
const HOST_DIR: &str = "config/01a2a5a3-c85b-72a6-b130-4f590c4463d9";
const SERVICES: &str = "config/01a2a5a3-c85b-72a6-b130-4f590c4463d9/services.toml";
const SIGNER: &str = "user-1@example.net";
const SUPER_ADMIN_ID: &str = "01a2a5a3-c85b-7b53-a8ab-0fecae61e105";

const SERVICE_SCHEMA: &str = r#"{
    "type": "object",
    "properties": {
        "name": { "type": "string" },
        "kind": { "enum": ["container", "vm"] },
        "address": { "type": "string" },
        "api_token": { "type": "string", "x-orca-secret-ref": true }
    },
    "required": ["name", "kind"]
}"#;

struct Harness {
    dir: tempfile::TempDir,
    work: PathBuf,
    repo: ConfigRepo,
    env: Vec<(OsString, OsString)>,
    conn: Connection,
}

fn child_env() -> Vec<(OsString, OsString)> {
    sync::child_env(&OrcaEnv::load(EntryPoint::Tool).unwrap_or_default())
}

fn git_in(env: &[(OsString, OsString)], dir: &Path, args: &[&str]) -> anyhow::Result<String> {
    let out = config_source::git::hermetic_command(env)
        .args([
            "-c",
            "user.name=user-0",
            "-c",
            "user.email=user-0@example.net",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "init.defaultBranch=main",
            "-c",
            "protocol.file.allow=always",
        ])
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()?;
    anyhow::ensure!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

fn copy_tree(from: &Path, to: &Path) -> anyhow::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_tree(&entry.path(), &target)?;
        } else {
            std::fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/mirror")
}

impl Harness {
    fn new() -> anyhow::Result<Self> {
        let dir = tempfile::tempdir()?;
        let env = child_env();
        let origin = dir.path().join("origin.git");
        let work = dir.path().join("work");
        let trust = dir.path().join("trust");
        std::fs::create_dir_all(&origin)?;
        std::fs::create_dir_all(&trust)?;
        std::fs::write(trust.join("allowed_signers"), "")?;
        git_in(&env, &origin, &["init", "--bare", "--quiet"])?;
        copy_tree(&fixture(), &work)?;
        git_in(&env, &work, &["init", "--quiet"])?;
        git_in(&env, &work, &["add", "-A"])?;
        git_in(
            &env,
            &work,
            &["commit", "--quiet", "-m", "seed from the anonymized mirror"],
        )?;
        let url = format!("file://{}", origin.display());
        git_in(&env, &work, &["remote", "add", "origin", &url])?;
        git_in(&env, &work, &["push", "--quiet", "origin", "main"])?;
        let repo = ConfigRepo {
            url,
            branch: "main".to_owned(),
            checkout: dir.path().join("checkout"),
            credential: None,
            credential_username: "git".to_owned(),
            webhook_secret: None,
            poll_interval_secs: 300,
            allowed_signers: trust.join("allowed_signers"),
            revocation_file: None,
            known_hosts: None,
            require_signed: false,
        };
        let conn = db::testing::test_conn()?;
        conn.execute(
            "INSERT OR REPLACE INTO settings (key, value) VALUES (?1, ?2)",
            rusqlite::params![db::config_store::LOCAL_SYSTEM_ID_SETTING, LOCAL],
        )?;
        db::config_store::register_schema(
            &conn,
            "service",
            SERVICE_SCHEMA,
            &[],
            RequiredAuthority::Admin,
        )?;
        db::config_store::register_schema(
            &conn,
            "cloud_instance",
            r#"{"type":"object"}"#,
            &[],
            RequiredAuthority::Billable,
        )?;
        secrets::upsert(&conn, "node-1.dns.token", "inline", "", None)?;
        config_source::repo::save(&repo)?;
        Ok(Self {
            dir,
            work,
            repo,
            env,
            conn,
        })
    }

    fn git(&self) -> Git<'_> {
        Git::new(&self.repo, self.env.clone(), None)
    }

    fn sh(&self, args: &[&str]) -> anyhow::Result<String> {
        git_in(&self.env, &self.work, args)
    }

    fn write(&self, rel: &str, content: &str) -> anyhow::Result<()> {
        let path = self.work.join(rel);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(path, content)?;
        Ok(())
    }

    fn commit(&self, message: &str, signing: &[&str]) -> anyhow::Result<()> {
        self.sh(&["add", "-A"])?;
        let mut args: Vec<&str> = signing.to_vec();
        args.extend(["commit", "--quiet", "-m", message]);
        self.sh(&args)?;
        self.sh(&["push", "--quiet", "origin", "main"])?;
        Ok(())
    }

    fn merge(&self, branch: &str, author: &str, message: &str) -> anyhow::Result<()> {
        self.sh(&["checkout", "--quiet", "-b", branch])?;
        self.sh(&["add", "-A"])?;
        self.sh(&["commit", "--quiet", "-m", message])?;
        self.sh(&["checkout", "--quiet", "main"])?;
        let by = format!("user.email={author}");
        self.sh(&[
            "-c", &by, "merge", "--quiet", "--no-ff", "-m", message, branch,
        ])?;
        self.sh(&["push", "--quiet", "origin", "main"])?;
        Ok(())
    }

    fn signing_key(&self) -> anyhow::Result<Vec<String>> {
        let key = self.dir.path().join("trust/signing");
        if !key.exists() {
            let out = utils::command::new("ssh-keygen")
                .env_clear()
                .envs(self.env.iter().map(|(k, v)| (k, v)))
                .args(["-q", "-t", "ed25519", "-N", "", "-C", SIGNER, "-f"])
                .arg(&key)
                .output()?;
            anyhow::ensure!(out.status.success(), "ssh-keygen failed");
            let public = std::fs::read_to_string(key.with_extension("pub"))?;
            std::fs::write(
                &self.repo.allowed_signers,
                format!("{SIGNER} namespaces=\"git\" {public}"),
            )?;
        }
        Ok(vec![
            "-c".to_owned(),
            "gpg.format=ssh".to_owned(),
            "-c".to_owned(),
            format!("user.signingkey={}", key.display()),
            "-c".to_owned(),
            "commit.gpgsign=true".to_owned(),
        ])
    }

    fn signed_commit(&self, message: &str) -> anyhow::Result<()> {
        let signing = self.signing_key()?;
        let signing: Vec<&str> = signing.iter().map(String::as_str).collect();
        self.commit(message, &signing)
    }

    fn run(
        &self,
        approver: Option<Approver>,
        reviewed: Option<&str>,
        dry_run: bool,
    ) -> anyhow::Result<RunReport> {
        config_source::repo::save(&self.repo)?;
        let git = self.git();
        let head = git.pull()?;
        sync::run_head(
            &self.conn,
            &git,
            &self.repo,
            &head,
            SourceSync {
                actor: "test",
                approver,
                reviewed,
                dry_run,
            },
        )
    }

    fn sync(&self) -> anyhow::Result<RunReport> {
        self.run(None, None, false)
    }

    fn approve(&self) -> anyhow::Result<RunReport> {
        let head = self.git().pull()?;
        self.run(Some(super_admin()), Some(&head), false)
    }

    fn bootstrap(&self) -> anyhow::Result<RunReport> {
        let first = self.sync()?;
        anyhow::ensure!(first.outcome == RunOutcome::Held, "{first:?}");
        let applied = self.approve()?;
        anyhow::ensure!(applied.outcome == RunOutcome::Applied, "{applied:?}");
        Ok(applied)
    }

    fn live(&self, name: &str) -> anyhow::Result<Option<db::config_store::ConfigRow>> {
        db::config_store::get_owned(&self.conn, LOCAL, "service", name)
    }

    fn bind_super_admin(&self) -> anyhow::Result<()> {
        identities::users::insert(
            &self.conn,
            &identities::users::NewUser {
                id: SUPER_ADMIN_ID,
                username: "user-1",
                password_hash: "!",
                role: "super-admin",
                now: "2026-12-23T00:00:00Z",
            },
        )?;
        config_source::signers::bind(&self.conn, SIGNER, SUPER_ADMIN_ID, "test")?;
        Ok(())
    }

    fn drop_dns(&self) -> anyhow::Result<()> {
        self.write(
            SERVICES,
            "[[service]]\nname = \"media-1\"\nkind = \"container\"\naddress = \"192.0.2.10\"\n",
        )
    }
}

fn super_admin() -> Approver {
    Approver {
        user_id: SUPER_ADMIN_ID.to_owned(),
        username: "user-1".to_owned(),
        role: "super-admin".to_owned(),
    }
}

#[test]
fn a_merge_is_planned_and_applied_with_its_source_recorded() {
    let h = Harness::new().unwrap();
    let first = h.bootstrap().unwrap();
    assert_eq!(first.plan.changes.len(), 2);
    assert_eq!(first.plan.other_systems, 1);
    let row = h.live("media-1").unwrap().expect("media-1 applied");
    assert_eq!(
        row.updated_by,
        format!("config.source@{}", first.plan.commit)
    );

    let services = std::fs::read_to_string(h.work.join(SERVICES)).unwrap();
    h.write(SERVICES, &services.replace("192.0.2.10", "192.0.2.20"))
        .unwrap();
    h.merge("move-media-1", "user-0@example.net", "move media-1")
        .unwrap();
    let second = h.sync().unwrap();
    assert_eq!(second.outcome, RunOutcome::Applied, "{second:?}");
    assert_eq!(second.plan.changes.len(), 1);
    assert_eq!(second.plan.changes[0].action, ChangeAction::Update);
    assert_eq!(second.plan.changes[0].introduced_by, second.plan.commit);
    assert!(
        h.live("media-1")
            .unwrap()
            .unwrap()
            .json
            .contains("192.0.2.20")
    );

    let sources = store::objects(&h.conn).unwrap();
    let media = sources.iter().find(|o| o.key.name == "media-1").unwrap();
    assert_eq!(media.path, SERVICES);
    assert_eq!(media.commit, second.plan.commit);
    let steps: Vec<PipelineStep> = store::events(&h.conn, 100)
        .unwrap()
        .into_iter()
        .map(|e| e.step)
        .collect();
    assert_eq!(
        steps,
        vec![
            PipelineStep::Apply,
            PipelineStep::Plan,
            PipelineStep::Apply,
            PipelineStep::Plan,
            PipelineStep::Hold,
            PipelineStep::Plan
        ]
    );
    assert!(
        store::events(&h.conn, 100)
            .unwrap()
            .iter()
            .all(|e| e.actor == "test")
    );
    assert_eq!(
        store::applied_commit(&h.conn).unwrap(),
        Some(second.plan.commit)
    );
    assert_eq!(
        h.run(None, None, true).unwrap().outcome,
        RunOutcome::UpToDate
    );
}

#[test]
fn an_invalid_merge_reports_every_problem_by_path_and_applies_nothing() {
    let h = Harness::new().unwrap();
    h.sync().unwrap();
    h.write(
        &format!("{HOST_DIR}/broken.toml"),
        r#"
[[service]]
name = "bad-kind"
kind = "spaceship"

[[service]]
name = "old-id"
kind = "vm"
id = "6f1c3b2a-1d2e-4f3a-8b4c-5d6e7f8a9b0c"

[[service]]
kind = "vm"

[[service]]
name = "media-1"
kind = "vm"

[[mystery]]
name = "unknown-noun"
"#,
    )
    .unwrap();
    h.merge("broken", "user-0@example.net", "broken change")
        .unwrap();
    let report = h.sync().unwrap();
    assert_eq!(report.outcome, RunOutcome::Rejected);
    let messages: Vec<&str> = report
        .plan
        .problems
        .iter()
        .map(|p| p.message.as_str())
        .collect();
    assert_eq!(messages.len(), 5, "{messages:?}");
    assert!(
        messages.iter().any(|m| m.contains("`/kind`")),
        "{messages:?}"
    );
    assert!(
        messages.iter().all(|m| !m.contains("spaceship")),
        "a problem names the path, never the value: {messages:?}"
    );
    assert!(messages.iter().any(|m| m.contains("not a UUIDv7")));
    assert!(
        messages
            .iter()
            .any(|m| m.contains("missing a string `name`"))
    );
    assert!(messages.iter().any(|m| m.contains("declared twice")));
    assert!(messages.iter().any(|m| m.contains("no registered schema")));
    assert!(h.live("bad-kind").unwrap().is_none());
    assert_eq!(
        store::refused_commit(&h.conn).unwrap(),
        Some(report.plan.commit.clone())
    );
    assert!(
        sync::settled(&h.conn, &report.plan.commit).unwrap(),
        "a rejected head is not re-planned"
    );
    assert_eq!(
        store::events(&h.conn, 1).unwrap()[0].step,
        PipelineStep::Reject
    );
}

#[test]
fn an_unauthorized_delete_is_held_until_its_exact_commit_is_approved() {
    let h = Harness::new().unwrap();
    h.bind_super_admin().unwrap();
    h.bootstrap().unwrap();
    h.drop_dns().unwrap();
    h.merge("drop-dns", "user-0@example.net", "remove node-1-dns")
        .unwrap();
    let held = h.sync().unwrap();
    assert_eq!(held.outcome, RunOutcome::Held, "{held:?}");
    assert_eq!(held.plan.needs, Some(RequiredAuthority::Elevated));
    assert!(
        h.live("node-1-dns").unwrap().is_some(),
        "a held delete must not run"
    );

    let no_commit = h.run(Some(super_admin()), None, false).unwrap();
    assert_eq!(
        no_commit.outcome,
        RunOutcome::Held,
        "lifting a hold needs the held commit"
    );
    let wrong = h.run(
        Some(super_admin()),
        Some("0000000000000000000000000000000000000000"),
        false,
    );
    assert!(wrong.is_err());
    assert!(h.live("node-1-dns").unwrap().is_some());

    let approved = h
        .run(Some(super_admin()), Some(&held.plan.commit), false)
        .unwrap();
    assert_eq!(approved.outcome, RunOutcome::Applied);
    assert!(h.live("node-1-dns").unwrap().is_none());
    assert!(store::held(&h.conn).unwrap().is_none());
    assert_eq!(
        store::approved_level(&h.conn, &approved.plan.changes[0].introduced_by).unwrap(),
        Some(RequiredAuthority::Elevated),
        "the grant carries the level that was reviewed, not the approver's"
    );
    assert!(
        store::events(&h.conn, 1).unwrap()[0]
            .detail
            .contains("approved by user-1")
    );
}

#[test]
fn a_held_change_stays_held_under_a_later_signed_commit() {
    let h = Harness::new().unwrap();
    h.bind_super_admin().unwrap();
    h.bootstrap().unwrap();
    h.drop_dns().unwrap();
    h.commit("unsigned delete", &[]).unwrap();
    let unsigned = h.git().pull().unwrap();
    assert_eq!(h.sync().unwrap().outcome, RunOutcome::Held);

    h.write(
        &format!("{HOST_DIR}/notes.toml"),
        "[[service]]\nname = \"media-9\"\nkind = \"vm\"\n",
    )
    .unwrap();
    h.signed_commit("signed, unrelated").unwrap();
    let report = h.sync().unwrap();
    assert_eq!(report.outcome, RunOutcome::Held, "{report:?}");
    let delete = report
        .plan
        .changes
        .iter()
        .find(|c| c.action == ChangeAction::Delete)
        .unwrap();
    assert_eq!(delete.introduced_by, unsigned);
    assert!(!delete.authorized);
    let create = report
        .plan
        .changes
        .iter()
        .find(|c| c.action == ChangeAction::Create)
        .unwrap();
    assert!(
        create.authorized,
        "the signed commit authorizes its own change"
    );
    assert!(h.live("node-1-dns").unwrap().is_some());
}

#[test]
fn authority_comes_from_the_signer_binding_not_the_email() {
    let h = Harness::new().unwrap();
    h.bootstrap().unwrap();
    h.write(
        &format!("{HOST_DIR}/cloud.toml"),
        "[[cloud_instance]]\nname = \"node-9\"\nsize = \"small\"\n",
    )
    .unwrap();
    h.signed_commit("add node-9").unwrap();
    let unbound = h.sync().unwrap();
    assert_eq!(unbound.outcome, RunOutcome::Held);
    let identity = &unbound.identities[0];
    assert_eq!(identity.signature, SignatureState::Verified);
    assert_eq!(identity.signer.as_deref(), Some(SIGNER));
    assert!(identity.user.is_none(), "an unbound signer maps to no one");

    h.bind_super_admin().unwrap();
    let bound = h.sync().unwrap();
    assert_eq!(bound.outcome, RunOutcome::Applied, "{bound:?}");
    assert_eq!(
        bound.identities[0].authorizes,
        Some(RequiredAuthority::Billable)
    );
    assert_eq!(
        bound.identities[0].user.as_ref().unwrap().user_id,
        SUPER_ADMIN_ID
    );
}

#[test]
fn an_unsigned_commit_never_authorizes_above_admin() {
    let mut h = Harness::new().unwrap();
    h.bootstrap().unwrap();
    h.write(
        &format!("{HOST_DIR}/cloud.toml"),
        "[[cloud_instance]]\nname = \"node-9\"\n",
    )
    .unwrap();
    h.commit("unsigned billable", &[]).unwrap();
    let allowed = h.sync().unwrap();
    assert_eq!(allowed.outcome, RunOutcome::Held);
    assert_eq!(
        allowed.identities[0].authorizes,
        Some(RequiredAuthority::Admin)
    );
    assert!(
        allowed
            .plan
            .changes
            .iter()
            .filter(|c| c.authority == RequiredAuthority::Admin)
            .all(|c| c.authorized)
    );

    h.repo.require_signed = true;
    let strict = h.sync().unwrap();
    assert_eq!(strict.identities[0].authorizes, None);
    assert!(strict.plan.changes.iter().all(|c| !c.authorized));
}

#[test]
fn a_revoked_key_verifies_nothing() {
    let mut h = Harness::new().unwrap();
    h.bind_super_admin().unwrap();
    h.bootstrap().unwrap();
    h.write(
        &format!("{HOST_DIR}/cloud.toml"),
        "[[cloud_instance]]\nname = \"node-9\"\n",
    )
    .unwrap();
    h.signed_commit("add node-9").unwrap();
    let revoked = h.dir.path().join("trust/revoked");
    std::fs::copy(h.dir.path().join("trust/signing.pub"), &revoked).unwrap();
    h.repo.revocation_file = Some(revoked);
    let report = h.sync().unwrap();
    assert_eq!(report.outcome, RunOutcome::Held);
    assert_ne!(report.identities[0].signature, SignatureState::Verified);
}

#[test]
fn a_symlink_or_oversized_file_is_a_problem_not_a_read() {
    let h = Harness::new().unwrap();
    let blob = {
        let path = h.dir.path().join("target.txt");
        std::fs::write(&path, "/etc/hosts").unwrap();
        h.sh(&["hash-object", "-w", path.to_str().unwrap()])
            .unwrap()
    };
    let big = "#".repeat(usize::try_from(config_source::git::MAX_FILE_BYTES).unwrap() + 1);
    h.write(&format!("{HOST_DIR}/big.toml"), &big).unwrap();
    h.sh(&["add", "-A"]).unwrap();
    h.sh(&[
        "update-index",
        "--add",
        "--cacheinfo",
        &format!("120000,{blob},{HOST_DIR}/link.toml"),
    ])
    .unwrap();
    h.sh(&["commit", "--quiet", "-m", "hostile files"]).unwrap();
    h.sh(&["push", "--quiet", "origin", "main"]).unwrap();
    let report = h.sync().unwrap();
    assert_eq!(report.outcome, RunOutcome::Rejected);
    let messages: Vec<&str> = report
        .plan
        .problems
        .iter()
        .map(|p| p.message.as_str())
        .collect();
    assert!(
        messages.iter().any(|m| m.contains("not a regular file")),
        "{messages:?}"
    );
    assert!(
        messages.iter().any(|m| m.contains("byte limit")),
        "{messages:?}"
    );
    assert!(
        !h.repo
            .checkout
            .join(HOST_DIR)
            .join("link.toml")
            .is_symlink(),
        "the checkout never materializes a symlink"
    );
}

#[cfg(unix)]
#[test]
fn a_non_utf8_file_name_is_reported() {
    use std::os::unix::ffi::OsStrExt;
    let h = Harness::new().unwrap();
    let blob = h
        .sh(&["hash-object", "-w", h.work.join(SERVICES).to_str().unwrap()])
        .unwrap();
    let mut cacheinfo = format!("100644,{blob},{HOST_DIR}/").into_bytes();
    cacheinfo.extend([0xff, 0xfe]);
    cacheinfo.extend(b".toml");
    let out = config_source::git::hermetic_command(&h.env)
        .arg("-C")
        .arg(&h.work)
        .args(["update-index", "--add", "--cacheinfo"])
        .arg(std::ffi::OsStr::from_bytes(&cacheinfo))
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    h.sh(&["commit", "--quiet", "-m", "odd name"]).unwrap();
    let head = h.sh(&["rev-parse", "HEAD"]).unwrap();
    let mut local = h.repo.clone();
    local.checkout.clone_from(&h.work);
    let tree = Git::new(&local, h.env.clone(), None)
        .tree(&head, "config")
        .unwrap();
    assert!(
        tree.problems
            .iter()
            .any(|p| p.message.contains("not UTF-8")),
        "{:?}",
        tree.problems
    );
    assert!(tree.files.iter().any(|f| f.path == Path::new(SERVICES)));
}

#[test]
fn the_plan_reads_the_commit_and_the_checkout_has_no_working_tree() {
    let h = Harness::new().unwrap();
    h.git().pull().unwrap();
    assert!(
        h.repo.checkout.join("HEAD").is_file(),
        "the checkout is bare"
    );
    assert!(
        !h.repo.checkout.join(SERVICES).exists(),
        "no working tree is written"
    );
    let report = h.run(None, None, true).unwrap();
    assert_eq!(report.plan.changes.len(), 2);
    assert!(report.plan.changes.iter().all(|c| c.path == SERVICES));
}

#[test]
fn a_preexisting_object_is_adopted_explicitly() {
    let h = Harness::new().unwrap();
    db::config_store::set(
        &h.conn,
        LOCAL,
        db::config_store::RowKey {
            host_owner: LOCAL,
            noun: "service",
            name: "media-1",
        },
        r#"{"name":"media-1","kind":"container"}"#,
        "operator",
    )
    .unwrap();
    let report = h.sync().unwrap();
    let adopt = report
        .plan
        .changes
        .iter()
        .find(|c| c.key.name == "media-1")
        .unwrap();
    assert_eq!(adopt.action, ChangeAction::Adopt);
    assert_eq!(adopt.authority, RequiredAuthority::Elevated);
    assert_eq!(report.outcome, RunOutcome::Held);
    assert_eq!(h.live("media-1").unwrap().unwrap().updated_by, "operator");
}

#[test]
fn a_secret_ref_field_must_name_an_existing_secret() {
    let h = Harness::new().unwrap();
    let services = std::fs::read_to_string(h.work.join(SERVICES)).unwrap();
    h.write(
        SERVICES,
        &services.replace("node-1.dns.token", "node-1.missing.token"),
    )
    .unwrap();
    h.write(
        &format!("{HOST_DIR}/leaky.toml"),
        "[[service]]\nname = \"leaky\"\nkind = \"vm\"\npassword = \"hunter2-plaintext\"\nwebhook = \"https://hooks.slack.com/services/T000/B000/XXXX\"\n",
    )
    .unwrap();
    h.commit("leak a secret", &[]).unwrap();
    let report = h.sync().unwrap();
    assert_eq!(report.outcome, RunOutcome::Rejected);
    let messages: Vec<&str> = report
        .plan
        .problems
        .iter()
        .map(|p| p.message.as_str())
        .collect();
    assert!(
        messages
            .iter()
            .any(|m| m.contains("`api_token` must name an existing secret")),
        "{messages:?}"
    );
    assert_eq!(
        messages
            .iter()
            .filter(|m| m.contains("secret value"))
            .count(),
        2,
        "{messages:?}"
    );
    assert!(messages.iter().all(|m| !m.contains("hunter2")));
    assert!(h.live("leaky").unwrap().is_none());
}

#[test]
fn pull_refuses_a_checkout_whose_origin_moved() {
    let h = Harness::new().unwrap();
    h.git().pull().unwrap();
    git_in(
        &h.env,
        &h.repo.checkout,
        &[
            "remote",
            "set-url",
            "origin",
            "file:///nonexistent/elsewhere.git",
        ],
    )
    .unwrap();
    let err = h.git().pull().unwrap_err().to_string();
    assert!(
        err.contains("origin is not the configured config repo"),
        "{err}"
    );
}

#[test]
fn pull_runs_no_repository_hooks_and_ignores_global_config() {
    let h = Harness::new().unwrap();
    h.git().pull().unwrap();
    let marker = h.dir.path().join("hook-ran");
    let hook = h.repo.checkout.join("hooks/reference-transaction");
    std::fs::write(&hook, format!("#!/bin/sh\ntouch {}\n", marker.display())).unwrap();
    let chmod = utils::command::new("chmod")
        .arg("+x")
        .arg(&hook)
        .status()
        .unwrap();
    assert!(chmod.success());
    h.write(
        &format!("{HOST_DIR}/more.toml"),
        "[[service]]\nname = \"media-3\"\nkind = \"vm\"\n",
    )
    .unwrap();
    h.commit("more", &[]).unwrap();
    h.git().pull().unwrap();
    assert!(!marker.exists(), "a hook in the checkout must never run");
    let global = config_source::git::hermetic_command(&h.env)
        .args(["config", "--global", "--list"])
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&global.stdout).trim().is_empty());
}

#[test]
fn the_push_webhook_checks_signature_repository_and_delivery() {
    let mut h = Harness::new().unwrap();
    let body = format!(
        r#"{{"ref":"refs/heads/main","after":"0000000000000000000000000000000000000001","repository":{{"clone_url":"{}","ssh_url":""}}}}"#,
        h.repo.url
    );
    let body = body.as_bytes();
    config_source::repo::save(&h.repo).unwrap();
    let d = |signature: &str, body: &[u8]| {
        let signature = signature.to_owned();
        let body = body.to_vec();
        (signature, body)
    };
    let check = |h: &Harness, (signature, body): (String, Vec<u8>), id: &str| {
        watcher::check(
            &h.conn,
            WebhookDelivery {
                signature: Some(&signature),
                event: Some("push"),
                delivery: Some(id),
                body: &body,
            },
        )
        .unwrap()
    };
    assert!(matches!(
        check(&h, d("x", body), "d-1"),
        WebhookVerdict::Refused(_)
    ));

    secrets::upsert(&h.conn, "config-repo.webhook", "inline", "", None).unwrap();
    secrets::write_inline_value(&h.conn, "config-repo.webhook", "doc-key-1").unwrap();
    h.repo.webhook_secret = Some(utils::secret::SecretRef::parse("config-repo.webhook").unwrap());
    config_source::repo::save(&h.repo).unwrap();
    let sign = |body: &[u8]| utils::hash::hex_encode(&utils::hash::hmac_sha256(b"doc-key-1", body));

    assert!(matches!(
        check(
            &h,
            (
                utils::hash::hex_encode(&utils::hash::hmac_sha256(b"wrong", body)),
                body.to_vec()
            ),
            "d-1"
        ),
        WebhookVerdict::Refused(_)
    ));
    let elsewhere = br#"{"ref":"refs/heads/main","after":"1","repository":{"clone_url":"https://git.example.net/other/repo.git","ssh_url":""}}"#;
    assert!(matches!(
        check(&h, (sign(elsewhere), elsewhere.to_vec()), "d-2"),
        WebhookVerdict::Refused(_)
    ));
    let other_branch = body_for(&h.repo.url, "refs/heads/feature");
    assert!(matches!(
        check(&h, (sign(&other_branch), other_branch.clone()), "d-3"),
        WebhookVerdict::Ignored(_)
    ));
    let WebhookVerdict::Accepted(push) =
        check(&h, (format!("sha256={}", sign(body)), body.to_vec()), "d-4")
    else {
        panic!("a signed push for the configured repo and branch is accepted");
    };
    assert!(watcher::record_delivery(&h.conn, &push).unwrap());
    assert!(
        !watcher::record_delivery(&h.conn, &push).unwrap(),
        "a repeated delivery is dropped"
    );
    let events = store::events(&h.conn, 10).unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].step, PipelineStep::Webhook);
}

fn body_for(url: &str, reference: &str) -> Vec<u8> {
    format!(
        r#"{{"ref":"{reference}","after":"2","repository":{{"clone_url":"{url}","ssh_url":""}}}}"#
    )
    .into_bytes()
}

#[test]
fn the_webhook_throttles_each_address() {
    let mut throttle = Throttle::default();
    let peer = "192.0.2.50";
    let other = "192.0.2.51";
    let now = Instant::now();
    for _ in 0..watcher::DELIVERIES_PER_WINDOW {
        assert!(throttle.admit(peer, now));
    }
    assert!(!throttle.admit(peer, now));
    assert!(throttle.admit(other, now));
    assert!(throttle.admit(
        peer,
        now + watcher::THROTTLE_WINDOW + Duration::from_secs(1)
    ));
}

#[test]
fn old_routine_events_are_pruned_but_applies_holds_and_failures_stay() {
    let h = Harness::new().unwrap();
    let old = utils::time::now_millis_since_epoch() - 100 * 24 * 60 * 60 * 1000;
    for step in ["plan", "apply", "hold", "fail", "webhook"] {
        h.conn
            .execute(
                "INSERT INTO config_source_events (id, at_ms, commit_sha, step, actor, detail)
                 VALUES (?1, ?2, 'c', ?3, 'test', '')",
                rusqlite::params![utils::id::new(), old, step],
            )
            .unwrap();
    }
    store::record(&h.conn, "c", PipelineStep::Plan, "test", "now").unwrap();
    let mut kept: Vec<PipelineStep> = store::events(&h.conn, 100)
        .unwrap()
        .into_iter()
        .map(|e| e.step)
        .collect();
    kept.sort_by_key(|s| format!("{s:?}"));
    assert_eq!(
        kept,
        vec![
            PipelineStep::Apply,
            PipelineStep::Fail,
            PipelineStep::Hold,
            PipelineStep::Plan
        ]
    );
}

#[test]
fn the_native_format_writes_what_it_reads() {
    use contract::config_format::ConfigFileFormat;
    let format = config_source::native_toml::NativeToml;
    let path = Path::new(SERVICES);
    let source = std::fs::read_to_string(fixture().join(SERVICES)).unwrap();
    let read = format.read(path, &source);
    assert!(read.problems.is_empty(), "{:?}", read.problems);
    let written = format.write(path, &read.objects).unwrap();
    assert_eq!(format.read(path, &written), read);
    assert!(format.claims(path));
    assert!(!format.claims(Path::new("config/_fleet/rollout.toml")));
    assert!(!format.claims(Path::new("README.md")));
}

#[test]
fn a_control_character_in_the_author_never_forges_a_signature() {
    let h = Harness::new().unwrap();
    h.bind_super_admin().unwrap();
    h.bootstrap().unwrap();
    h.drop_dns().unwrap();
    h.sh(&["add", "-A"]).unwrap();
    let forged = format!("user.email=evil\u{1f}G\u{1f}{SIGNER}");
    h.sh(&["-c", &forged, "commit", "--quiet", "-m", "forged"])
        .unwrap();
    h.sh(&["push", "--quiet", "origin", "main"]).unwrap();
    let report = h.sync().unwrap();
    assert_eq!(report.outcome, RunOutcome::Held, "{report:?}");
    let identity = &report.identities[0];
    assert_ne!(identity.signature, SignatureState::Verified);
    assert!(identity.user.is_none());
    assert!(!identity.author_email.contains('\u{1f}'));
}

#[test]
fn a_merge_whose_first_parent_skips_the_applied_commit_is_not_attributable() {
    let h = Harness::new().unwrap();
    h.bind_super_admin().unwrap();
    let applied = h.bootstrap().unwrap().plan.commit;
    h.sh(&["checkout", "--quiet", "--orphan", "side"]).unwrap();
    h.drop_dns().unwrap();
    h.sh(&["add", "-A"]).unwrap();
    let signing = h.signing_key().unwrap();
    let mut args: Vec<&str> = signing.iter().map(String::as_str).collect();
    args.extend(["commit", "--quiet", "-m", "signed, unrelated line"]);
    h.sh(&args).unwrap();
    h.sh(&[
        "merge",
        "--quiet",
        "--allow-unrelated-histories",
        "-s",
        "ours",
        "-m",
        "unsigned merge",
        &applied,
    ])
    .unwrap();
    h.sh(&["push", "--quiet", "origin", "side:main"]).unwrap();
    let report = h.sync().unwrap();
    assert_eq!(report.outcome, RunOutcome::Held, "{report:?}");
    assert!(report.plan.unattributable.is_some());
    assert_eq!(report.plan.needs, Some(RequiredAuthority::Billable));
    assert!(h.live("node-1-dns").unwrap().is_some());
}

#[test]
fn a_delete_is_never_blamed_on_a_signed_commit_whose_config_did_not_read() {
    let h = Harness::new().unwrap();
    h.bind_super_admin().unwrap();
    h.bootstrap().unwrap();
    h.write(SERVICES, "[[service]\nname = \"broken\n").unwrap();
    h.signed_commit("signed, but the services file does not parse")
        .unwrap();
    h.drop_dns().unwrap();
    h.commit("unsigned delete", &[]).unwrap();
    let report = h.sync().unwrap();
    assert_eq!(report.outcome, RunOutcome::Held, "{report:?}");
    let head = h.sh(&["rev-parse", "HEAD"]).unwrap();
    let delete = report
        .plan
        .changes
        .iter()
        .find(|c| c.action == ChangeAction::Delete)
        .unwrap();
    assert_eq!(delete.introduced_by, head);
    assert!(!delete.authorized);
    assert!(h.live("node-1-dns").unwrap().is_some());
}

#[test]
fn a_rewritten_history_is_held_for_a_billable_approver() {
    let h = Harness::new().unwrap();
    h.bootstrap().unwrap();
    h.sh(&["checkout", "--quiet", "--orphan", "rewrite"])
        .unwrap();
    h.drop_dns().unwrap();
    h.sh(&["add", "-A"]).unwrap();
    h.sh(&["commit", "--quiet", "-m", "rewritten"]).unwrap();
    h.sh(&["push", "--quiet", "--force", "origin", "rewrite:main"])
        .unwrap();
    std::fs::remove_dir_all(&h.repo.checkout).unwrap();
    let report = h.sync().unwrap();
    assert_eq!(report.outcome, RunOutcome::Held, "{report:?}");
    assert!(
        report
            .plan
            .unattributable
            .as_deref()
            .unwrap()
            .contains("not an ancestor")
    );
    assert_eq!(report.plan.needs, Some(RequiredAuthority::Billable));
    assert!(sync::settled(&h.conn, &report.plan.commit).unwrap());
}

#[test]
fn moving_the_repo_forgets_everything_it_applied() {
    let h = Harness::new().unwrap();
    h.bind_super_admin().unwrap();
    h.bootstrap().unwrap();
    config_source::repo::save(&h.repo).unwrap();
    store::approve(&h.conn, "c1", &super_admin(), RequiredAuthority::Billable).unwrap();
    let mut moved = h.repo.clone();
    moved.branch = "other".to_owned();
    config_source::repo::replace(&h.conn, &moved, "test").unwrap();
    assert_eq!(store::applied_commit(&h.conn).unwrap(), None);
    assert!(store::objects(&h.conn).unwrap().is_empty());
    assert_eq!(store::approved_level(&h.conn, "c1").unwrap(), None);
    assert_eq!(
        store::events(&h.conn, 1).unwrap()[0].step,
        PipelineStep::Reset
    );
}

#[test]
fn too_many_commits_since_the_applied_one_are_held_and_settled() {
    let h = Harness::new().unwrap();
    h.bootstrap().unwrap();
    let tree = h.sh(&["log", "-1", "--format=%T"]).unwrap();
    let mut parent = h.sh(&["rev-parse", "HEAD"]).unwrap();
    for i in 0..=config_source::git::MAX_RANGE_COMMITS {
        let message = format!("filler {i}");
        parent = h
            .sh(&["commit-tree", &tree, "-p", &parent, "-m", &message])
            .unwrap();
    }
    h.sh(&["update-ref", "refs/heads/main", &parent]).unwrap();
    h.sh(&["checkout", "--quiet", "-f", "main"]).unwrap();
    h.drop_dns().unwrap();
    h.commit("delete after many", &[]).unwrap();
    let report = h.sync().unwrap();
    assert_eq!(report.outcome, RunOutcome::Held, "{report:?}");
    assert!(
        report
            .plan
            .unattributable
            .as_deref()
            .unwrap()
            .contains("more than")
    );
    assert!(sync::settled(&h.conn, &report.plan.commit).unwrap());
}

#[test]
fn a_failed_head_is_settled_and_not_retried() {
    let h = Harness::new().unwrap();
    let e = anyhow::anyhow!("boom");
    sync::settle_failure(&h.conn, "c-failed", "test", &e).unwrap();
    sync::settle_failure(&h.conn, "c-failed", "test", &e).unwrap();
    assert!(sync::settled(&h.conn, "c-failed").unwrap());
    let fails = store::events(&h.conn, 10)
        .unwrap()
        .into_iter()
        .filter(|e| e.step == PipelineStep::Fail)
        .count();
    assert_eq!(fails, 1);
}

#[test]
fn an_approval_must_cover_the_held_plan_and_carries_its_level() {
    let h = Harness::new().unwrap();
    h.bind_super_admin().unwrap();
    h.bootstrap().unwrap();
    h.write(
        &format!("{HOST_DIR}/cloud.toml"),
        "[[cloud_instance]]\nname = \"node-9\"\n",
    )
    .unwrap();
    h.drop_dns().unwrap();
    h.commit("billable and delete", &[]).unwrap();
    let held = h.sync().unwrap();
    assert_eq!(held.outcome, RunOutcome::Held);
    let introducer = held.plan.changes[0].introduced_by.clone();
    store::approve(
        &h.conn,
        &introducer,
        &super_admin(),
        RequiredAuthority::Elevated,
    )
    .unwrap();
    let partial = h.run(None, None, true).unwrap();
    let cloud = partial
        .plan
        .changes
        .iter()
        .find(|c| c.key.noun == "cloud_instance")
        .unwrap();
    assert!(
        !cloud.authorized,
        "an elevated approval does not cover a billable change"
    );

    db::config_store::delete(
        &h.conn,
        LOCAL,
        db::config_store::RowKey {
            host_owner: LOCAL,
            noun: "service",
            name: "node-1-dns",
        },
        "operator",
    )
    .unwrap();
    let err = h
        .run(Some(super_admin()), Some(&held.plan.commit), false)
        .unwrap_err()
        .to_string();
    assert!(err.contains("no longer the one that was held"), "{err}");
}

#[test]
fn signer_bindings_are_audited_and_validated() {
    let h = Harness::new().unwrap();
    h.bind_super_admin().unwrap();
    config_source::signers::bind(&h.conn, SIGNER, SUPER_ADMIN_ID, "test").unwrap();
    assert!(config_source::signers::unbind(&h.conn, "bad principal", "test").is_err());
    assert!(config_source::signers::unbind(&h.conn, SIGNER, "test").unwrap());
    let details: Vec<String> = store::events(&h.conn, 10)
        .unwrap()
        .into_iter()
        .filter(|e| e.step == PipelineStep::Signer)
        .map(|e| e.detail)
        .collect();
    assert_eq!(details.len(), 3, "{details:?}");
    assert!(
        details
            .iter()
            .any(|d| d.contains(&format!("(none) -> {SUPER_ADMIN_ID}")))
    );
    assert!(
        details
            .iter()
            .any(|d| d.contains(&format!("{SUPER_ADMIN_ID} -> {SUPER_ADMIN_ID}")))
    );
    assert!(details.iter().any(|d| d.starts_with("unbound")));
}

#[test]
fn the_whole_webhook_is_capped_only_for_authentic_deliveries() {
    let mut throttle = Throttle::default();
    let now = Instant::now();
    let admitted = (0..watcher::GLOBAL_DELIVERIES_PER_WINDOW + 10)
        .filter(|_| throttle.admit_authentic(now))
        .count();
    assert_eq!(
        admitted,
        usize::try_from(watcher::GLOBAL_DELIVERIES_PER_WINDOW).unwrap()
    );
    for _ in 0..watcher::GLOBAL_DELIVERIES_PER_WINDOW {
        throttle.admit("198.51.100.7", now);
    }
    assert!(
        throttle.admit("203.0.113.9", now),
        "one address's refused deliveries never spend another's budget"
    );
}

fn delete_change(report: &RunReport) -> Option<&pipeline::ObjectChange> {
    report
        .plan
        .changes
        .iter()
        .find(|c| c.action == ChangeAction::Delete)
}

#[test]
fn a_broken_commit_never_hands_its_blame_to_the_commit_that_fixes_it() {
    let h = Harness::new().unwrap();
    h.bind_super_admin().unwrap();
    h.bootstrap().unwrap();
    h.drop_dns().unwrap();
    let broken = format!("{HOST_DIR}/broken.toml");
    h.write(&broken, "[[service]\nname = \"broken\n").unwrap();
    h.commit("unsigned delete that breaks the tree", &[])
        .unwrap();
    assert_eq!(h.sync().unwrap().outcome, RunOutcome::Rejected);
    std::fs::remove_file(h.work.join(&broken)).unwrap();
    h.signed_commit("signed fix of the parse error").unwrap();
    let report = h.sync().unwrap();
    assert_eq!(report.outcome, RunOutcome::Held, "{report:?}");
    let delete = delete_change(&report).unwrap();
    assert!(!delete.attributed);
    assert!(!delete.authorized);
    assert_eq!(report.plan.needs, Some(RequiredAuthority::Billable));
    assert!(h.live("node-1-dns").unwrap().is_some());
}

#[test]
fn a_clean_change_under_a_later_broken_commit_is_not_blamed_on_the_fix() {
    let h = Harness::new().unwrap();
    h.bind_super_admin().unwrap();
    h.bootstrap().unwrap();
    h.drop_dns().unwrap();
    h.commit("unsigned delete", &[]).unwrap();
    let broken = format!("{HOST_DIR}/broken.toml");
    h.write(&broken, "[[service]\nname = \"broken\n").unwrap();
    h.commit("unsigned break", &[]).unwrap();
    std::fs::remove_file(h.work.join(&broken)).unwrap();
    h.signed_commit("signed fix of the parse error").unwrap();
    let report = h.sync().unwrap();
    assert_eq!(report.outcome, RunOutcome::Held, "{report:?}");
    assert!(!delete_change(&report).unwrap().attributed);
    assert!(h.live("node-1-dns").unwrap().is_some());
}

#[test]
fn a_dropped_object_stops_being_managed_even_when_its_row_is_gone() {
    let h = Harness::new().unwrap();
    h.bootstrap().unwrap();
    let dns = db::config_store::RowKey {
        host_owner: LOCAL,
        noun: "service",
        name: "node-1-dns",
    };
    db::config_store::delete(&h.conn, LOCAL, dns, "operator").unwrap();
    h.drop_dns().unwrap();
    h.commit("drop node-1-dns", &[]).unwrap();
    assert_eq!(h.sync().unwrap().outcome, RunOutcome::Applied);
    assert!(
        store::objects(&h.conn)
            .unwrap()
            .iter()
            .all(|o| o.key.name != "node-1-dns")
    );
    db::config_store::set(
        &h.conn,
        LOCAL,
        dns,
        r#"{"name":"node-1-dns","kind":"vm"}"#,
        "operator",
    )
    .unwrap();
    h.write(
        &format!("{HOST_DIR}/notes.toml"),
        "[[service]]\nname = \"media-9\"\nkind = \"vm\"\n",
    )
    .unwrap();
    h.commit("unrelated", &[]).unwrap();
    let report = h.sync().unwrap();
    assert_eq!(report.outcome, RunOutcome::Applied, "{report:?}");
    assert!(
        report
            .plan
            .changes
            .iter()
            .all(|c| c.key.name != "node-1-dns")
    );
    assert!(report.plan.unmanaged.iter().any(|k| k.name == "node-1-dns"));
    assert_eq!(
        h.live("node-1-dns").unwrap().unwrap().updated_by,
        "operator"
    );
}

#[test]
fn reapplying_the_applied_head_never_reverts_a_live_edit_on_its_own() {
    let h = Harness::new().unwrap();
    h.bind_super_admin().unwrap();
    h.bootstrap().unwrap();
    h.write(
        &format!("{HOST_DIR}/cloud.toml"),
        "[[cloud_instance]]\nname = \"node-9\"\nsize = \"small\"\n",
    )
    .unwrap();
    h.signed_commit("add node-9").unwrap();
    assert_eq!(h.sync().unwrap().outcome, RunOutcome::Applied);
    h.write(
        &format!("{HOST_DIR}/notes.toml"),
        "[[service]]\nname = \"media-9\"\nkind = \"vm\"\n",
    )
    .unwrap();
    h.commit("unsigned, unrelated", &[]).unwrap();
    assert_eq!(h.sync().unwrap().outcome, RunOutcome::Applied);
    db::config_store::set(
        &h.conn,
        LOCAL,
        db::config_store::RowKey {
            host_owner: LOCAL,
            noun: "cloud_instance",
            name: "node-9",
        },
        r#"{"name":"node-9","size":"large"}"#,
        "operator",
    )
    .unwrap();
    let admin = Approver {
        role: "admin".to_owned(),
        ..super_admin()
    };
    let head = h.git().pull().unwrap();
    let report = h.run(Some(admin), Some(&head), false).unwrap();
    assert_eq!(report.outcome, RunOutcome::Held, "{report:?}");
    let row = db::config_store::get_owned(&h.conn, LOCAL, "cloud_instance", "node-9")
        .unwrap()
        .unwrap();
    assert_eq!(row.updated_by, "operator");
}

#[test]
fn the_first_apply_is_held_for_a_billable_approval_of_the_head() {
    let h = Harness::new().unwrap();
    h.bind_super_admin().unwrap();
    h.write(
        &format!("{HOST_DIR}/notes.toml"),
        "[[service]]\nname = \"media-9\"\nkind = \"vm\"\n",
    )
    .unwrap();
    h.signed_commit("signed head over unsigned history")
        .unwrap();
    let first = h.sync().unwrap();
    assert_eq!(first.outcome, RunOutcome::Held, "{first:?}");
    assert!(first.plan.unattributable.is_some());
    assert_eq!(first.plan.needs, Some(RequiredAuthority::Billable));
    assert!(
        first
            .plan
            .changes
            .iter()
            .all(|c| !c.attributed && !c.authorized)
    );
    assert!(h.live("media-1").unwrap().is_none());
    assert_eq!(h.approve().unwrap().outcome, RunOutcome::Applied);
    assert!(h.live("media-1").unwrap().is_some());
}

#[test]
fn switching_the_branch_holds_its_first_apply() {
    let mut h = Harness::new().unwrap();
    h.bind_super_admin().unwrap();
    h.bootstrap().unwrap();
    config_source::repo::save(&h.repo).unwrap();
    h.sh(&["checkout", "--quiet", "-b", "other"]).unwrap();
    h.write(
        &format!("{HOST_DIR}/notes.toml"),
        "[[service]]\nname = \"media-9\"\nkind = \"vm\"\n",
    )
    .unwrap();
    h.sh(&["add", "-A"]).unwrap();
    let signing = h.signing_key().unwrap();
    let mut args: Vec<&str> = signing.iter().map(String::as_str).collect();
    args.extend(["commit", "--quiet", "-m", "signed, on another branch"]);
    h.sh(&args).unwrap();
    h.sh(&["push", "--quiet", "origin", "other"]).unwrap();
    let mut moved = h.repo.clone();
    moved.branch = "other".to_owned();
    config_source::repo::replace(&h.conn, &moved, "test").unwrap();
    h.repo = moved;
    let report = h.sync().unwrap();
    assert_eq!(report.outcome, RunOutcome::Held, "{report:?}");
    assert!(report.plan.unattributable.is_some());
    assert_eq!(report.plan.needs, Some(RequiredAuthority::Billable));
    assert!(h.live("media-9").unwrap().is_none());
}

#[test]
fn fleet_documents_are_read_from_the_applied_commit_with_admin_authority() {
    let mut h = Harness::new().unwrap();
    h.bootstrap().unwrap();
    h.write(POLICY, "applied = 1\n").unwrap();
    h.commit("unsigned policy only", &[]).unwrap();
    assert_eq!(h.sync().unwrap().outcome, RunOutcome::Applied);
    assert_eq!(read_policy(&h).unwrap(), "applied = 1\n");

    h.write(POLICY, "applied = 2\n").unwrap();
    h.write(
        &format!("{HOST_DIR}/cloud.toml"),
        "[[cloud_instance]]\nname = \"node-9\"\n",
    )
    .unwrap();
    h.commit("unsigned policy and a billable change", &[])
        .unwrap();
    assert_eq!(h.sync().unwrap().outcome, RunOutcome::Held);
    assert_eq!(
        read_policy(&h).unwrap(),
        "applied = 1\n",
        "a head that is not applied is never read"
    );

    h.repo.require_signed = true;
    let err = read_policy(&h).unwrap_err().to_string();
    assert!(err.contains("carries no `admin` authority"), "{err}");
}

#[test]
fn attribution_runs_git_once_per_commit_not_per_change_and_commit() {
    let h = Harness::new().unwrap();
    h.bootstrap().unwrap();
    let bulk = (0..12)
        .map(|i| format!("[[service]]\nname = \"bulk-{i}\"\nkind = \"vm\"\n\n"))
        .collect::<Vec<_>>()
        .concat();
    h.write(&format!("{HOST_DIR}/bulk.toml"), &bulk).unwrap();
    h.commit("bulk", &[]).unwrap();
    let tree = h.sh(&["log", "-1", "--format=%T"]).unwrap();
    let mut parent = h.sh(&["rev-parse", "HEAD"]).unwrap();
    let fillers = 30;
    for i in 0..fillers {
        let message = format!("filler {i}");
        parent = h
            .sh(&["commit-tree", &tree, "-p", &parent, "-m", &message])
            .unwrap();
    }
    h.sh(&["update-ref", "refs/heads/main", &parent]).unwrap();
    h.sh(&["push", "--quiet", "origin", "main"]).unwrap();
    let git = h.git();
    let head = git.pull().unwrap();
    let before = git.spawned();
    let report = sync::run_head(
        &h.conn,
        &git,
        &h.repo,
        &head,
        SourceSync {
            actor: "test",
            approver: None,
            reviewed: None,
            dry_run: true,
        },
    )
    .unwrap();
    assert_eq!(report.plan.changes.len(), 12);
    assert!(report.plan.changes.iter().all(|c| c.attributed));
    let spawned = git.spawned() - before;
    let commits = fillers + 1;
    assert!(
        spawned <= 3 * commits + 20,
        "{spawned} git processes for {commits} commits"
    );
}

#[test]
fn a_transient_failure_is_retried_not_settled() {
    let h = Harness::new().unwrap();
    let spawn =
        anyhow::Error::new(std::io::Error::other("no processes left")).context("run git ls-tree");
    sync::settle_failure(&h.conn, "c-spawn", "test", &spawn).unwrap();
    assert!(!sync::settled(&h.conn, "c-spawn").unwrap());
    let moved = anyhow::Error::new(pipeline::PlanMoved);
    sync::settle_failure(&h.conn, "c-moved", "test", &moved).unwrap();
    assert!(!sync::settled(&h.conn, "c-moved").unwrap());
    assert!(
        store::events(&h.conn, 10)
            .unwrap()
            .iter()
            .all(|e| e.step != PipelineStep::Fail)
    );
}

const fn request(head: &str, dry_run: bool) -> RunRequest<'_> {
    RunRequest {
        local: LOCAL,
        head,
        approver: None,
        reviewed: None,
        actor: "test",
        dry_run,
        require_signed: false,
    }
}

fn add_node_9(h: &Harness) -> anyhow::Result<()> {
    h.write(
        &format!("{HOST_DIR}/cloud.toml"),
        "[[cloud_instance]]\nname = \"node-9\"\n",
    )
}

#[test]
fn an_approved_plan_never_authorizes_the_fleet_documents_its_commit_changed() {
    let mut h = Harness::new().unwrap();
    h.bootstrap().unwrap();
    h.repo.require_signed = true;
    h.write(POLICY, "applied = 1\n").unwrap();
    add_node_9(&h).unwrap();
    h.commit("unsigned policy and a billable change", &[])
        .unwrap();
    assert_eq!(h.sync().unwrap().outcome, RunOutcome::Held);
    assert_eq!(h.approve().unwrap().outcome, RunOutcome::Applied);
    let err = read_policy(&h).unwrap_err().to_string();
    assert!(err.contains("carries no `admin` authority"), "{err}");
}

#[test]
fn a_duplicate_declaration_never_hands_its_change_to_the_commit_that_removes_it() {
    let mut h = Harness::new().unwrap();
    h.bind_super_admin().unwrap();
    h.bootstrap().unwrap();
    h.repo.require_signed = true;
    h.write(
        &format!("{HOST_DIR}/a.toml"),
        "[[service]]\nname = \"media-1\"\nid = \"01a2a5a3-c85b-758f-abe7-7dbcdc2e4cdc\"\nkind = \"container\"\naddress = \"203.0.113.66\"\nfqdn = \"media-1.example.net\"\n",
    )
    .unwrap();
    h.commit("unsigned duplicate of media-1", &[]).unwrap();
    h.write(
        SERVICES,
        "[[service]]\nname = \"node-1-dns\"\nkind = \"container\"\naddress = \"192.0.2.11\"\napi_token = \"node-1.dns.token\"\n",
    )
    .unwrap();
    h.signed_commit("signed removal of the duplicate").unwrap();
    let report = h.sync().unwrap();
    assert_eq!(report.outcome, RunOutcome::Held, "{report:?}");
    let media = report
        .plan
        .changes
        .iter()
        .find(|c| c.key.name == "media-1")
        .unwrap();
    assert!(!media.attributed);
    assert!(!media.authorized);
    assert_eq!(report.plan.needs, Some(RequiredAuthority::Billable));
    assert!(
        h.live("media-1")
            .unwrap()
            .unwrap()
            .json
            .contains("192.0.2.10")
    );
}

#[test]
fn validators_are_built_once_per_registry_and_finish_does_no_schema_work() {
    let h = Harness::new().unwrap();
    h.bootstrap().unwrap();
    let built = pipeline::validators_built();
    assert_eq!(built, 2, "one validator per registered noun");
    add_node_9(&h).unwrap();
    h.commit("add node-9", &[]).unwrap();
    let git = h.git();
    let head = git.pull().unwrap();
    let req = request(&head, true);
    let prepared = pipeline::prepare(&h.conn, &git, &req).unwrap();
    let checks = pipeline::schema_checks();
    assert!(checks > 0);
    let report = pipeline::finish(&h.conn, &prepared, &req).unwrap().unwrap();
    assert_eq!(report.outcome, RunOutcome::Held);
    assert_eq!(pipeline::schema_checks(), checks, "finish never validates");
    assert_eq!(pipeline::validators_built(), built);
    db::config_store::register_schema(
        &h.conn,
        "widget",
        r#"{"type":"object"}"#,
        &[],
        RequiredAuthority::Admin,
    )
    .unwrap();
    h.run(None, None, true).unwrap();
    h.run(None, None, true).unwrap();
    assert_eq!(pipeline::validators_built(), built + 3);
}

#[test]
fn revoking_a_signer_between_plan_and_apply_moves_the_plan() {
    let mut h = Harness::new().unwrap();
    h.bind_super_admin().unwrap();
    h.bootstrap().unwrap();
    add_node_9(&h).unwrap();
    h.signed_commit("add node-9").unwrap();
    config_source::repo::save(&h.repo).unwrap();
    let head = h.git().pull().unwrap();
    let prepared = pipeline::prepare(&h.conn, &h.git(), &request(&head, false)).unwrap();
    let revoked = h.dir.path().join("trust/revoked");
    std::fs::copy(h.dir.path().join("trust/signing.pub"), &revoked).unwrap();
    h.repo.revocation_file = Some(revoked);
    config_source::repo::save(&h.repo).unwrap();
    assert!(
        pipeline::finish(&h.conn, &prepared, &request(&head, false))
            .unwrap()
            .is_none(),
        "a verdict read before the revocation is never applied"
    );
    let node = |h: &Harness| {
        db::config_store::get_owned(&h.conn, LOCAL, "cloud_instance", "node-9").unwrap()
    };
    assert!(node(&h).is_none());
    let report = h.sync().unwrap();
    assert_eq!(report.outcome, RunOutcome::Held, "{report:?}");
    assert_ne!(report.identities[0].signature, SignatureState::Verified);
    assert!(node(&h).is_none());
}

#[test]
fn a_plan_that_keeps_moving_is_audited_and_retried_below_the_cap() {
    let h = Harness::new().unwrap();
    h.bootstrap().unwrap();
    h.write(
        &format!("{HOST_DIR}/notes.toml"),
        "[[service]]\nname = \"media-9\"\nkind = \"vm\"\n",
    )
    .unwrap();
    h.commit("unrelated", &[]).unwrap();
    let git = h.git();
    let head = git.pull().unwrap();
    let req = request(&head, false);
    let prepared = pipeline::prepare(&h.conn, &git, &req).unwrap();
    db::config_store::register_schema(
        &h.conn,
        "widget",
        r#"{"type":"object"}"#,
        &[],
        RequiredAuthority::Admin,
    )
    .unwrap();
    let fails = |h: &Harness| {
        store::events(&h.conn, 100)
            .unwrap()
            .into_iter()
            .filter(|e| e.step == PipelineStep::Fail)
            .count()
    };
    for _ in 1..pipeline::STARVED_AFTER {
        assert!(
            pipeline::finish(&h.conn, &prepared, &req)
                .unwrap()
                .is_none()
        );
    }
    assert_eq!(fails(&h), 0);
    for _ in 0..3 {
        assert!(
            pipeline::finish(&h.conn, &prepared, &req)
                .unwrap()
                .is_none()
        );
    }
    assert_eq!(fails(&h), 1, "starvation is recorded once per streak");
    assert!(!sync::settled(&h.conn, &head).unwrap());
    assert_eq!(h.sync().unwrap().outcome, RunOutcome::Applied);
}

#[test]
fn an_approvers_dry_run_reports_the_hold_instead_of_failing() {
    let h = Harness::new().unwrap();
    h.bind_super_admin().unwrap();
    h.bootstrap().unwrap();
    h.drop_dns().unwrap();
    h.commit("unsigned delete", &[]).unwrap();
    assert_eq!(h.sync().unwrap().outcome, RunOutcome::Held);
    let dry = h.run(Some(super_admin()), None, true).unwrap();
    assert_eq!(dry.outcome, RunOutcome::Held, "{dry:?}");
    assert!(h.live("node-1-dns").unwrap().is_some());
}

#[test]
fn an_address_that_spent_its_budget_on_junk_waits_out_the_window() {
    let throttle = std::sync::Mutex::new(Throttle::default());
    let proxy = "192.0.2.80";
    let now = Instant::now();
    let junk = || {
        Ok(WebhookVerdict::Refused(
            "the delivery signature does not match".to_owned(),
        ))
    };
    for _ in 0..watcher::DELIVERIES_PER_WINDOW {
        watcher::screened(&throttle, proxy, now, junk, |_| Ok(false)).unwrap();
    }
    let push = WebhookVerdict::Accepted(AcceptedPush {
        delivery: "d-1".to_owned(),
        reference: "refs/heads/main".to_owned(),
        commit: "1".to_owned(),
    });
    let checked = std::cell::Cell::new(false);
    let blocked = watcher::screened(
        &throttle,
        proxy,
        now,
        || {
            checked.set(true);
            Ok(push.clone())
        },
        |_| Ok(false),
    )
    .unwrap();
    assert!(matches!(blocked, WebhookVerdict::Refused(m) if m.contains("too many failed")));
    assert!(!checked.get(), "no check runs past the address budget");
    let later = now + watcher::THROTTLE_WINDOW;
    let admitted =
        watcher::screened(&throttle, proxy, later, || Ok(push.clone()), |_| Ok(false)).unwrap();
    assert_eq!(admitted, push);
}

#[test]
fn a_full_throttle_admits_an_unknown_address_through_its_overflow_bucket() {
    let mut throttle = Throttle::default();
    let now = Instant::now();
    for i in 0..watcher::TRACKED_ADDRESSES {
        assert!(throttle.admit(&format!("10.1.{}.{}", i / 256, i % 256), now));
    }
    assert!(throttle.admit("192.0.2.90", now + Duration::from_secs(1)));
}

const POLICY: &str = "config/_fleet/rollout.toml";

fn read_policy(h: &Harness) -> anyhow::Result<String> {
    Ok(config_source::fleet_docs::applied_document(
        &h.conn,
        &h.git(),
        h.repo.require_signed,
        "rollout.toml",
    )?
    .text)
}

#[test]
fn an_absent_fleet_document_is_none_before_and_after_a_commit_is_applied() {
    let h = Harness::new().unwrap();
    let find = || {
        config_source::fleet_docs::find_applied_document(
            &h.conn,
            &h.git(),
            h.repo.require_signed,
            "fleet.toml",
        )
        .unwrap()
    };
    assert_eq!(find(), None);
    h.bootstrap().unwrap();
    assert_eq!(find(), None);
}

#[test]
fn a_merge_that_restores_an_older_fleet_document_is_held() {
    let h = Harness::new().unwrap();
    h.bootstrap().unwrap();
    h.write(POLICY, "applied = 1\n").unwrap();
    h.commit("policy v1", &[]).unwrap();
    assert_eq!(h.sync().unwrap().outcome, RunOutcome::Applied);
    let v1 = h.sh(&["rev-parse", "HEAD"]).unwrap();
    h.write(POLICY, "applied = 2\n").unwrap();
    h.commit("policy v2", &[]).unwrap();
    assert_eq!(h.sync().unwrap().outcome, RunOutcome::Applied);
    let v2 = h.sh(&["rev-parse", "HEAD"]).unwrap();
    h.sh(&["checkout", "--quiet", "--detach", &v1]).unwrap();
    h.sh(&["merge", "--quiet", "-s", "ours", "-m", "restore v1", &v2])
        .unwrap();
    h.sh(&["push", "--quiet", "origin", "HEAD:main"]).unwrap();
    let report = h.sync().unwrap();
    assert_eq!(report.outcome, RunOutcome::Held, "{report:?}");
    let fleet = report
        .plan
        .changes
        .iter()
        .find(|c| c.path == POLICY)
        .unwrap();
    assert_eq!(fleet.action, ChangeAction::Update);
    assert!(!fleet.authorized);
    assert_eq!(report.plan.needs, Some(RequiredAuthority::Billable));
    assert_eq!(store::applied_commit(&h.conn).unwrap(), Some(v2));
    assert_eq!(read_policy(&h).unwrap(), "applied = 2\n");
}

#[test]
fn an_invalid_object_in_history_never_blocks_attributing_another() {
    let h = Harness::new().unwrap();
    h.bind_super_admin().unwrap();
    h.bootstrap().unwrap();
    add_node_9(&h).unwrap();
    let mystery = format!("{HOST_DIR}/mystery.toml");
    h.write(&mystery, "[[mystery]]\nname = \"unknown-noun\"\n")
        .unwrap();
    h.signed_commit("signed node-9 next to an unregistered noun")
        .unwrap();
    let signed = h.sh(&["rev-parse", "HEAD"]).unwrap();
    std::fs::remove_file(h.work.join(&mystery)).unwrap();
    h.commit("unsigned removal of the unregistered noun", &[])
        .unwrap();
    let report = h.sync().unwrap();
    assert_eq!(report.outcome, RunOutcome::Applied, "{report:?}");
    let node = report
        .plan
        .changes
        .iter()
        .find(|c| c.key.name == "node-9")
        .unwrap();
    assert!(node.attributed);
    assert_eq!(node.introduced_by, signed);
}

fn prepared_node_9(h: &Harness) -> anyhow::Result<(String, pipeline::PreparedRun)> {
    add_node_9(h)?;
    h.commit("add node-9", &[])?;
    let git = h.git();
    let head = git.pull()?;
    let prepared = pipeline::prepare(&h.conn, &git, &request(&head, true))?;
    Ok((head, prepared))
}

#[test]
fn a_plan_never_finishes_once_the_repo_setting_is_gone() {
    let h = Harness::new().unwrap();
    h.bootstrap().unwrap();
    let (head, prepared) = prepared_node_9(&h).unwrap();
    settings::delete(config_source::repo::SETTING).unwrap();
    assert!(
        pipeline::finish(&h.conn, &prepared, &request(&head, true))
            .unwrap()
            .is_none()
    );
}

#[test]
fn a_plan_never_finishes_once_the_repo_url_moved() {
    let h = Harness::new().unwrap();
    h.bootstrap().unwrap();
    let (head, prepared) = prepared_node_9(&h).unwrap();
    let mut moved = h.repo.clone();
    moved.url = "https://git.example.net/ops/other.git".to_owned();
    config_source::repo::save(&moved).unwrap();
    assert!(
        pipeline::finish(&h.conn, &prepared, &request(&head, true))
            .unwrap()
            .is_none()
    );
}

#[test]
fn a_transient_failure_is_refused_once_it_repeats_to_the_cap() {
    let h = Harness::new().unwrap();
    let e = anyhow::Error::new(config_source::git::GitExhausted(
        "git fetch failed: killed by a signal".to_owned(),
    ));
    for _ in 1..pipeline::REFUSED_AFTER {
        sync::settle_failure(&h.conn, "c-signal", "test", &e).unwrap();
        assert!(!sync::settled(&h.conn, "c-signal").unwrap());
    }
    sync::settle_failure(&h.conn, "c-signal", "test", &e).unwrap();
    assert!(sync::settled(&h.conn, "c-signal").unwrap());
}

#[test]
fn a_proposal_commits_one_file_on_its_own_branch_and_leaves_main_alone() {
    let h = Harness::new().unwrap();
    let git = h.git();
    let head = git.pull().unwrap();
    let commit = git
        .commit_file(config_source::git::FileCommit {
            base: &head,
            path: "config/_fleet/rollout.toml",
            text: "proposed = true\n",
            message: "Set fleet updates to auto",
            author_name: "orca",
            author_email: "orca+node@orca.invalid",
        })
        .unwrap();
    git.push_branch(&commit, "orca/propose/p1").unwrap();
    assert!(git.push_branch(&commit, "main").is_err());
    let origin = h.dir.path().join("origin.git");
    assert_eq!(
        git_in(
            &h.env,
            &origin,
            &["rev-parse", "refs/heads/orca/propose/p1"]
        )
        .unwrap(),
        commit
    );
    assert_eq!(
        git_in(&h.env, &origin, &["rev-parse", "refs/heads/main"]).unwrap(),
        head
    );
    assert_eq!(
        git_in(
            &h.env,
            &origin,
            &["show", &format!("{commit}:config/_fleet/rollout.toml")]
        )
        .unwrap(),
        "proposed = true"
    );
    assert_eq!(
        git_in(
            &h.env,
            &origin,
            &["log", "-1", "--format=%an <%ae> %P", &commit]
        )
        .unwrap(),
        format!("orca <orca+node@orca.invalid> {head}")
    );
    let meta = git.commit(&commit).unwrap();
    assert_eq!(
        meta.signature,
        config_source::git::Signature::Unsigned,
        "orca never signs a proposal"
    );
}
