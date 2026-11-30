use anyhow::{Result, bail};
use contract::BoxFuture;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub const SSH_DIR_MODE: &str = "0700";
pub const AUTHORIZED_KEYS_MODE: &str = "0600";
pub const MAX_AUTHORIZED_KEYS_BYTES: usize = 1024 * 1024;

const KEY_TYPES: &[&str] = &[
    "ssh-ed25519",
    "ssh-rsa",
    "ecdsa-sha2-nistp256",
    "ecdsa-sha2-nistp384",
    "ecdsa-sha2-nistp521",
    "sk-ssh-ed25519@openssh.com",
    "sk-ecdsa-sha2-nistp256@openssh.com",
];

#[derive(Debug, Clone, Default)]
pub struct RunOut {
    pub exit_code: Option<i64>,
    pub stdout: String,
    pub stderr: String,
}

impl RunOut {
    fn ok(&self) -> bool {
        self.exit_code == Some(0)
    }
}

pub trait KeyTarget: Send + Sync {
    fn run(&self, argv: Vec<String>, input: Option<Vec<u8>>) -> BoxFuture<'_, Result<RunOut>>;
    fn max_input(&self) -> Option<usize> {
        None
    }
}

pub const STDIN_TO_FILE: &str = "cat > \"$1\"";
pub const STDIN_APPEND_TO_FILE: &str = "cat >> \"$1\"";

pub fn chunks(contents: &[u8], max: Option<usize>) -> Vec<&[u8]> {
    let Some(max) = max.filter(|m| *m >= 4) else {
        return vec![contents];
    };
    let mut out = Vec::new();
    let mut rest = contents;
    loop {
        if rest.len() <= max {
            out.push(rest);
            return out;
        }
        let mut end = max;
        while end > 0 && (rest[end] & 0xC0) == 0x80 {
            end -= 1;
        }
        if end == 0 {
            end = max;
        }
        out.push(&rest[..end]);
        rest = &rest[end..];
    }
}
const EXEC_ARGS: &str = "exec \"$@\"";

pub struct AsUser<'a> {
    pub inner: &'a dyn KeyTarget,
    pub user: String,
}

pub fn su_argv(user: &str, argv: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = ["su", "-s", "/bin/sh", "-c", EXEC_ARGS, "--", user, "sh"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    out.extend(argv);
    out
}

impl KeyTarget for AsUser<'_> {
    fn run(&self, argv: Vec<String>, input: Option<Vec<u8>>) -> BoxFuture<'_, Result<RunOut>> {
        self.inner.run(su_argv(&self.user, argv), input)
    }
    fn max_input(&self) -> Option<usize> {
        self.inner.max_input()
    }
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AuthorizeOutcome {
    pub user: String,
    pub path: String,
    pub added: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PasswdEntry {
    pub uid: u32,
    pub gid: u32,
    pub home: String,
}

pub fn validate_public_key(key: &str) -> Result<String> {
    let key = key.trim();
    if key.is_empty() {
        bail!("public key is empty");
    }
    if key.chars().any(|c| c.is_control()) {
        bail!("public key must be a single line with no control characters");
    }
    let mut fields = key.split_whitespace();
    let kind = fields.next().unwrap_or_default();
    if !KEY_TYPES.contains(&kind) {
        bail!(
            "public key type '{kind}' is not one of {}",
            KEY_TYPES.join(", ")
        );
    }
    let blob = fields.next().unwrap_or_default();
    if blob.len() < 16
        || !blob
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'='))
    {
        bail!("public key body is not base64");
    }
    Ok(key.to_string())
}

pub fn validate_user(user: &str) -> Result<()> {
    let ok = !user.is_empty()
        && user.len() <= 32
        && !user.starts_with('-')
        && user
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'));
    if !ok {
        bail!("'{user}' is not a valid user name");
    }
    Ok(())
}

pub fn validate_owner(owner: &str) -> Result<()> {
    let ok = !owner.is_empty()
        && owner.split(':').count() <= 2
        && owner.split(':').all(|part| {
            !part.starts_with('-')
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
        });
    if !ok {
        bail!("'{owner}' is not a valid owner (user or user:group)");
    }
    Ok(())
}

fn key_identity(line: &str) -> Option<(&str, &str)> {
    let mut fields = line.split_whitespace();
    while let Some(f) = fields.next() {
        if KEY_TYPES.contains(&f) {
            return fields.next().map(|blob| (f, blob));
        }
    }
    None
}

pub fn merge(existing: &str, key: &str) -> Option<String> {
    let want = key_identity(key);
    let present = existing
        .lines()
        .any(|line| match (want, key_identity(line)) {
            (Some(w), Some(have)) => w == have,
            _ => line.trim() == key.trim(),
        });
    if present {
        return None;
    }
    let mut out = existing.to_string();
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    out.push_str(key.trim());
    out.push('\n');
    Some(out)
}

