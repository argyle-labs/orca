use std::path::{Path, PathBuf};

use config_source::authority::{Approver, DeclaredNoun, RequiredAuthority};
use config_source::pipeline::{ChangeAction, RunOutcome, RunReport};
use config_source::repo::ConfigRepo;
use config_source::store::{self, PipelineStep};
use config_source::sync::{self, Sync};
use config_source::watcher::{self, WebhookDelivery, WebhookVerdict};
use rusqlite::Connection;

const LOCAL: &str = "01a2a5a3-c85b-72a6-b130-4f590c4463d9";
const HOST_DIR: &str = "config/01a2a5a3-c85b-72a6-b130-4f590c4463d9";
const SERVICES: &str = "config/01a2a5a3-c85b-72a6-b130-4f590c4463d9/services.toml";
const ELEVATED_EMAIL: &str = "user-1@example.net";

inventory::submit! {
    DeclaredNoun { noun: "cloud_instance", authority: RequiredAuthority::Billable }
}

struct Harness {
    _dir: tempfile::TempDir,
    work: PathBuf,
    repo: ConfigRepo,
    conn: Connection,
}

fn git(dir: &Path, args: &[&str]) -> anyhow::Result<String> {
    let out = config_source::git::command()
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

const SERVICE_SCHEMA: &str = r#"{
    "type": "object",
    "properties": {
        "name": { "type": "string" },
        "kind": { "enum": ["container", "vm"] },
        "address": { "type": "string" }
    },
    "required": ["name", "kind"]
}"#;

fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/mirror")
}

impl Harness {
    fn new() -> anyhow::Result<Self> {
        let dir = tempfile::tempdir()?;
        let origin = dir.path().join("origin.git");
        let work = dir.path().join("work");
        std::fs::create_dir_all(&origin)?;
        git(&origin, &["init", "--bare", "--quiet"])?;
        copy_tree(&fixture(), &work)?;
        git(&work, &["init", "--quiet"])?;
        git(&work, &["add", "-A"])?;
        git(
            &work,
            &["commit", "--quiet", "-m", "seed from the anonymized mirror"],
        )?;
        git(
            &work,
            &["remote", "add", "origin", &origin.display().to_string()],
        )?;
        git(&work, &["push", "--quiet", "origin", "main"])?;
        let repo = ConfigRepo {
            url: format!("file://{}", origin.display()),
            branch: "main".to_owned(),
            checkout: dir.path().join("checkout"),
            webhook_secret: None,
            poll_interval_secs: 300,
            allowed_signers: None,
            require_signed: true,
        };
        let conn = db::testing::test_conn()?;
        db::settings::set(&conn, db::config_store::LOCAL_SYSTEM_ID_SETTING, LOCAL)?;
        db::config_store::register_schema(&conn, "service", SERVICE_SCHEMA, &[])?;
        db::config_store::register_schema(&conn, "cloud_instance", r#"{"type":"object"}"#, &[])?;
        Ok(Self {
            _dir: dir,
            work,
            repo,
            conn,
        })
    }

    fn write(&self, rel: &str, content: &str) -> anyhow::Result<()> {
        let path = self.work.join(rel);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(path, content)?;
        Ok(())
    }

    fn merge(&self, branch: &str, author: &str, message: &str) -> anyhow::Result<()> {
        git(&self.work, &["checkout", "--quiet", "-b", branch])?;
        git(&self.work, &["add", "-A"])?;
        git(&self.work, &["commit", "--quiet", "-m", message])?;
        git(&self.work, &["checkout", "--quiet", "main"])?;
        let by = format!("user.email={author}");
        git(
            &self.work,
            &[
                "-c", &by, "merge", "--quiet", "--no-ff", "-m", message, branch,
            ],
        )?;
        git(&self.work, &["push", "--quiet", "origin", "main"])?;
        Ok(())
    }

    fn sync(&self, approver: Option<Approver>, dry_run: bool) -> anyhow::Result<RunReport> {
        let head = config_source::git::pull(&self.repo)?;
        sync::run_head(
            &self.conn,
            &self.repo,
            &head,
            Sync {
                actor: "test",
                approver,
                dry_run,
            },
        )
    }

    fn live(&self, name: &str) -> anyhow::Result<Option<db::config_store::ConfigRow>> {
        db::config_store::get_owned(&self.conn, LOCAL, "service", name)
    }
}

fn super_admin() -> Approver {
    Approver {
        user_id: "01a2a5a3-c85b-7b53-a8ab-0fecae61e105".to_owned(),
        username: "user-1".to_owned(),
        role: "super-admin".to_owned(),
    }
}

fn add_user(conn: &Connection, role: &str, email: &str) -> anyhow::Result<()> {
    let id = utils::id::new();
    identities::users::insert(
        conn,
        &identities::users::NewUser {
            id: &id,
            username: "user-1",
            password_hash: "!",
            role,
            now: "2026-12-23T00:00:00Z",
        },
    )?;
    identities::users::set_email(conn, &id, Some(email), "2026-12-23T00:00:00Z")?;
    Ok(())
}

#[test]
fn a_merge_is_planned_and_applied_with_its_source_recorded() {
    let h = Harness::new().unwrap();
    let first = h.sync(None, false).unwrap();
    assert_eq!(first.outcome, RunOutcome::Applied, "{first:?}");
    assert_eq!(first.plan.changes.len(), 2);
    assert_eq!(first.plan.other_systems, 1);
    let row = h.live("media-1").unwrap().expect("media-1 applied");
    assert_eq!(
        row.updated_by,
        format!("config.source@{}", first.plan.commit)
    );

    h.write(
        SERVICES,
        &std::fs::read_to_string(h.work.join(SERVICES))
            .unwrap()
            .replace("192.0.2.10", "192.0.2.20"),
    )
    .unwrap();
    h.merge("move-media-1", "user-0@example.net", "move media-1")
        .unwrap();
    let second = h.sync(None, false).unwrap();
    assert_eq!(second.outcome, RunOutcome::Applied, "{second:?}");
    assert_eq!(second.plan.changes.len(), 1);
    assert_eq!(second.plan.changes[0].action, ChangeAction::Update);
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
            PipelineStep::Plan
        ]
    );
    assert_eq!(
        store::applied_commit(&h.conn).unwrap(),
        Some(second.plan.commit)
    );
    assert_eq!(h.sync(None, true).unwrap().outcome, RunOutcome::UpToDate);
}