pub fn lookup_passwd(passwd: &str, user: &str) -> Option<PasswdEntry> {
    passwd.lines().find_map(|line| {
        let f: Vec<&str> = line.split(':').collect();
        if f.len() < 7 || f[0] != user {
            return None;
        }
        Some(PasswdEntry {
            uid: f[2].parse().ok()?,
            gid: f[3].parse().ok()?,
            home: f[5].to_string(),
        })
    })
}

fn argv(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|s| s.to_string()).collect()
}

async fn run_ok(target: &dyn KeyTarget, parts: &[&str]) -> Result<RunOut> {
    run_ok_input(target, parts, None).await
}

async fn run_ok_input(
    target: &dyn KeyTarget,
    parts: &[&str],
    input: Option<Vec<u8>>,
) -> Result<RunOut> {
    let out = target.run(argv(parts), input).await?;
    if !out.ok() {
        bail!(
            "`{}` exited {:?}: {}",
            parts.join(" "),
            out.exit_code,
            out.stderr.trim()
        );
    }
    Ok(out)
}

pub async fn file_type(target: &dyn KeyTarget, path: &str) -> Result<Option<String>> {
    let out = target
        .run(argv(&["stat", "-c", "%F", "--", path]), None)
        .await?;
    Ok(out.ok().then(|| out.stdout.trim().to_string()))
}

const HAS_GETFACL: &str = "command -v getfacl";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AclProbe {
    Getfacl,
    GnuLs,
}

async fn acl_probe(target: &dyn KeyTarget) -> Result<AclProbe> {
    if target
        .run(argv(&["sh", "-c", HAS_GETFACL]), None)
        .await?
        .ok()
    {
        return Ok(AclProbe::Getfacl);
    }
    let ls = target.run(argv(&["ls", "--version"]), None).await?;
    if ls.ok() && ls.stdout.contains("GNU coreutils") {
        return Ok(AclProbe::GnuLs);
    }
    bail!(
        "cannot inspect ACLs in the guest (no getfacl or GNU ls); install the acl package to allow root writes"
    )
}

pub fn acl_grants_non_root_write(getfacl: &str) -> Option<String> {
    getfacl.lines().find_map(|line| {
        let entry = line.trim();
        let entry = entry.strip_prefix("default:").unwrap_or(entry);
        let mut f = entry.splitn(3, ':');
        let (kind, name, perm) = (f.next()?, f.next()?, f.next()?);
        let perm = perm.split_whitespace().next().unwrap_or_default();
        let named = match kind {
            "user" => !name.is_empty() && name != "root" && name != "0",
            "group" => !name.is_empty(),
            _ => false,
        };
        (named && perm.contains('w')).then(|| line.trim().to_string())
    })
}

async fn acl_unsafe(target: &dyn KeyTarget, probe: AclProbe, c: &str) -> Result<Option<String>> {
    match probe {
        AclProbe::Getfacl => {
            let out = run_ok(target, &["getfacl", "-c", "--", c]).await?;
            Ok(acl_grants_non_root_write(&out.stdout).map(|e| format!("'{c}' (ACL {e})")))
        }
        AclProbe::GnuLs => {
            let out = run_ok(target, &["ls", "-ld", "--", c]).await?;
            let mode = out.stdout.split_whitespace().next().unwrap_or_default();
            Ok(mode
                .ends_with('+')
                .then(|| format!("'{c}' (ACL present, mode {mode}; getfacl unavailable)")))
        }
    }
}

const EXISTS: &str = "test -e \"$1\" || test -L \"$1\"";

pub async fn first_unsafe_component(
    target: &dyn KeyTarget,
    dir: &str,
    allow_missing: bool,
) -> Result<Option<String>> {
    let probe = acl_probe(target).await?;
    let mut components = vec!["/".to_string()];
    components.extend(dir_chain(dir));
    for c in components {
        let out = target
            .run(argv(&["stat", "-c", "%u %a", "--", &c]), None)
            .await?;
        if !out.ok() {
            let exists = target
                .run(argv(&["sh", "-c", EXISTS, "sh", &c]), None)
                .await?;
            return match exists.exit_code {
                Some(1) if allow_missing => Ok(None),
                Some(1) => Ok(Some(format!("'{c}' does not exist and"))),
                _ => Ok(Some(format!(
                    "'{c}' could not be inspected ({}) and",
                    out.stderr.trim()
                ))),
            };
        }
        let stat = out.stdout.trim().to_string();
        let parsed = stat
            .split_once(' ')
            .and_then(|(u, m)| Some((u.parse::<u32>().ok()?, u32::from_str_radix(m, 8).ok()?)));
        match parsed {
            Some((0, mode)) if mode & 0o022 == 0 => {}
            _ => return Ok(Some(format!("'{c}' (uid/mode {stat})"))),
        }
        if let Some(why) = acl_unsafe(target, probe, &c).await? {
            return Ok(Some(why));
        }
    }
    Ok(None)
}