#[test]
fn an_invalid_merge_reports_every_problem_and_applies_nothing() {
    let h = Harness::new().unwrap();
    h.sync(None, false).unwrap();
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
"#,
    )
    .unwrap();
    h.merge("broken", "user-0@example.net", "broken change")
        .unwrap();
    let report = h.sync(None, false).unwrap();
    assert_eq!(report.outcome, RunOutcome::Rejected);
    let messages: Vec<&str> = report
        .plan
        .problems
        .iter()
        .map(|p| p.message.as_str())
        .collect();
    assert_eq!(messages.len(), 4, "{messages:?}");
    assert!(
        messages.iter().any(|m| m.contains("spaceship")),
        "{messages:?}"
    );
    assert!(
        messages.iter().any(|m| m.contains("not a UUIDv7")),
        "{messages:?}"
    );
    assert!(
        messages
            .iter()
            .any(|m| m.contains("missing a string `name`")),
        "{messages:?}"
    );
    assert!(
        messages.iter().any(|m| m.contains("declared twice")),
        "{messages:?}"
    );
    assert!(h.live("bad-kind").unwrap().is_none());
    assert!(h.live("old-id").unwrap().is_none());
    assert_ne!(
        store::applied_commit(&h.conn).unwrap(),
        Some(report.plan.commit)
    );
    assert_eq!(
        store::events(&h.conn, 1).unwrap()[0].step,
        PipelineStep::Reject
    );
}

#[test]
fn an_unauthorized_elevated_merge_is_held_until_an_approver_applies_it() {
    let h = Harness::new().unwrap();
    h.sync(None, false).unwrap();
    h.write(
        SERVICES,
        "[[service]]\nname = \"media-1\"\nkind = \"container\"\naddress = \"192.0.2.10\"\n",
    )
    .unwrap();
    h.merge("drop-dns", "user-0@example.net", "remove node-1-dns")
        .unwrap();
    let held = h.sync(None, false).unwrap();
    assert_eq!(held.outcome, RunOutcome::Held, "{held:?}");
    assert_eq!(held.plan.needs, Some(RequiredAuthority::Elevated));
    assert!(
        h.live("node-1-dns").unwrap().is_some(),
        "a held delete must not run"
    );
    let waiting = store::held(&h.conn).unwrap().expect("held plan");
    assert_eq!(waiting.plan.commit, held.plan.commit);

    let approved = h.sync(Some(super_admin()), false).unwrap();
    assert_eq!(approved.outcome, RunOutcome::Applied);
    assert!(h.live("node-1-dns").unwrap().is_none());
    assert!(store::held(&h.conn).unwrap().is_none());
    assert!(
        store::events(&h.conn, 1).unwrap()[0]
            .detail
            .contains("approved by user-1")
    );
}

#[test]
fn a_billable_change_applies_only_from_an_elevated_commit_identity() {
    let mut h = Harness::new().unwrap();
    add_user(&h.conn, "super-admin", ELEVATED_EMAIL).unwrap();
    h.sync(None, false).unwrap();
    h.write(
        &format!("{HOST_DIR}/cloud.toml"),
        "[[cloud_instance]]\nname = \"node-9\"\nsize = \"small\"\n",
    )
    .unwrap();
    h.merge("cloud", ELEVATED_EMAIL, "add node-9").unwrap();
    let signed_only = h.sync(None, false).unwrap();
    assert_eq!(
        signed_only.outcome,
        RunOutcome::Held,
        "unsigned commits do not carry authority"
    );
    assert_eq!(signed_only.plan.needs, Some(RequiredAuthority::Billable));
    assert!(signed_only.identity.user.is_none());

    h.repo.require_signed = false;
    let trusted = h.sync(None, false).unwrap();
    assert_eq!(trusted.outcome, RunOutcome::Applied, "{trusted:?}");
    assert_eq!(trusted.identity.authorizes, RequiredAuthority::Billable);
    assert_eq!(trusted.identity.user.unwrap().role, "super-admin");
}

#[test]
fn secret_values_are_never_accepted_from_git() {
    let h = Harness::new().unwrap();
    h.write(
        &format!("{HOST_DIR}/leaky.toml"),
        "[[service]]\nname = \"leaky\"\nkind = \"vm\"\npassword = \"hunter2-plaintext\"\nwebhook = \"https://hooks.slack.com/services/T000/B000/XXXX\"\n",
    )
    .unwrap();
    h.merge("leak", "user-0@example.net", "leak a secret")
        .unwrap();
    let report = h.sync(None, false).unwrap();
    assert_eq!(report.outcome, RunOutcome::Rejected);
    let secret_problems = report
        .plan
        .problems
        .iter()
        .filter(|p| p.message.contains("secret value"))
        .count();
    assert_eq!(secret_problems, 2, "{:?}", report.plan.problems);
    assert!(h.live("leaky").unwrap().is_none());
    assert!(
        h.live("node-1-dns").unwrap().is_none(),
        "nothing in a rejected commit applies"
    );
}

const fn delivery<'a>(signature: &'a str, body: &'a [u8]) -> WebhookDelivery<'a> {
    WebhookDelivery {
        signature: Some(signature),
        event: Some("push"),
        body,
    }
}

fn sign(key: &str, body: &[u8]) -> String {
    utils::hash::hex_encode(&utils::hash::hmac_sha256(key.as_bytes(), body))
}

#[test]
fn the_push_webhook_verifies_its_signature_before_nudging_the_watcher() {
    let mut h = Harness::new().unwrap();
    let body = br#"{"ref":"refs/heads/main","after":"0000000000000000000000000000000000000001"}"#;
    config_source::repo::save(&h.conn, &h.repo).unwrap();
    assert!(matches!(
        watcher::receive(&h.conn, delivery("x", body)).unwrap(),
        WebhookVerdict::Refused(_)
    ));

    secrets::upsert(&h.conn, "config-repo.webhook", "inline", "", None).unwrap();
    secrets::write_inline_value(&h.conn, "config-repo.webhook", "doc-key-1").unwrap();
    h.repo.webhook_secret = Some(utils::secret::SecretRef::parse("config-repo.webhook").unwrap());
    config_source::repo::save(&h.conn, &h.repo).unwrap();

    assert!(matches!(
        watcher::receive(&h.conn, delivery(&sign("wrong-key", body), body)).unwrap(),
        WebhookVerdict::Refused(_)
    ));
    let other =
        br#"{"ref":"refs/heads/feature","after":"0000000000000000000000000000000000000002"}"#;
    assert!(matches!(
        watcher::receive(&h.conn, delivery(&sign("doc-key-1", other), other)).unwrap(),
        WebhookVerdict::Ignored(_)
    ));
    let gitea = sign("doc-key-1", body);
    assert_eq!(
        watcher::receive(&h.conn, delivery(&gitea, body)).unwrap(),
        WebhookVerdict::Accepted
    );
    let github = format!("sha256={gitea}");
    assert_eq!(
        watcher::receive(&h.conn, delivery(&github, body)).unwrap(),
        WebhookVerdict::Accepted
    );
    let events = store::events(&h.conn, 10).unwrap();
    assert_eq!(events.len(), 2);
    assert!(
        events
            .iter()
            .all(|e| e.step == PipelineStep::Webhook && e.actor == "webhook")
    );
}

#[test]
fn the_native_format_writes_what_it_reads() {
    use contract::config_format::ConfigFileFormat;
    let format = config_source::native_toml::NativeToml;
    let path = Path::new(SERVICES);
    let source = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/mirror")
            .join(SERVICES),
    )
    .unwrap();
    let read = format.read(path, &source);
    assert!(read.problems.is_empty(), "{:?}", read.problems);
    let written = format.write(path, &read.objects).unwrap();
    assert_eq!(format.read(path, &written), read);
    assert!(format.claims(path));
    assert!(!format.claims(Path::new("config/_fleet/rollout.toml")));
    assert!(!format.claims(Path::new("README.md")));
}