pub async fn require_root_safe(
    target: &dyn KeyTarget,
    dir: &str,
    allow_missing: bool,
) -> Result<()> {
    if let Some(c) = first_unsafe_component(target, dir, allow_missing).await? {
        if c.ends_with(" and") {
            bail!("{c} cannot be proven root-only; refusing a root write through it");
        }
        bail!("{c} is writable by a non-root principal; refusing a root write through it");
    }
    Ok(())
}

pub async fn write_file(
    target: &dyn KeyTarget,
    contents: &[u8],
    path: &str,
    mode: Option<&str>,
    owner: Option<&str>,
) -> Result<()> {
    if let Some(mode) = mode {
        crate::lxc_exec::validate_mode(mode).map_err(anyhow::Error::msg)?;
    }
    if let Some(owner) = owner {
        validate_owner(owner)?;
    }
    let parent = match path.rsplit_once('/') {
        Some(("", _)) | None => "",
        Some((parent, _)) => parent,
    };
    let template = format!("{parent}/.orca-push.XXXXXX");
    let tmp = run_ok(target, &["mktemp", "--", &template]).await?.stdout;
    let tmp = tmp.trim().to_string();
    let prefix = &template[..template.len() - "XXXXXX".len()];
    if !tmp.starts_with(prefix) || tmp[prefix.len()..].contains(['/', '\n']) {
        bail!("mktemp returned an unexpected path '{tmp}'");
    }
    let written = finish_write(target, contents, &tmp, path, mode, owner).await;
    if written.is_err()
        && let Err(e) = run_ok(target, &["rm", "-f", "--", &tmp]).await
    {
        tracing::warn!(path = %tmp, error = %e, "remove staged guest write");
    }
    written
}

async fn finish_write(
    target: &dyn KeyTarget,
    contents: &[u8],
    tmp: &str,
    path: &str,
    mode: Option<&str>,
    owner: Option<&str>,
) -> Result<()> {
    for (i, chunk) in chunks(contents, target.max_input()).into_iter().enumerate() {
        let script = if i == 0 {
            STDIN_TO_FILE
        } else {
            STDIN_APPEND_TO_FILE
        };
        run_ok_input(
            target,
            &["sh", "-c", script, "sh", tmp],
            Some(chunk.to_vec()),
        )
        .await?;
    }
    if let Some(mode) = mode {
        run_ok(target, &["chmod", mode.trim(), "--", tmp]).await?;
    }
    if let Some(owner) = owner {
        run_ok(target, &["chown", "-h", owner, "--", tmp]).await?;
    }
    run_ok(target, &["mv", "-f", "--", tmp, path]).await?;
    Ok(())
}

pub fn dir_chain(dir: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    for seg in dir.split('/').filter(|s| !s.is_empty() && *s != ".") {
        cur.push('/');
        cur.push_str(seg);
        out.push(cur.clone());
    }
    out
}

pub async fn ensure_dir_chain(
    target: &dyn KeyTarget,
    dir: &str,
    mode: &str,
    owner: Option<&str>,
    allow: &(dyn Fn(&str) -> Result<()> + Sync),
) -> Result<Vec<String>> {
    if dir.split('/').any(|s| s == "..") {
        bail!("directory '{dir}' contains a '..' component");
    }
    if let Some(owner) = owner {
        validate_owner(owner)?;
    }
    let mut created = Vec::new();
    for component in dir_chain(dir) {
        match file_type(target, &component).await?.as_deref() {
            Some("directory") => continue,
            Some(other) => bail!("'{component}' is a {other}, not a directory; refusing"),
            None => {}
        }
        allow(&component)?;
        run_ok(target, &["mkdir", "-m", mode, "--", &component]).await?;
        created.push(component);
    }
    Ok(created)
}

/// Hands created directories to `owner` only after the root write into them is
/// done; owning them earlier would let that user swap the staged temp file.
pub async fn chown_created(
    target: &dyn KeyTarget,
    created: &[String],
    owner: Option<&str>,
) -> Result<()> {
    let Some(owner) = owner else {
        return Ok(());
    };
    validate_owner(owner)?;
    for component in created {
        run_ok(target, &["chown", "-h", owner, "--", component]).await?;
    }
    Ok(())
}

pub async fn authorize(target: &dyn KeyTarget, user: &str, key: &str) -> Result<AuthorizeOutcome> {
    validate_user(user)?;
    let key = validate_public_key(key)?;
    let passwd = run_ok(target, &["cat", "/etc/passwd"]).await?.stdout;
    let Some(entry) = lookup_passwd(&passwd, user) else {
        bail!("user '{user}' does not exist in the guest");
    };
    if !entry.home.starts_with('/') || entry.home.split('/').any(|s| s == "..") {
        bail!(
            "home directory '{}' of '{user}' is not a clean absolute path",
            entry.home
        );
    }
    let home = entry.home.trim_end_matches('/');
    let ssh_dir = format!("{home}/.ssh");
    let path = format!("{ssh_dir}/authorized_keys");
    let as_user;
    let (target, owner) = if entry.uid == 0 {
        require_root_safe(target, home, false).await?;
        require_root_safe(target, &ssh_dir, true).await?;
        (target, Some(format!("{}:{}", entry.uid, entry.gid)))
    } else {
        as_user = AsUser {
            inner: target,
            user: user.to_string(),
        };
        (&as_user as &dyn KeyTarget, None)
    };
    let owner = owner.as_deref();

    match file_type(target, &ssh_dir).await?.as_deref() {
        None => {
            run_ok(target, &["mkdir", "-m", SSH_DIR_MODE, "--", &ssh_dir]).await?;
        }
        Some("directory") => {
            run_ok(target, &["chmod", SSH_DIR_MODE, "--", &ssh_dir]).await?;
        }
        Some(other) => bail!("'{ssh_dir}' is a {other}, not a directory; refusing"),
    }
    if let Some(owner) = owner {
        run_ok(target, &["chown", "-h", owner, "--", &ssh_dir]).await?;
    }

    let existing = match file_type(target, &path).await?.as_deref() {
        None => String::new(),
        Some(t) if t.starts_with("regular") => {
            let size = run_ok(target, &["stat", "-c", "%s", "--", &path]).await?;
            let size: u64 = size.stdout.trim().parse().unwrap_or(u64::MAX);
            if size > MAX_AUTHORIZED_KEYS_BYTES as u64 {
                bail!("'{path}' exceeds {MAX_AUTHORIZED_KEYS_BYTES} bytes; refusing to rewrite it");
            }
            run_ok(target, &["cat", "--", &path]).await?.stdout
        }
        Some(other) => bail!("'{path}' is a {other}, not a regular file; refusing"),
    };

    let added = match merge(&existing, &key) {
        Some(merged) => {
            write_file(
                target,
                merged.as_bytes(),
                &path,
                Some(AUTHORIZED_KEYS_MODE),
                owner,
            )
            .await?;
            true
        }
        None => {
            run_ok(target, &["chmod", AUTHORIZED_KEYS_MODE, "--", &path]).await?;
            if let Some(owner) = owner {
                run_ok(target, &["chown", "-h", owner, "--", &path]).await?;
            }
            false
        }
    };
    Ok(AuthorizeOutcome {
        user: user.to_string(),
        path,
        added,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::sync::Mutex;

    const KEY: &str =
        "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOrcaTestKeyOnlyForUnitTests operator@example";
    const OTHER: &str =
        "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOtherKeyThatMustSurviveTheMerge other@example";
    const PASSWD: &str = "root:x:0:0:root:/root:/bin/ash\nsvc:x:1000:1001::/home/svc:/bin/sh\n";

    type Entry = (String, String, String);

    #[derive(Default)]
    struct Fake {
        dirs: Mutex<BTreeMap<String, (String, u32)>>,
        files: Mutex<BTreeMap<String, Entry>>,
        links: Mutex<Vec<String>>,
        passwd: Option<String>,
        ran: Mutex<Vec<String>>,
        acls: Mutex<BTreeMap<String, String>>,
        no_getfacl: bool,
        stat_fails: Vec<&'static str>,
        gnu_ls: bool,
        max_input: Option<usize>,
        inputs: Mutex<Vec<Vec<u8>>>,
    }

    impl Fake {
        fn with_passwd(mut self, passwd: &str) -> Self {
            self.passwd = Some(passwd.into());
            self
        }
        fn with_link(self, path: &str) -> Self {
            self.links.lock().unwrap().push(path.into());
            self
        }
        fn with_file(self, path: &str, body: &str) -> Self {
            self.files
                .lock()
                .unwrap()
                .insert(path.into(), (body.into(), "0644".into(), "0:0".into()));
            self
        }
        fn with_dir(self, path: &str) -> Self {
            self.with_owned_dir(path, "0755", 0)
        }
        fn with_owned_dir(self, path: &str, mode: &str, uid: u32) -> Self {
            self.dirs
                .lock()
                .unwrap()
                .insert(path.into(), (mode.into(), uid));
            self
        }
        fn with_acl(self, path: &str, acl: &str) -> Self {
            self.acls.lock().unwrap().insert(path.into(), acl.into());
            self
        }
        fn ran(&self) -> Vec<String> {
            self.ran.lock().unwrap().clone()
        }
    }

    fn unwrap_su(argv: &[String]) -> (Option<String>, Vec<String>) {
        let prefix = su_argv("", Vec::new());
        if argv.len() > prefix.len() && argv[0] == "su" {
            return (Some(argv[6].clone()), argv[prefix.len()..].to_vec());
        }
        (None, argv.to_vec())
    }

    impl KeyTarget for Fake {
        fn run(&self, argv: Vec<String>, input: Option<Vec<u8>>) -> BoxFuture<'_, Result<RunOut>> {
            let (user, argv) = unwrap_su(&argv);
            let label = match &user {
                Some(u) => format!("as {u}: {}", argv.join(" ")),
                None => argv.join(" "),
            };
            self.ran.lock().unwrap().push(label);
            let creator = user
                .as_ref()
                .map_or("0:0".to_string(), |u| format!("as:{u}"));
            let ok = |stdout: &str| RunOut {
                exit_code: Some(0),
                stdout: stdout.into(),
                ..Default::default()
            };
            let fail = RunOut {
                exit_code: Some(1),
                ..Default::default()
            };
            let mut dirs = self.dirs.lock().unwrap();
            let mut files = self.files.lock().unwrap();
            let links = self.links.lock().unwrap();
            let a: Vec<&str> = argv.iter().map(String::as_str).collect();
            if let Some(bytes) = &input {
                self.inputs.lock().unwrap().push(bytes.clone());
            }
            let out = match a.as_slice() {
                ["sh", "-c", HAS_GETFACL] => {
                    if self.no_getfacl {
                        fail
                    } else {
                        ok("/usr/bin/getfacl\n")
                    }
                }
                ["ls", "--version"] if self.gnu_ls => ok("ls (GNU coreutils) 9.7\n"),
                ["ls", "-ld", "--", p] => {
                    let plus = if self.acls.lock().unwrap().contains_key(*p) {
                        "+"
                    } else {
                        ""
                    };
                    ok(&format!(
                        "drwxr-xr-x{plus} 2 root root 4096 Jan 1 00:00 {p}\n"
                    ))
                }
                ["getfacl", "-c", "--", p] => ok(&format!(
                    "user::rwx\ngroup::r-x\nother::r-x\n{}",
                    self.acls
                        .lock()
                        .unwrap()
                        .get(*p)
                        .cloned()
                        .unwrap_or_default()
                )),
                ["sh", "-c", script, "sh", p] if *script == STDIN_APPEND_TO_FILE => {
                    match (files.get_mut(*p), &input) {
                        (Some(f), Some(bytes)) => {
                            f.0.push_str(std::str::from_utf8(bytes).unwrap());
                            ok("")
                        }
                        _ => fail,
                    }
                }
                ["cat", "/etc/passwd"] => ok(self.passwd.as_deref().unwrap_or(PASSWD)),
                ["stat", "-c", "%s", "--", p] => match files.get(*p) {
                    Some(f) => ok(&f.0.len().to_string()),
                    None => fail,
                },
                ["stat", "-c", "%u %a", "--", p] if self.stat_fails.iter().any(|f| f == p) => fail,
                ["sh", "-c", script, "sh", p] if *script == EXISTS => {
                    if links.iter().any(|l| l == p)
                        || dirs.contains_key(*p)
                        || files.contains_key(*p)
                        || ["/", "/root"].contains(p)
                    {
                        ok("")
                    } else {
                        fail
                    }
                }
                ["stat", "-c", "%u %a", "--", p] => {
                    if links.iter().any(|l| l == p) {
                        ok("0 777\n")
                    } else if let Some((m, uid)) = dirs.get(*p) {
                        ok(&format!("{uid} {}\n", m.trim_start_matches('0')))
                    } else if *p == "/" || *p == "/root" {
                        ok("0 755\n")
                    } else {
                        fail
                    }
                }
                ["stat", "-c", "%F", "--", p] => {
                    if links.iter().any(|l| l == p) {
                        ok("symbolic link\n")
                    } else if dirs.contains_key(*p) {
                        ok("directory\n")
                    } else if files.contains_key(*p) {
                        ok("regular file\n")
                    } else {
                        fail
                    }
                }
                ["mkdir", "-m", m, "--", p] => {
                    dirs.insert(p.to_string(), (m.to_string(), 0));
                    ok("")
                }
                ["mktemp", "--", t] => {
                    let tmp = t.replace("XXXXXX", "a1B2c3");
                    files.insert(tmp.clone(), (String::new(), "0600".into(), creator));
                    ok(&format!("{tmp}\n"))
                }
                ["sh", "-c", script, "sh", p] if *script == STDIN_TO_FILE => {
                    match (files.get_mut(*p), input) {
                        (Some(f), Some(bytes)) => {
                            f.0 = String::from_utf8(bytes).unwrap();
                            ok("")
                        }
                        _ => fail,
                    }
                }
                ["mv", "-f", "--", from, to] => match files.remove(*from) {
                    Some(f) => {
                        files.insert(to.to_string(), f);
                        ok("")
                    }
                    None => fail,
                },
                ["rm", "-f", "--", p] => {
                    files.remove(*p);
                    ok("")
                }
                ["chmod", m, "--", p] => {
                    if let Some(d) = dirs.get_mut(*p) {
                        d.0 = m.to_string();
                    }
                    if let Some(f) = files.get_mut(*p) {
                        f.1 = m.to_string();
                    }
                    ok("")
                }
                ["chown", "-h", o, "--", p] => {
                    if let Some(f) = files.get_mut(*p) {
                        f.2 = o.to_string();
                    }
                    ok("")
                }
                ["cat", "--", p] => match files.get(*p) {
                    Some(f) => ok(&f.0),
                    None => fail,
                },
                _ => fail,
            };
            Box::pin(async move { Ok(out) })
        }

        fn max_input(&self) -> Option<usize> {
            self.max_input
        }
    }

    #[tokio::test]
    async fn root_only_guest_with_no_ssh_dir_gets_one() {
        let t = Fake::default();
        let out = authorize(&t, "root", KEY).await.unwrap();
        assert!(out.added);
        assert_eq!(out.path, "/root/.ssh/authorized_keys");
        assert_eq!(t.dirs.lock().unwrap()["/root/.ssh"].0, "0700");
        let f = t.files.lock().unwrap()["/root/.ssh/authorized_keys"].clone();
        assert_eq!(f, (format!("{KEY}\n"), "0600".into(), "0:0".into()));
        let ran = t.ran();
        assert!(ran.contains(&"chown -h 0:0 -- /root/.ssh".to_string()));
        assert!(
            ran.iter().all(|c| !c.starts_with("as ")),
            "root runs as root"
        );
    }

    #[tokio::test]
    async fn existing_keys_are_kept_and_the_new_one_appended() {
        let t = Fake::default()
            .with_owned_dir("/home/svc", "0755", 1000)
            .with_owned_dir("/home/svc/.ssh", "0755", 1000)
            .with_file("/home/svc/.ssh/authorized_keys", OTHER);
        let out = authorize(&t, "svc", KEY).await.unwrap();
        assert!(out.added);
        let f = t.files.lock().unwrap()["/home/svc/.ssh/authorized_keys"].clone();
        assert_eq!(f.0, format!("{OTHER}\n{KEY}\n"));
        assert_eq!(f.1, "0600");
        assert_eq!(t.dirs.lock().unwrap()["/home/svc/.ssh"].0, "0700");
    }

    #[tokio::test]
    async fn a_non_root_user_is_authorized_entirely_as_that_user_so_a_swapped_symlink_gains_nothing()
     {
        let t = Fake::default()
            .with_owned_dir("/home/svc", "0755", 1000)
            .with_owned_dir("/home/svc/.ssh", "0700", 1000);
        let out = authorize(&t, "svc", KEY).await.unwrap();
        assert!(out.added);
        let ran = t.ran();
        assert_eq!(ran[0], "cat /etc/passwd");
        for cmd in &ran[1..] {
            assert!(cmd.starts_with("as svc: "), "ran as root: {cmd}");
        }
        assert!(ran.iter().all(|c| !c.contains("chown")), "{ran:?}");
        let f = t.files.lock().unwrap()["/home/svc/.ssh/authorized_keys"].clone();
        assert_eq!(f, (format!("{KEY}\n"), "0600".into(), "as:svc".into()));
    }

    #[tokio::test]
    async fn a_root_write_through_a_user_owned_or_writable_dir_is_refused() {
        for (dir, mode, uid) in [
            ("/srv", "0755", 1000),
            ("/srv", "0775", 0),
            ("/srv", "0757", 0),
            ("/srv", "1777", 0),
        ] {
            let t = Fake::default().with_owned_dir(dir, mode, uid);
            let err = require_root_safe(&t, "/srv/app", true).await.unwrap_err();
            assert!(
                err.to_string().contains("refusing a root write"),
                "{mode} {uid}: {err}"
            );
        }
        let t = Fake::default().with_link("/srv");
        assert!(require_root_safe(&t, "/srv/app", true).await.is_err());
        let t = Fake::default().with_dir("/srv");
        require_root_safe(&t, "/srv/app", true).await.unwrap();
    }

    #[tokio::test]
    async fn an_acl_granting_a_non_root_principal_write_is_unsafe() {
        for acl in [
            "user:bob:rwx\nmask::r-x\n",
            "group:dev:-w-\n",
            "default:user:bob:rw-\n",
            "user:1000:rw-\t#effective:r--\n",
        ] {
            let t = Fake::default().with_dir("/srv").with_acl("/srv", acl);
            let err = require_root_safe(&t, "/srv/app", true).await.unwrap_err();
            assert!(err.to_string().contains("ACL"), "{acl}: {err}");
        }
        for acl in [
            "user:bob:r-x\n",
            "user:root:rwx\nuser:0:rw-\n",
            "mask::rwx\n",
        ] {
            let t = Fake::default().with_dir("/srv").with_acl("/srv", acl);
            require_root_safe(&t, "/srv/app", true).await.unwrap();
        }
    }

    #[tokio::test]
    async fn a_named_root_group_with_write_is_unsafe_like_the_group_write_bit() {
        let t = Fake::default()
            .with_dir("/srv")
            .with_acl("/srv", "group:root:rwx\n");
        let err = require_root_safe(&t, "/srv/app", true).await.unwrap_err();
        assert!(err.to_string().contains("group:root:rwx"), "{err}");
        let t = Fake::default().with_owned_dir("/srv", "0775", 0);
        assert!(require_root_safe(&t, "/srv/app", true).await.is_err());
    }

    #[tokio::test]
    async fn a_component_that_cannot_be_statted_is_refused_not_skipped() {
        let t = Fake {
            stat_fails: vec!["/srv"],
            ..Default::default()
        }
        .with_dir("/srv");
        let err = require_root_safe(&t, "/srv/app", true).await.unwrap_err();
        assert!(err.to_string().contains("could not be inspected"), "{err}");
    }

    #[tokio::test]
    async fn a_missing_component_ends_the_walk_only_when_it_will_be_created() {
        let t = Fake::default().with_dir("/srv");
        require_root_safe(&t, "/srv/new/app", true).await.unwrap();
        let err = require_root_safe(&t, "/srv/new/app", false)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("does not exist"), "{err}");
    }

    #[tokio::test]
    async fn without_getfacl_gnu_ls_plus_marks_an_acl_unsafe() {
        let t = Fake {
            no_getfacl: true,
            gnu_ls: true,
            ..Default::default()
        }
        .with_dir("/srv")
        .with_acl("/srv", "user:bob:rwx\n");
        let err = require_root_safe(&t, "/srv/app", true).await.unwrap_err();
        assert!(err.to_string().contains("ACL present"), "{err}");
    }

    #[tokio::test]
    async fn without_any_acl_tooling_a_root_write_fails_closed() {
        let t = Fake {
            no_getfacl: true,
            ..Default::default()
        }
        .with_dir("/srv");
        let err = require_root_safe(&t, "/srv/app", true).await.unwrap_err();
        assert!(err.to_string().contains("cannot inspect ACLs"), "{err}");
    }

    #[tokio::test]
    async fn a_payload_over_the_input_cap_is_appended_in_chunks_to_the_temp() {
        let t = Fake {
            max_input: Some(8),
            ..Default::default()
        }
        .with_dir("/srv");
        let body = "0123456789abcdefé-tail";
        write_file(&t, body.as_bytes(), "/srv/app.conf", Some("0640"), None)
            .await
            .unwrap();
        assert_eq!(t.files.lock().unwrap()["/srv/app.conf"].0, body);
        let inputs = t.inputs.lock().unwrap().clone();
        assert!(inputs.len() > 1);
        assert!(
            inputs
                .iter()
                .all(|c| c.len() <= 8 && std::str::from_utf8(c).is_ok())
        );
        let ran = t.ran();
        assert_eq!(ran.iter().filter(|c| c.contains(STDIN_TO_FILE)).count(), 1);
        assert!(ran.iter().any(|c| c.contains(STDIN_APPEND_TO_FILE)));
        assert!(ran.last().unwrap().starts_with("mv -f -- /srv/.orca-push."));
    }

    #[test]
    fn chunks_respect_char_boundaries_and_cover_everything() {
        let s = "aé€😀b".repeat(5);
        for max in [4, 5, 7, 64] {
            let parts = chunks(s.as_bytes(), Some(max));
            assert_eq!(parts.concat(), s.as_bytes(), "{max}");
            assert!(
                parts
                    .iter()
                    .all(|p| p.len() <= max && std::str::from_utf8(p).is_ok())
            );
        }
        assert_eq!(chunks(b"", Some(8)), vec![&b""[..]]);
        assert_eq!(chunks(b"abc", None), vec![&b"abc"[..]]);
    }

    #[tokio::test]
    async fn root_authorize_refuses_a_user_writable_home() {
        let t = Fake::default().with_owned_dir("/root", "0777", 0);
        let err = authorize(&t, "root", KEY).await.unwrap_err();
        assert!(err.to_string().contains("refusing a root write"), "{err}");
        assert!(t.files.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_present_key_is_not_rewritten_but_modes_are_fixed() {
        let body = format!("{OTHER}\n{KEY}\n");
        let t = Fake::default()
            .with_dir("/root/.ssh")
            .with_file("/root/.ssh/authorized_keys", &body);
        let out = authorize(&t, "root", KEY).await.unwrap();
        assert!(!out.added);
        let f = t.files.lock().unwrap()["/root/.ssh/authorized_keys"].clone();
        assert_eq!(f, (body, "0600".into(), "0:0".into()));
        assert!(t.ran().iter().all(|c| !c.starts_with("mktemp")));
    }

    #[tokio::test]
    async fn a_missing_user_is_an_error() {
        let err = authorize(&Fake::default(), "nobody", KEY)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("does not exist"), "{err}");
    }

    #[tokio::test]
    async fn a_symlinked_authorized_keys_is_refused() {
        let t = Fake::default()
            .with_dir("/root/.ssh")
            .with_link("/root/.ssh/authorized_keys");
        let err = authorize(&t, "root", KEY).await.unwrap_err();
        assert!(err.to_string().contains("symbolic link"), "{err}");
    }

    #[tokio::test]
    async fn a_symlinked_ssh_dir_is_refused() {
        let t = Fake::default().with_link("/root/.ssh");
        let err = authorize(&t, "root", KEY).await.unwrap_err();
        assert!(err.to_string().contains("refusing"), "{err}");
        assert!(t.files.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn an_unclean_home_is_refused() {
        for home in ["/home/../etc", "home/svc", ""] {
            let t = Fake::default().with_passwd(&format!("svc:x:1000:1000::{home}:/bin/sh\n"));
            let err = authorize(&t, "svc", KEY).await.unwrap_err();
            assert!(
                err.to_string().contains("clean absolute path"),
                "{home}: {err}"
            );
            assert!(t.files.lock().unwrap().is_empty());
        }
    }

    #[tokio::test]
    async fn an_oversized_authorized_keys_is_refused_before_it_is_read() {
        let big = "x".repeat(MAX_AUTHORIZED_KEYS_BYTES + 1);
        let t = Fake::default()
            .with_dir("/root/.ssh")
            .with_file("/root/.ssh/authorized_keys", &big);
        let err = authorize(&t, "root", KEY).await.unwrap_err();
        assert!(err.to_string().contains("exceeds"), "{err}");
        assert!(
            !t.ran().iter().any(|c| c.starts_with("cat --")),
            "must not cat before the size check"
        );
    }

    #[tokio::test]
    async fn dir_chain_creates_each_missing_component_with_mode_and_owner() {
        let t = Fake::default().with_dir("/etc");
        let created =
            ensure_dir_chain(
                &t,
                "/etc/app/conf.d",
                "0750",
                Some("1000:1000"),
                &|_| Ok(()),
            )
            .await
            .unwrap();
        assert!(!t.ran().iter().any(|c| c.starts_with("chown")));
        chown_created(&t, &created, Some("1000:1000"))
            .await
            .unwrap();
        let dirs = t.dirs.lock().unwrap().clone();
        assert_eq!(dirs["/etc"].0, "0755");
        assert_eq!(dirs["/etc/app"].0, "0750");
        assert_eq!(dirs["/etc/app/conf.d"].0, "0750");
        let ran = t.ran();
        assert!(ran.contains(&"chown -h 1000:1000 -- /etc/app".to_string()));
        assert!(ran.contains(&"chown -h 1000:1000 -- /etc/app/conf.d".to_string()));
        assert!(!ran.contains(&"chown -h 1000:1000 -- /etc".to_string()));
    }

    #[tokio::test]
    async fn dir_chain_checks_the_allowlist_for_every_created_component() {
        let t = Fake::default().with_dir("/etc");
        let err = ensure_dir_chain(&t, "/etc/ssh/x", "0700", None, &|c| {
            if c.starts_with("/etc/ssh") {
                bail!("'{c}' is protected")
            }
            Ok(())
        })
        .await
        .unwrap_err();
        assert!(err.to_string().contains("protected"), "{err}");
        assert!(!t.dirs.lock().unwrap().contains_key("/etc/ssh"));
    }

    #[tokio::test]
    async fn dir_chain_refuses_a_symlinked_component() {
        let t = Fake::default().with_link("/etc");
        let err = ensure_dir_chain(&t, "/etc/app", "0700", None, &|_| Ok(()))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("symbolic link"), "{err}");
    }

    #[test]
    fn merge_matches_on_key_body_not_comment_or_options() {
        let existing = "from=\"10.0.0.1\" ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOrcaTestKeyOnlyForUnitTests old-comment\n";
        assert_eq!(merge(existing, KEY), None);
        assert_eq!(merge("", KEY), Some(format!("{KEY}\n")));
        assert_eq!(merge(OTHER, KEY), Some(format!("{OTHER}\n{KEY}\n")));
    }

    #[test]
    fn public_key_validation() {
        assert!(validate_public_key(&format!("  {KEY}\n")).is_ok());
        assert!(validate_public_key("").is_err());
        assert!(validate_public_key("ssh-dss AAAAB3NzaC1kc3MAAACBAP").is_err());
        assert!(validate_public_key(&format!("{KEY}\n{OTHER}")).is_err());
        assert!(
            validate_public_key("command=\"sh\" ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAA").is_err()
        );
        assert!(validate_public_key("ssh-ed25519 not;base64!!!!!!!!!!").is_err());
    }

    #[test]
    fn user_validation() {
        assert!(validate_user("root").is_ok());
        assert!(validate_user("svc-user.1").is_ok());
        for bad in ["", "-rf", "a b", "a/b", "a:b"] {
            assert!(validate_user(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn owner_validation_refuses_option_injection() {
        for good in ["root", "root:root", "1000:1001", "svc-user:"] {
            assert!(validate_owner(good).is_ok(), "{good}");
        }
        for bad in [
            "",
            "--reference=/etc/shadow",
            "root:-R",
            "a b",
            "a:b:c",
            "a/b",
        ] {
            assert!(validate_owner(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn passwd_lookup() {
        assert_eq!(
            lookup_passwd(PASSWD, "svc"),
            Some(PasswdEntry {
                uid: 1000,
                gid: 1001,
                home: "/home/svc".into()
            })
        );
        assert_eq!(lookup_passwd(PASSWD, "sv"), None);
    }
}
