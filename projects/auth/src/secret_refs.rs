use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail};
use contract::config::ChildEnv;
use derive_tool::orca_tool;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use tool_registry::ToolDispatcher;
use tool_registry::cli::CliRunFuture;
use utils::secret::Secret;

#[must_use]
pub fn allowed_refs_setting(backend: &str) -> String {
    format!("secrets.backends.{backend}.allowed_refs")
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum InjectRef {
    Name(String),
    Uri { scheme: String, path: String },
}

impl InjectRef {
    fn label(&self) -> &str {
        match self {
            Self::Name(name) => name,
            Self::Uri { path, .. } => path,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Piece<'a> {
    Text(&'a str),
    Ref(InjectRef),
}

const ESCAPED_OPEN: &str = "{{{{";

const fn text_between(text: &str, start: usize, end: usize) -> &str {
    text.split_at(end).0.split_at(start).1
}

fn parse_template<'a>(template: &'a str, schemes: &[String]) -> anyhow::Result<Vec<Piece<'a>>> {
    let mut pieces = Vec::new();
    let mut text_start = 0;
    let mut i = 0;
    let mut prev: Option<char> = None;
    while i < template.len() {
        let rest = template.split_at(i).1;
        if rest.starts_with(ESCAPED_OPEN) {
            if text_start < i {
                pieces.push(Piece::Text(text_between(template, text_start, i)));
            }
            pieces.push(Piece::Text("{{"));
            i += ESCAPED_OPEN.len();
            text_start = i;
            prev = Some('{');
            continue;
        }
        let found = match placeholder_at(rest) {
            Ok(Some(found)) => Some(found),
            Ok(None) => match braced_scheme_ref_at(rest, schemes) {
                Ok(Some(found)) => Some(found),
                Ok(None) => scheme_ref_at(rest, prev, schemes),
                Err(()) => {
                    let (line, column) = line_and_column(template, i);
                    bail!(
                        "template line {line}, column {column}: a reference inside {{{{ }}}} must be the whole body, as in {{{{ <scheme>://... }}}}"
                    );
                }
            },
            Err(()) => {
                let (line, column) = line_and_column(template, i);
                bail!(
                    "template line {line}, column {column}: malformed secret placeholder; expected {{{{ secret \"name\" }}}}"
                );
            }
        };
        if let Some((secret_ref, len)) = found {
            if text_start < i {
                pieces.push(Piece::Text(text_between(template, text_start, i)));
            }
            pieces.push(Piece::Ref(secret_ref));
            i += len;
            text_start = i;
            prev = template.split_at(i).0.chars().next_back();
        } else {
            let c = rest.chars().next();
            i += c.map_or(1, char::len_utf8);
            prev = c;
        }
    }
    if text_start < template.len() {
        pieces.push(Piece::Text(template.split_at(text_start).1));
    }
    Ok(pieces)
}

fn line_and_column(text: &str, byte: usize) -> (usize, usize) {
    let before = text.split_at(byte).0;
    let line = before.matches('\n').count() + 1;
    let line_start = before.rfind('\n').map_or(0, |n| n + 1);
    (line, before.split_at(line_start).1.chars().count() + 1)
}

fn placeholder_at(s: &str) -> Result<Option<(InjectRef, usize)>, ()> {
    let Some(after) = s.strip_prefix("{{") else {
        return Ok(None);
    };
    let Some(body) = after.trim_start().strip_prefix("secret") else {
        return Ok(None);
    };
    if !body.starts_with(char::is_whitespace) {
        return Err(());
    }
    let body = body.trim_start().strip_prefix('"').ok_or(())?;
    let (name, after_name) = body.split_once('"').ok_or(())?;
    let tail = after_name.trim_start().strip_prefix("}}").ok_or(())?;
    if name.trim().is_empty() {
        return Err(());
    }
    Ok(Some((
        InjectRef::Name(name.to_owned()),
        s.len() - tail.len(),
    )))
}

const fn is_scheme_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.')
}

const fn is_ref_terminator(c: char) -> bool {
    c.is_whitespace()
        || matches!(
            c,
            '"' | '\'' | '`' | '<' | '>' | '{' | '}' | '(' | ')' | '[' | ']' | ',' | ';'
        )
}

fn scheme_ref_at(s: &str, prev: Option<char>, schemes: &[String]) -> Option<(InjectRef, usize)> {
    if prev.is_some_and(is_scheme_char) {
        return None;
    }
    schemes.iter().find_map(|scheme| {
        let prefix_len = s
            .strip_prefix(scheme.as_str())
            .filter(|r| r.starts_with("://"))
            .map(|_| scheme.len() + 3)?;
        let len = s.find(is_ref_terminator).unwrap_or(s.len());
        (len > prefix_len).then(|| {
            (
                InjectRef::Uri {
                    scheme: scheme.clone(),
                    path: s.split_at(len).0.to_owned(),
                },
                len,
            )
        })
    })
}

fn braced_scheme_ref_at(s: &str, schemes: &[String]) -> Result<Option<(InjectRef, usize)>, ()> {
    let Some(after) = s.strip_prefix("{{") else {
        return Ok(None);
    };
    let Some((body, _)) = after.split_once("}}") else {
        return Ok(None);
    };
    let trimmed = body.trim();
    if let Some((secret_ref, len)) = scheme_ref_at(trimmed, None, schemes)
        && len == trimmed.len()
    {
        return Ok(Some((secret_ref, "{{".len() + body.len() + "}}".len())));
    }
    if contains_scheme_ref(body, schemes) {
        return Err(());
    }
    Ok(None)
}

fn contains_scheme_ref(text: &str, schemes: &[String]) -> bool {
    let mut prev = None;
    text.char_indices().any(|(i, c)| {
        let found = text
            .get(i..)
            .is_some_and(|rest| scheme_ref_at(rest, prev, schemes).is_some());
        prev = Some(c);
        found
    })
}

fn scheme_of(ref_path: &str) -> anyhow::Result<&str> {
    ref_path
        .split_once("://")
        .map(|(scheme, _)| scheme)
        .filter(|s| !s.is_empty() && s.chars().all(is_scheme_char))
        .ok_or_else(|| anyhow!("invalid reference '{ref_path}': expected '<scheme>://...'"))
}

fn validate_backend_name(backend: &str) -> anyhow::Result<()> {
    if backend.is_empty()
        || !backend
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
    {
        bail!("invalid backend name '{backend}'");
    }
    Ok(())
}

fn parse_allowlist(raw: &str) -> Vec<String> {
    raw.split(',')
        .map(str::trim)
        .filter(|e| !e.is_empty())
        .map(str::to_owned)
        .collect()
}

fn validate_allowlist(entries: &[String]) -> anyhow::Result<()> {
    if let Some(bad) = entries
        .iter()
        .find(|e| e.contains(char::is_whitespace) || e.split('/').any(str::is_empty))
    {
        bail!("invalid entry '{bad}': expected '/'-separated segments with no whitespace");
    }
    Ok(())
}

fn allowed_by(allowlist: &[String], scope: &[String]) -> bool {
    allowlist.iter().any(|entry| {
        let segments: Vec<&str> = entry.split('/').collect();
        segments.len() <= scope.len() && segments.iter().zip(scope).all(|(a, b)| *a == b)
    })
}

async fn load_allowlist(backend: &str) -> anyhow::Result<Vec<String>> {
    let setting = allowed_refs_setting(backend);
    let raw = db::pool::Db::process()
        .read_async(move |c| db::settings::get(c, &setting))
        .await?
        .unwrap_or_default();
    Ok(parse_allowlist(&raw))
}

fn authorize(
    backend: &str,
    allowlist: &[String],
    ref_path: &str,
    scope: &[String],
) -> anyhow::Result<()> {
    if allowed_by(allowlist, scope) {
        return Ok(());
    }
    bail!(
        "'{ref_path}' is outside the allowed refs for backend '{backend}'; an admin adds '{}' with `orca secrets allowed-refs update --backend {backend}`",
        scope.join("/")
    )
}

#[derive(Default)]
struct Renderer {
    allowlists: HashMap<String, Vec<String>>,
    resolved: HashMap<InjectRef, Secret<String>>,
}

impl Renderer {
    async fn authorize(&mut self, backend: &str, ref_path: &str) -> anyhow::Result<()> {
        let scope = contract::secrets_backend::ref_scope(backend, ref_path).await?;
        if let Some(allowlist) = self.allowlists.get(backend) {
            return authorize(backend, allowlist, ref_path, &scope);
        }
        let allowlist = load_allowlist(backend).await?;
        authorize(backend, &allowlist, ref_path, &scope)?;
        self.allowlists.insert(backend.to_owned(), allowlist);
        Ok(())
    }

    async fn resolve(&mut self, secret_ref: &InjectRef) -> anyhow::Result<Secret<String>> {
        match secret_ref {
            InjectRef::Name(name) => {
                let row = db::pool::Db::process()
                    .read(|c| secrets::get(c, name))?
                    .ok_or_else(|| {
                        anyhow!(
                            "no orca secret named '{name}'; register it with `orca secrets upsert {name}`"
                        )
                    })?;
                if row.backend != "inline" {
                    self.authorize(&row.backend, &row.ref_path).await?;
                }
                Ok(crate::secrets::get_secret(name).await?.1)
            }
            InjectRef::Uri { scheme, path } => {
                let backend = contract::secrets_backend::find_by_scheme(scheme).await?;
                let name = backend.name().to_owned();
                self.authorize(&name, path).await?;
                Ok(Secret::new(backend.resolve(path).await?))
            }
        }
    }

    async fn render(&mut self, pieces: &[Piece<'_>]) -> anyhow::Result<String> {
        let mut out = String::new();
        for piece in pieces {
            match piece {
                Piece::Text(text) => out.push_str(text),
                Piece::Ref(secret_ref) => {
                    if let Some(value) = self.resolved.get(secret_ref) {
                        out.push_str(value.expose_secret());
                    } else {
                        let value = self.resolve(secret_ref).await?;
                        out.push_str(value.expose_secret());
                        self.resolved.insert(secret_ref.clone(), value);
                    }
                }
            }
        }
        Ok(out)
    }
}

async fn registered_schemes() -> Vec<String> {
    contract::secrets_backend::registered_schemes()
        .await
        .into_iter()
        .map(|(scheme, _)| scheme)
        .collect()
}

fn ref_labels<'a>(pieces: impl IntoIterator<Item = &'a Piece<'a>>) -> Vec<String> {
    let mut seen = HashSet::new();
    pieces
        .into_iter()
        .filter_map(|p| match p {
            Piece::Ref(r) => Some(r.label().to_owned()),
            Piece::Text(_) => None,
        })
        .filter(|l| seen.insert(l.clone()))
        .collect()
}

fn audit_caller(ctx: &contract::ToolCtx) -> String {
    if let Some(caller) = ctx.relay_caller().filter(|c| !c.username.is_empty()) {
        return caller.username;
    }
    if ctx.relayed() {
        return "unverified-relay".to_owned();
    }
    ctx.config
        .env
        .user
        .as_ref()
        .map(|u| u.to_string_lossy().into_owned())
        .filter(|u| !u.is_empty())
        .unwrap_or_else(|| "local".to_owned())
}

#[derive(Clone, Copy, Debug)]
pub struct SecretRefs;

fn is_admin(caller: Option<&contract::CallerIdentity>) -> bool {
    caller.is_some_and(|c| contract::roles::satisfies(&c.role, "admin"))
}

fn may_resolve(ctx: &contract::ToolCtx) -> Result<(), contract::OrcaError> {
    let permitted = if ctx.relayed() {
        ctx.service::<contract::mesh_relay::CaProven>().is_ok() && is_admin(ctx.verified_caller())
    } else if let Some(caller) = ctx.verified_caller() {
        is_admin(Some(caller))
    } else {
        ctx.local_transport() && !ctx.unbound() && is_admin(ctx.caller().as_ref())
    };
    if permitted {
        return Ok(());
    }
    Err(contract::OrcaError::forbidden(
        "resolving a secret reference needs an admin caller on this system, or a CA-proven relay of one",
    )
    .with_code("secrets.ref_forbidden"))
}

impl contract::SecretRefResolver for SecretRefs {
    fn resolve<'a>(
        &'a self,
        secret: &'a utils::secret::SecretRef,
        ctx: &'a contract::ToolCtx,
    ) -> contract::BoxFuture<'a, anyhow::Result<String>> {
        Box::pin(async move {
            let permitted = may_resolve(ctx);
            tracing::info!(
                target: "audit",
                caller = %audit_caller(ctx),
                secret_ref = %secret,
                permitted = permitted.is_ok(),
                "secret ref resolve"
            );
            permitted?;
            let template = if secret.as_str().contains("://") {
                secret.as_str().to_owned()
            } else {
                format!("{{{{ secret \"{}\" }}}}", secret.as_str())
            };
            render_template(&template).await
        })
    }
}

pub async fn render_template(template: &str) -> anyhow::Result<String> {
    let schemes = registered_schemes().await;
    let pieces = parse_template(template, &schemes)?;
    Renderer::default().render(&pieces).await
}

const MAX_BATCH_ENTRIES: usize = 500;
const MAX_BATCH_BYTES: usize = 1024 * 1024;

fn check_batch_size(template: &str, entries: &BTreeMap<String, String>) -> anyhow::Result<()> {
    if entries.len() > MAX_BATCH_ENTRIES {
        bail!(
            "secrets.inject takes at most {MAX_BATCH_ENTRIES} entries per request; got {}",
            entries.len()
        );
    }
    let bytes = template.len()
        + entries
            .iter()
            .map(|(name, value)| name.len() + value.len())
            .sum::<usize>();
    if bytes > MAX_BATCH_BYTES {
        bail!(
            "secrets.inject takes at most {MAX_BATCH_BYTES} bytes of template and entries per request; got {bytes}"
        );
    }
    Ok(())
}

async fn render_request(
    template: &str,
    entries: &BTreeMap<String, String>,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<SecretInjectReport> {
    check_batch_size(template, entries)?;
    let schemes = registered_schemes().await;
    let pieces = parse_template(template, &schemes)?;
    let mut entry_pieces = Vec::with_capacity(entries.len());
    for (name, value) in entries {
        let parsed = parse_template(value, &schemes).map_err(|e| anyhow!("{name}: {e:#}"))?;
        entry_pieces.push((name, parsed));
    }
    let refs = ref_labels(
        pieces
            .iter()
            .chain(entry_pieces.iter().flat_map(|(_, p)| p.iter())),
    );
    tracing::info!(target: "audit", caller = %audit_caller(ctx), refs = ?refs, "secrets inject");
    let mut renderer = Renderer::default();
    let template_text = renderer.render(&pieces).await?;
    let mut out = BTreeMap::new();
    for (name, parsed) in &entry_pieces {
        let value = renderer
            .render(parsed)
            .await
            .map_err(|e| anyhow!("{name}: {e:#}"))?;
        out.insert((*name).clone(), value);
    }
    Ok(SecretInjectReport {
        rendered: template_text,
        entries: out,
    })
}

pub async fn read_item(ref_path: &str) -> anyhow::Result<BTreeMap<String, String>> {
    let backend = contract::secrets_backend::find_by_scheme(scheme_of(ref_path)?).await?;
    let name = backend.name().to_owned();
    Renderer::default().authorize(&name, ref_path).await?;
    backend.item(ref_path).await
}

#[derive(Debug, clap::Args, Serialize, Deserialize, JsonSchema)]
pub struct SecretInjectArgs {
    #[arg(skip)]
    #[serde(default)]
    #[schemars(
        description = "Text containing `{{ secret \"name\" }}`, `{{ <scheme>://... }}` and `<scheme>://...` references for any registered secrets backend. `{{{{` renders a literal `{{`."
    )]
    pub template: String,
    #[arg(skip)]
    #[serde(default)]
    #[schemars(
        description = "Batch form: name-to-template pairs, each rendered like `template` with one shared lookup cache. Results come back in `entries`."
    )]
    pub entries: BTreeMap<String, String>,
}

#[derive(Serialize, Deserialize, JsonSchema)]
pub struct SecretInjectReport {
    pub rendered: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub entries: BTreeMap<String, String>,
}

impl std::fmt::Debug for SecretInjectReport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SecretInjectReport").finish_non_exhaustive()
    }
}

impl std::fmt::Debug for SecretItemReport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SecretItemReport").finish_non_exhaustive()
    }
}

#[orca_tool(
    id = "d98b9571-c63d-7df1-ad92-27ccfa2fc382",
    domain = "secrets",
    verb = "inject",
    cli = manual,
    role = "admin",
    sensitive = true,
    execute_gated = false,
    description = "Render a template, replacing `{{ secret \"name\" }}` with the named orca secret and `<scheme>://...` with its value from the secrets backend that declares that scheme. Every external backend ref, including the ref behind a named secret, must fall inside that backend's allowed refs."
)]
async fn secret_inject(
    args: SecretInjectArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<SecretInjectReport> {
    refuse_relay(ctx.relayed())?;
    render_request(&args.template, &args.entries, ctx).await
}

#[derive(Debug, clap::Args, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SecretItemArgs {
    #[schemars(
        description = "Item reference, `<scheme>://...`, in the form the owning backend accepts."
    )]
    pub ref_path: String,
}

#[derive(Serialize, Deserialize, JsonSchema)]
pub struct SecretItemReport {
    pub fields: BTreeMap<String, String>,
}

#[orca_tool(
    id = "3783baee-0460-7ee7-82ed-b1f5366eab20",
    domain = "secrets",
    verb = "item",
    role = "admin",
    sensitive = true,
    description = "Fetch every field of an item reference from the secrets backend that declares its scheme, as a label-to-value object. The item must fall inside that backend's allowed refs."
)]
async fn secret_item(
    args: SecretItemArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<SecretItemReport> {
    tracing::info!(target: "audit", caller = %audit_caller(ctx), refs = ?[&args.ref_path], "secrets item");
    Ok(SecretItemReport {
        fields: read_item(&args.ref_path).await?,
    })
}

#[derive(Debug, clap::Args, Serialize, Deserialize, JsonSchema)]
pub struct AllowedRefsDetailArgs {
    #[arg(long)]
    #[schemars(description = "Secrets backend name.")]
    pub backend: String,
}

#[derive(Debug, clap::Args, Serialize, Deserialize, JsonSchema)]
pub struct AllowedRefsUpdateArgs {
    #[arg(long)]
    #[schemars(description = "Secrets backend name.")]
    pub backend: String,
    #[arg(long)]
    #[schemars(
        description = "Comma-separated entries of '/'-separated segments. An entry allows every ref whose backend-declared scope starts with those segments. Empty allows nothing."
    )]
    #[arg(
        help = "Comma-separated entries of '/'-separated segments. An entry allows every ref whose backend-declared scope starts with those segments. Empty allows nothing."
    )]
    pub value: String,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct AllowedRefsReport {
    pub backend: String,
    pub entries: Vec<String>,
}

#[orca_tool(
    id = "dc34abac-3412-7706-9a1e-c71172056f3b",
    domain = "secrets.allowed_refs",
    verb = "detail",
    role = "admin",
    description = "Scope prefixes a secrets backend's refs must match before `secrets inject`, `secrets item` and `secrets run` read them."
)]
async fn secret_allowed_refs_detail(
    args: AllowedRefsDetailArgs,
    _ctx: &contract::ToolCtx,
) -> anyhow::Result<AllowedRefsReport> {
    validate_backend_name(&args.backend)?;
    Ok(AllowedRefsReport {
        entries: load_allowlist(&args.backend).await?,
        backend: args.backend,
    })
}

#[orca_tool(
    id = "d4234a89-9630-79f6-b77c-33403bf93c03",
    domain = "secrets.allowed_refs",
    verb = "update",
    role = "super-admin",
    local_only = true,
    execute_gated = true,
    data_mutation = false,
    description = "Replace the scope prefixes a secrets backend's refs must match. Entries are '/'-separated segments with no whitespace."
)]
async fn secret_allowed_refs_update(
    args: AllowedRefsUpdateArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<AllowedRefsReport> {
    validate_backend_name(&args.backend)?;
    let entries = parse_allowlist(&args.value);
    validate_allowlist(&entries)?;
    let setting = allowed_refs_setting(&args.backend);
    let value = entries.join(",");
    let (old, value) = db::pool::Db::process()
        .write_async(move |c| {
            let old = db::settings::get(c, &setting)?.unwrap_or_default();
            db::settings::set(c, &setting, &value)?;
            Ok((old, value))
        })
        .await?;
    tracing::info!(target: "audit", caller = %audit_caller(ctx), backend = %args.backend, old = %old, new = %value, "secrets allowed refs update");
    Ok(AllowedRefsReport {
        backend: args.backend,
        entries,
    })
}

fn expand_env_vars<L: Fn(&str) -> Option<String>>(
    raw: &str,
    lookup: &L,
    line: usize,
) -> anyhow::Result<String> {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some((before, after_dollar)) = rest.split_once('$') {
        out.push_str(before);
        let Some(after) = after_dollar.strip_prefix('{') else {
            bail!(
                "env file line {line}: write variables as '${{NAME}}'; single-quote a value to keep '$' literal"
            );
        };
        let (var, tail) = after
            .split_once('}')
            .ok_or_else(|| anyhow!("env file line {line}: unterminated '${{'"))?;
        if !is_env_name(var) {
            bail!("env file line {line}: invalid variable name in '${{{var}}}'");
        }
        let value =
            lookup(var).ok_or_else(|| anyhow!("env file line {line}: ${{{var}}} is not set"))?;
        out.push_str(&value);
        rest = tail;
    }
    out.push_str(rest);
    Ok(out)
}

fn is_env_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn after_closing_quote(rest: &str, line: usize) -> anyhow::Result<()> {
    let rest = rest.trim_start();
    if rest.is_empty() || rest.starts_with('#') {
        return Ok(());
    }
    bail!("env file line {line}: unexpected text after the closing quote")
}

fn parse_env_value<L: Fn(&str) -> Option<String>>(
    raw: &str,
    lookup: &L,
    line: usize,
) -> anyhow::Result<String> {
    let raw = raw.trim_start();
    if let Some(body) = raw.strip_prefix('\'') {
        let (value, tail) = body
            .split_once('\'')
            .ok_or_else(|| anyhow!("env file line {line}: unterminated single quote"))?;
        after_closing_quote(tail, line)?;
        return Ok(value.to_owned());
    }
    if let Some(body) = raw.strip_prefix('"') {
        let mut inner = String::new();
        let mut chars = body.char_indices();
        while let Some((i, c)) = chars.next() {
            match c {
                '"' => {
                    after_closing_quote(body.split_at(i + c.len_utf8()).1, line)?;
                    return expand_env_vars(&inner, lookup, line);
                }
                '\\' => match chars.next() {
                    Some((_, e @ ('"' | '\\'))) => inner.push(e),
                    Some((_, other)) => {
                        inner.push('\\');
                        inner.push(other);
                    }
                    None => inner.push('\\'),
                },
                _ => inner.push(c),
            }
        }
        bail!("env file line {line}: unterminated double quote");
    }
    let comment = raw
        .char_indices()
        .find(|&(i, c)| c == '#' && (i == 0 || raw.split_at(i).0.ends_with(char::is_whitespace)))
        .map_or(raw.len(), |(i, _)| i);
    expand_env_vars(raw.split_at(comment).0.trim_end(), lookup, line)
}

pub fn parse_env_file<L: Fn(&str) -> Option<String>>(
    text: &str,
    lookup: L,
) -> anyhow::Result<Vec<(String, String)>> {
    let mut entries = Vec::new();
    let mut seen = HashSet::new();
    for (index, raw_line) in text.lines().enumerate() {
        let line_no = index + 1;
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let line = line.strip_prefix("export ").unwrap_or(line);
        let (name, value) = line
            .split_once('=')
            .ok_or_else(|| anyhow!("env file line {line_no}: expected NAME=VALUE"))?;
        let name = name.trim();
        if !is_env_name(name) {
            bail!("env file line {line_no}: invalid variable name");
        }
        if !seen.insert(name.to_owned()) {
            bail!("env file line {line_no}: duplicate variable '{name}'");
        }
        let value = parse_env_value(value, &lookup, line_no)?;
        entries.push((name.to_owned(), value));
    }
    Ok(entries)
}

fn needs_resolution(value: &str) -> bool {
    value.contains("{{")
        || value.match_indices("://").any(|(i, _)| {
            value
                .split_at(i)
                .0
                .chars()
                .next_back()
                .is_some_and(|c| c.is_ascii_alphanumeric())
        })
}

fn child_command(
    command: &[String],
    env: &[(String, Secret<String>)],
    base: ChildEnv,
) -> anyhow::Result<std::process::Command> {
    let (program, args) = command
        .split_first()
        .ok_or_else(|| anyhow!("no command given after `--`"))?;
    let mut child = utils::command::new(program);
    child.args(args);
    child.env_clear();
    child.envs(base.into_vars());
    for (name, value) in env {
        child.env(name, value.expose_secret());
    }
    Ok(child)
}

#[cfg(unix)]
fn run_child(mut child: std::process::Command, program: &str) -> anyhow::Result<()> {
    use std::os::unix::process::CommandExt as _;
    let err = child.exec();
    bail!("run '{program}': {err}")
}

#[cfg(not(unix))]
fn run_child(_child: std::process::Command, _program: &str) -> anyhow::Result<()> {
    bail!("`secrets run` replaces this process and needs a Unix host")
}

const IN_FILE: &str = "in-file";
const OUT_FILE: &str = "out-file";
const ENV_FILE: &str = "env-file";
const COMMAND: &str = "command";

fn read_template(in_file: Option<&PathBuf>) -> anyhow::Result<String> {
    if let Some(path) = in_file {
        return std::fs::read_to_string(path)
            .map_err(|e| anyhow!("read template '{}': {e}", path.display()));
    }
    let mut buf = String::new();
    std::io::Read::read_to_string(&mut std::io::stdin().lock(), &mut buf)
        .map_err(|e| anyhow!("read template from stdin: {e}"))?;
    Ok(buf)
}

fn write_rendered(out_file: Option<&PathBuf>, rendered: &str) -> anyhow::Result<()> {
    use std::io::Write as _;
    if let Some(path) = out_file {
        return utils::atomic::write(path, rendered.as_bytes())
            .map_err(|e| anyhow!("write '{}': {e}", path.display()));
    }
    let mut stdout = std::io::stdout().lock();
    stdout.write_all(rendered.as_bytes())?;
    stdout.flush()?;
    Ok(())
}

fn inject_cli_command() -> clap::Command {
    clap::Command::new("inject")
        .about(<SecretInject as contract::OrcaToolDef>::DESCRIPTION)
        .arg(
            clap::Arg::new(IN_FILE)
                .long(IN_FILE)
                .value_parser(clap::value_parser!(PathBuf))
                .help("Template to render. Omitted, the template is read from stdin. `{{ secret \"name\" }}`, `{{ <scheme>://... }}` and bare `<scheme>://...` are replaced; write `{{{{` for a literal `{{`, so `{{{{ secrets.X }}` renders `{{ secrets.X }}`."),
        )
        .arg(
            clap::Arg::new(OUT_FILE)
                .long(OUT_FILE)
                .value_parser(clap::value_parser!(PathBuf))
                .help("Write the rendered text here with mode 0600. Omitted, it goes to stdout."),
        )
}

fn run_cli_command() -> clap::Command {
    clap::Command::new("run")
        .about("Resolve the secret references in an env file in one request and replace this process with the command, the resolved values set as environment variables. `${VAR}` expands from the current environment; single quotes are literal. OP_* and ORCA_* variables are not passed to the command. Local only; CLI only.")
        .arg(
            clap::Arg::new(ENV_FILE)
                .long(ENV_FILE)
                .required(true)
                .value_parser(clap::value_parser!(PathBuf))
                .help("Lines of NAME=<scheme>://... or NAME={{ secret \"name\" }}."),
        )
        .arg(
            clap::Arg::new(COMMAND)
                .num_args(1..)
                .last(true)
                .required(true)
                .help("Command to run, after `--`."),
        )
}

async fn inject_via_dispatch(
    dispatcher: &'static ToolDispatcher,
    args: SecretInjectArgs,
    peer: Option<&str>,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<SecretInjectReport> {
    let value =
        tool_registry::cli::exec_gated::<SecretInject>(dispatcher, args, false, peer, ctx).await?;
    serde_json::from_value(value).map_err(|e| anyhow!("decode secrets.inject output: {e}"))
}

fn inject_cli_run(
    m: &clap::ArgMatches,
    ctx: std::sync::Arc<contract::ToolCtx>,
    dispatcher: &'static ToolDispatcher,
) -> CliRunFuture {
    let m = m.clone();
    Box::pin(async move {
        refuse_peer("inject", ctx.peer())?;
        let template = read_template(m.get_one::<PathBuf>(IN_FILE))?;
        let args = SecretInjectArgs {
            template,
            entries: BTreeMap::new(),
        };
        let report = inject_via_dispatch(dispatcher, args, None, &ctx).await?;
        write_rendered(m.get_one::<PathBuf>(OUT_FILE), &report.rendered)
    })
}

fn refuse_peer(verb: &str, peer: Option<&str>) -> anyhow::Result<()> {
    if peer.is_some() {
        bail!("`secrets {verb}` resolves secrets on this machine only; drop --peer");
    }
    Ok(())
}

fn refuse_relay(relayed: bool) -> anyhow::Result<()> {
    if relayed {
        bail!("`secrets inject` answers on this machine only; values never cross the mesh");
    }
    Ok(())
}

async fn resolve_env_file(
    dispatcher: &'static ToolDispatcher,
    path: &Path,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<Vec<(String, Secret<String>)>> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| anyhow!("read env file '{}': {e}", path.display()))?;
    let base = ctx.config.env.secrets_run_child_env();
    let parsed = parse_env_file(&text, |name| base.get(name))?;
    let entries: BTreeMap<String, String> = parsed
        .iter()
        .filter(|(_, v)| needs_resolution(v))
        .cloned()
        .collect();
    let mut resolved = if entries.is_empty() {
        BTreeMap::new()
    } else {
        let args = SecretInjectArgs {
            template: String::new(),
            entries,
        };
        inject_via_dispatch(dispatcher, args, None, ctx)
            .await?
            .entries
    };
    parsed
        .into_iter()
        .map(|(name, value)| {
            let value = if needs_resolution(&value) {
                resolved
                    .remove(&name)
                    .ok_or_else(|| anyhow!("secrets.inject returned no value for {name}"))?
            } else {
                value
            };
            Ok((name, Secret::new(value)))
        })
        .collect()
}

fn run_cli_run(
    m: &clap::ArgMatches,
    ctx: std::sync::Arc<contract::ToolCtx>,
    dispatcher: &'static ToolDispatcher,
) -> CliRunFuture {
    let m = m.clone();
    Box::pin(async move {
        refuse_peer("run", ctx.peer())?;
        let env_file = m
            .get_one::<PathBuf>(ENV_FILE)
            .ok_or_else(|| anyhow!("--env-file is required"))?;
        let command: Vec<String> = m
            .get_many::<String>(COMMAND)
            .map(|v| v.cloned().collect())
            .unwrap_or_default();
        let env = resolve_env_file(dispatcher, env_file, &ctx).await?;
        let child = child_command(&command, &env, ctx.config.env.secrets_run_child_env())?;
        drop(env);
        run_child(child, command.first().map_or("", String::as_str))
    })
}

inventory::submit! {
    tool_registry::cli::CliOp {
        domain: "secrets",
        verb: "inject",
        summary: <SecretInject as contract::OrcaToolDef>::DESCRIPTION,
        build: inject_cli_command,
        run: inject_cli_run,
    }
}

inventory::submit! {
    tool_registry::cli::CliOp {
        domain: "secrets",
        verb: "run",
        summary: "Run a command with secret references from an env file resolved into its environment. Local only; CLI only.",
        build: run_cli_command,
        run: run_cli_run,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn identity(role: &str) -> contract::CallerIdentity {
        contract::CallerIdentity {
            user_id: format!("u_{role}"),
            username: role.to_owned(),
            role: role.to_owned(),
            can_mutate: true,
        }
    }

    fn refs_ctx() -> contract::ToolCtx {
        contract::ToolCtx::new(std::sync::Arc::new(contract::config::Config::sandboxed()))
    }

    fn refusal(ctx: &contract::ToolCtx) -> Option<String> {
        may_resolve(ctx).err().and_then(|e| e.code)
    }

    #[test]
    fn a_secret_ref_needs_an_admin_caller() {
        let mut reader = refs_ctx();
        reader.set_verified_caller(Some(identity("read")));
        assert_eq!(refusal(&reader).as_deref(), Some("secrets.ref_forbidden"));
        let mut admin = refs_ctx();
        admin.set_verified_caller(Some(identity("admin")));
        assert!(may_resolve(&admin).is_ok());
    }

    #[test]
    fn a_secret_ref_with_no_caller_is_refused_unless_the_local_owner_asks() {
        assert_eq!(
            refusal(&refs_ctx()).as_deref(),
            Some("secrets.ref_forbidden")
        );
        let mut unbound = refs_ctx().with_auth(identity("admin"));
        unbound.set_local_transport(true);
        unbound.set_unbound(true);
        assert_eq!(refusal(&unbound).as_deref(), Some("secrets.ref_forbidden"));
        let mut owner = refs_ctx().with_auth(identity("admin"));
        owner.set_local_transport(true);
        assert!(may_resolve(&owner).is_ok());
    }

    #[test]
    fn a_relayed_secret_ref_needs_ca_custody() {
        let mut relayed = refs_ctx();
        relayed.set_verified_caller(Some(identity("admin")));
        relayed.register_service(contract::mesh_relay::RelayingPeer("peer-a".into()));
        assert_eq!(refusal(&relayed).as_deref(), Some("secrets.ref_forbidden"));
        relayed.register_service(contract::mesh_relay::CaProven);
        assert!(may_resolve(&relayed).is_ok());
    }

    #[derive(Clone, Default)]
    struct Captured(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

    impl std::io::Write for Captured {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn every_resolution_attempt_is_audited() {
        use contract::SecretRefResolver as _;
        let captured = Captured::default();
        let writer = captured.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(move || writer.clone())
            .with_ansi(false)
            .finish();
        let _guard = tracing::subscriber::set_default(subscriber);
        let secret = utils::secret::SecretRef::parse("audit.probe.key").unwrap();
        let mut reader = refs_ctx();
        reader.set_verified_caller(Some(identity("read")));
        assert!(SecretRefs.resolve(&secret, &reader).await.is_err());
        let log = String::from_utf8(captured.0.lock().unwrap().clone()).unwrap();
        assert!(log.contains("secret ref resolve"), "{log}");
        assert!(log.contains("audit.probe.key"), "{log}");
        assert!(log.contains("permitted=false"), "{log}");
    }

    const VALUE_A: &str = "value-a-7f3k";
    const VALUE_B: &str = "value-b-9q2m";
    const BACKEND: &str = "fake-vault";
    const SCHEME: &str = "fv";

    struct FakeBackend {
        calls: std::sync::Mutex<Vec<String>>,
    }

    #[async_trait::async_trait]
    impl contract::secrets_backend::SecretsBackend for FakeBackend {
        fn name(&self) -> &str {
            BACKEND
        }
        async fn resolve(&self, ref_path: &str) -> anyhow::Result<String> {
            self.calls.lock().unwrap().push(ref_path.to_owned());
            Ok(format!("{VALUE_B}:{ref_path}"))
        }
        async fn item(&self, ref_path: &str) -> anyhow::Result<BTreeMap<String, String>> {
            Ok(BTreeMap::from([
                ("username".to_owned(), format!("user:{ref_path}")),
                ("password".to_owned(), VALUE_B.to_owned()),
            ]))
        }
        async fn schemes(&self) -> Vec<String> {
            vec![SCHEME.to_owned()]
        }
        async fn ref_scope(&self, ref_path: &str) -> anyhow::Result<Vec<String>> {
            let parts: Vec<String> = ref_path
                .strip_prefix("fv://")
                .ok_or_else(|| anyhow!("bad ref"))?
                .split('/')
                .map(str::to_owned)
                .collect();
            if parts.len() < 2 {
                bail!("bad ref");
            }
            Ok(parts[..2].to_vec())
        }
    }

    fn schemes() -> Vec<String> {
        vec![SCHEME.to_owned()]
    }

    async fn seed(allowlist: &str) {
        crate::secrets::write_secret(crate::secrets::SecretWriteArgs {
            name: "alpha".into(),
            backend: "inline".into(),
            value: Some(VALUE_A.into()),
            value_stdin: false,
            ref_path: None,
            description: None,
        })
        .await
        .expect("seed alpha");
        db::pool::Db::process()
            .write(|c| db::settings::set(c, &allowed_refs_setting(BACKEND), allowlist))
            .expect("seed allowlist");
    }

    static FAKE_BACKEND_SLOT: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    fn fake_backend() -> std::sync::Arc<FakeBackend> {
        let fake = std::sync::Arc::new(FakeBackend {
            calls: std::sync::Mutex::default(),
        });
        contract::secrets_backend::register_provider(std::sync::Arc::<FakeBackend>::clone(&fake))
            .expect("register fake");
        fake
    }

    fn uri(path: &str) -> InjectRef {
        InjectRef::Uri {
            scheme: SCHEME.into(),
            path: path.into(),
        }
    }

    #[test]
    fn template_parses_named_and_scheme_references() {
        let pieces = parse_template(
            "a={{ secret \"alpha\" }}\nb=\"fv://Vault-1/item-1/field\" c={{secret   \"x\"}}{{ nope }} xfv://no d={{ fv://v/i/g }}",
            &schemes(),
        )
        .unwrap();
        assert_eq!(
            pieces,
            vec![
                Piece::Text("a="),
                Piece::Ref(InjectRef::Name("alpha".into())),
                Piece::Text("\nb=\""),
                Piece::Ref(uri("fv://Vault-1/item-1/field")),
                Piece::Text("\" c="),
                Piece::Ref(InjectRef::Name("x".into())),
                Piece::Text("{{ nope }} xfv://no d="),
                Piece::Ref(uri("fv://v/i/g")),
            ]
        );
        assert_eq!(
            parse_template("op://v/i/f", &schemes()).unwrap(),
            vec![Piece::Text("op://v/i/f")]
        );
    }

    #[test]
    fn scheme_refs_stop_at_delimiters() {
        for (text, path) in [
            ("{\"k\":\"fv://v/i/f\"}", "fv://v/i/f"),
            ("(fv://v/i/f)", "fv://v/i/f"),
            ("[fv://v/i/f]", "fv://v/i/f"),
            ("fv://v/i/f,next", "fv://v/i/f"),
            ("fv://v/i/f;", "fv://v/i/f"),
            ("${fv://v/i/f}", "fv://v/i/f"),
            ("{{ fv://v/i/f }}", "fv://v/i/f"),
            ("{{fv://v/i/f}}", "fv://v/i/f"),
        ] {
            let pieces = parse_template(text, &schemes()).unwrap();
            let refs: Vec<&InjectRef> = pieces
                .iter()
                .filter_map(|p| match p {
                    Piece::Ref(r) => Some(r),
                    Piece::Text(_) => None,
                })
                .collect();
            assert_eq!(refs, vec![&uri(path)], "{text}");
        }
        assert_eq!(
            parse_template("{{ fv://v/i/f }}", &schemes()).unwrap(),
            vec![Piece::Ref(uri("fv://v/i/f"))]
        );
    }

    fn joined(pieces: &[Piece<'_>]) -> String {
        pieces
            .iter()
            .map(|p| match p {
                Piece::Text(t) => (*t).to_owned(),
                Piece::Ref(r) => format!("<{}>", r.label()),
            })
            .collect()
    }

    #[test]
    fn op_inject_style_template_renders_without_braces() {
        let pieces = parse_template(
            "db:\n  user: {{ fv://vault/db/user }}\n  pass: \"{{fv://vault/db/pass}}\"\n",
            &schemes(),
        )
        .unwrap();
        assert_eq!(
            joined(&pieces),
            "db:\n  user: <fv://vault/db/user>\n  pass: \"<fv://vault/db/pass>\"\n"
        );
    }

    #[test]
    fn braces_around_more_than_a_scheme_ref_error_with_position() {
        for (text, at) in [
            ("x\n {{ fv://v/i/hidden-f extra }}", "line 2, column 2"),
            ("{{ default fv://v/i/hidden-f }}", "line 1, column 1"),
        ] {
            let err = parse_template(text, &schemes()).unwrap_err().to_string();
            assert!(err.contains(at), "{text}: {err}");
            assert!(!err.contains("hidden-f"), "{err}");
        }
    }

    #[test]
    fn quadruple_brace_escapes_a_literal_double_brace() {
        let pieces = parse_template(
            "run: {{{{ secrets.TOKEN }} {{{{ secret \"alpha\" }} {{{{ fv://v/i/f }}",
            &schemes(),
        )
        .unwrap();
        assert_eq!(
            joined(&pieces),
            "run: {{ secrets.TOKEN }} {{ secret \"alpha\" }} {{ <fv://v/i/f> }}"
        );
    }

    #[test]
    fn batch_is_capped_by_count_and_bytes() {
        let at_cap: BTreeMap<String, String> = (0..MAX_BATCH_ENTRIES)
            .map(|n| (format!("K{n}"), "v".to_owned()))
            .collect();
        assert!(check_batch_size("", &at_cap).is_ok());
        let mut over = at_cap;
        over.insert("EXTRA".into(), "v".into());
        let err = check_batch_size("", &over).unwrap_err().to_string();
        assert!(err.contains("at most 500 entries"), "{err}");
        let big = BTreeMap::from([("K".to_owned(), "x".repeat(MAX_BATCH_BYTES))]);
        let err = check_batch_size("", &big).unwrap_err().to_string();
        assert!(err.contains("bytes"), "{err}");
        assert!(check_batch_size(&"x".repeat(MAX_BATCH_BYTES + 1), &BTreeMap::new()).is_err());
    }

    #[test]
    fn inject_refuses_a_peer_and_a_relay() {
        assert!(refuse_peer("inject", Some("node-a")).is_err());
        assert!(refuse_peer("inject", None).is_ok());
        assert!(refuse_relay(true).is_err());
        assert!(refuse_relay(false).is_ok());
        let m = inject_cli_command()
            .try_get_matches_from(["inject"])
            .expect("parse");
        let cfg = std::sync::Arc::new(contract::config::Config::sandboxed());
        let ctx = std::sync::Arc::new(contract::ToolCtx::new(cfg).with_peer("node-a"));
        let err = tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(inject_cli_run(
                &m,
                ctx,
                &tool_registry::INVENTORY_DISPATCHER,
            ))
            .unwrap_err()
            .to_string();
        assert!(err.contains("drop --peer"), "{err}");
    }

    #[test]
    fn malformed_secret_placeholders_error_with_position_not_content() {
        for (text, at) in [
            ("ok\n  {{ secret alpha-hidden }}", "line 2, column 3"),
            ("{{ secret \"alpha-hidden\" }", "line 1, column 1"),
            ("x {{secret\"alpha-hidden\"}}", "line 1, column 3"),
            ("{{ secret \"\" }}", "line 1, column 1"),
            ("{{ secrets.alpha-hidden }}", "line 1, column 1"),
            ("é {{ secret \"alpha-hidden", "line 1, column 3"),
        ] {
            let err = parse_template(text, &schemes()).unwrap_err().to_string();
            assert!(err.contains(at), "{text}: {err}");
            assert!(!err.contains("alpha-hidden"), "{err}");
        }
    }

    #[test]
    fn allowlist_matches_scope_segment_prefixes() {
        let allow = parse_allowlist(" vault-one , vault-two/item-a ,");
        assert_eq!(allow, vec!["vault-one", "vault-two/item-a"]);
        let scope = |s: &str| s.split('/').map(str::to_owned).collect::<Vec<_>>();
        assert!(allowed_by(&allow, &scope("vault-one/anything")));
        assert!(allowed_by(&allow, &scope("vault-two/item-a")));
        assert!(!allowed_by(&allow, &scope("vault-two/item-b")));
        assert!(!allowed_by(&allow, &scope("vault-two")));
        assert!(!allowed_by(&allow, &scope("vault-one-x/item")));
        assert!(!allowed_by(&[], &scope("vault-one/item")));
        assert!(!allowed_by(&allow, &[]));
        let err = authorize(
            BACKEND,
            &allow,
            "fv://vault-two/item-b/f",
            &scope("vault-two/item-b"),
        )
        .unwrap_err()
        .to_string();
        assert!(
            err.contains("outside the allowed refs for backend 'fake-vault'"),
            "{err}"
        );
        assert!(validate_allowlist(&allow).is_ok());
        assert!(validate_allowlist(&["vault one".into()]).is_err());
        assert!(validate_allowlist(&["vault/\titem".into()]).is_err());
        assert!(validate_allowlist(&["vault//item".into()]).is_err());
        assert!(validate_backend_name("bad.name").is_err());
        assert!(validate_backend_name("").is_err());
    }

    #[tokio::test]
    async fn template_renders_named_and_scheme_refs_deduplicating_lookups() {
        let dir = tempfile::tempdir().expect("tempdir");
        db::with_db_path(dir.path().join("orca.db"), async {
            seed("vault-one").await;
            let _slot = FAKE_BACKEND_SLOT.lock().await;
            let fake = fake_backend();
            let rendered = render_template(
                "A={{ secret \"alpha\" }} B=fv://vault-one/item/field B2=fv://vault-one/item/field",
            )
            .await;
            assert!(contract::secrets_backend::deregister_provider(BACKEND));
            assert_eq!(
                rendered.expect("render"),
                format!(
                    "A={VALUE_A} B={VALUE_B}:fv://vault-one/item/field B2={VALUE_B}:fv://vault-one/item/field"
                )
            );
            assert_eq!(fake.calls.lock().unwrap().len(), 1);
        })
        .await;
    }

    #[tokio::test]
    async fn batch_entries_render_with_one_shared_cache() {
        let dir = tempfile::tempdir().expect("tempdir");
        db::with_db_path(dir.path().join("orca.db"), async {
            seed("vault-one").await;
            let _slot = FAKE_BACKEND_SLOT.lock().await;
            let fake = fake_backend();
            let cfg = std::sync::Arc::new(contract::config::Config::sandboxed());
            let ctx = contract::ToolCtx::new(cfg);
            let entries = BTreeMap::from([
                ("A".to_owned(), "fv://vault-one/item/f".to_owned()),
                ("B".to_owned(), "x=fv://vault-one/item/f".to_owned()),
                ("C".to_owned(), "{{ secret \"alpha\" }}".to_owned()),
            ]);
            let report = render_request("", &entries, &ctx).await;
            assert!(contract::secrets_backend::deregister_provider(BACKEND));
            let report = report.expect("batch");
            assert_eq!(
                report.entries["A"],
                format!("{VALUE_B}:fv://vault-one/item/f")
            );
            assert_eq!(
                report.entries["B"],
                format!("x={VALUE_B}:fv://vault-one/item/f")
            );
            assert_eq!(report.entries["C"], VALUE_A);
            assert_eq!(fake.calls.lock().unwrap().len(), 1);
        })
        .await;
    }

    #[tokio::test]
    async fn unknown_and_disallowed_references_error_without_values() {
        let dir = tempfile::tempdir().expect("tempdir");
        db::with_db_path(dir.path().join("orca.db"), async {
            seed("vault-one,vault-two/item-a").await;
            let _slot = FAKE_BACKEND_SLOT.lock().await;
            let fake = fake_backend();
            crate::secrets::write_secret(crate::secrets::SecretWriteArgs {
                name: "external".into(),
                backend: BACKEND.into(),
                value: None,
                value_stdin: false,
                ref_path: Some("fv://vault-x/item/field".into()),
                description: None,
            })
            .await
            .expect("seed external");
            let unknown = render_template("{{ secret \"alpha\" }} {{ secret \"missing\" }}")
                .await
                .unwrap_err()
                .to_string();
            let other_vault = render_template("{{ secret \"alpha\" }} fv://vault-x/item/field")
                .await
                .unwrap_err()
                .to_string();
            let other_item = render_template("fv://vault-one/i/f fv://vault-two/item-b/field")
                .await
                .unwrap_err()
                .to_string();
            let named_external = render_template("{{ secret \"external\" }}")
                .await
                .unwrap_err()
                .to_string();
            let item_refused = read_item("fv://vault-two/item-b")
                .await
                .unwrap_err()
                .to_string();
            assert!(contract::secrets_backend::deregister_provider(BACKEND));
            assert!(
                unknown.contains("no orca secret named 'missing'"),
                "{unknown}"
            );
            assert!(unknown.contains("orca secrets upsert missing"), "{unknown}");
            for err in [&other_vault, &item_refused, &named_external] {
                assert!(
                    err.contains("outside the allowed refs for backend 'fake-vault'"),
                    "{err}"
                );
            }
            assert!(other_item.contains("'vault-two/item-b'"), "{other_item}");
            assert!(
                named_external.contains("'vault-x/item'"),
                "{named_external}"
            );
            for err in [
                &unknown,
                &other_vault,
                &other_item,
                &item_refused,
                &named_external,
            ] {
                assert!(!err.contains(VALUE_A) && !err.contains(VALUE_B), "{err}");
            }
            assert!(
                !fake
                    .calls
                    .lock()
                    .unwrap()
                    .iter()
                    .any(|r| r.contains("vault-x") || r.contains("item-b"))
            );
        })
        .await;
    }

    #[tokio::test]
    async fn item_returns_every_field_for_an_allowed_item() {
        let dir = tempfile::tempdir().expect("tempdir");
        db::with_db_path(dir.path().join("orca.db"), async {
            seed("vault-two/item-a").await;
            let _slot = FAKE_BACKEND_SLOT.lock().await;
            let _fake = fake_backend();
            let fields = read_item("fv://vault-two/item-a").await;
            let unknown_scheme = read_item("zz://vault-two/item-a").await.is_err();
            assert!(contract::secrets_backend::deregister_provider(BACKEND));
            let fields = fields.expect("item");
            assert_eq!(fields["password"], VALUE_B);
            assert_eq!(fields["username"], "user:fv://vault-two/item-a");
            assert!(unknown_scheme);
        })
        .await;
    }

    #[test]
    fn env_file_parses_expands_and_rejects_bad_lines() {
        let lookup = |k: &str| (k == "APP_VAULT").then(|| "vault-one".to_owned());
        let parsed = parse_env_file(
            "# comment\n\nexport TOKEN=fv://${APP_VAULT}/item/field # trailing\nNAMED=\"{{ secret \\\"alpha\\\" }}\"  # note\nPLAIN='x ${APP_VAULT} $y' # c\nHASH=a#b\n",
            lookup,
        )
        .expect("parse");
        assert_eq!(
            parsed,
            vec![
                ("TOKEN".into(), "fv://vault-one/item/field".into()),
                ("NAMED".into(), "{{ secret \"alpha\" }}".into()),
                ("PLAIN".into(), "x ${APP_VAULT} $y".into()),
                ("HASH".into(), "a#b".into()),
            ]
        );
        let malformed = parse_env_file("BAD=\"{{ secret hunter2 }}\"", lookup).expect("parse");
        let err = parse_template(&malformed[0].1, &schemes())
            .unwrap_err()
            .to_string();
        assert!(err.contains("line 1, column 1"), "{err}");
        assert!(!err.contains("hunter2"), "{err}");
        let missing = parse_env_file("A=fv://${UNSET_VAR}/i/f", lookup)
            .unwrap_err()
            .to_string();
        assert!(
            missing.contains("line 1") && missing.contains("UNSET_VAR"),
            "{missing}"
        );
        let no_eq = parse_env_file("ok=1\nhunter2-literal", lookup)
            .unwrap_err()
            .to_string();
        assert!(no_eq.contains("line 2"), "{no_eq}");
        assert!(!no_eq.contains("hunter2"), "{no_eq}");
        assert!(parse_env_file("1BAD=x", lookup).is_err());
        let dup = parse_env_file("A=1\nA=2", lookup).unwrap_err().to_string();
        assert!(dup.contains("line 2") && dup.contains("duplicate"), "{dup}");
        let bare = parse_env_file("A=$APP_VAULT", lookup)
            .unwrap_err()
            .to_string();
        assert!(bare.contains("${NAME}"), "{bare}");
        assert!(parse_env_file("A=\"x\" junk", lookup).is_err());
        assert!(parse_env_file("A='open", lookup).is_err());
        assert!(parse_env_file("A=\"open", lookup).is_err());
    }

    #[test]
    fn plain_values_are_not_sent_for_resolution() {
        assert!(needs_resolution("fv://v/i/f"));
        assert!(needs_resolution("{{ secret \"a\" }}"));
        assert!(!needs_resolution("plain value"));
        assert!(!needs_resolution("://nothing"));
    }

    #[test]
    fn run_refuses_a_peer() {
        assert!(refuse_peer("run", Some("node-a")).is_err());
        assert!(refuse_peer("run", None).is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn child_gets_env_file_values_and_never_orca_or_op_credentials() {
        let command: Vec<String> = [
            "sh",
            "-c",
            "env | grep -E '^(OP|ORCA)_' | grep -qv '^ORCA_TEST_SECRET=' && exit 5; [ -n \"$PATH\" ] || exit 6; [ \"$ORCA_TEST_SECRET\" = \"$1\" ] && exit 7; exit 3",
            "sh",
            VALUE_A,
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        let orca = contract::config::OrcaEnv {
            path: Some("/usr/bin:/bin".into()),
            token: Some(Secret::new("orca-token".to_owned())),
            op_bin: Some("/opt/op".into()),
            ..contract::config::OrcaEnv::default()
        };
        let ambient = || orca.secrets_run_child_env();
        let env = vec![(
            "ORCA_TEST_SECRET".to_owned(),
            Secret::new(VALUE_A.to_owned()),
        )];
        let out = child_command(&command, &env, ambient())
            .unwrap()
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(7));
        let wrong = vec![(
            "ORCA_TEST_SECRET".to_owned(),
            Secret::new("other".to_owned()),
        )];
        let out = child_command(&command, &wrong, ambient())
            .unwrap()
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(3));
        assert!(child_command(&[], &env, ChildEnv::default()).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn out_file_is_0600_and_replaces_a_symlink_without_following_it() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().expect("tempdir");
        let victim = dir.path().join("victim");
        std::fs::write(&victim, "untouched").unwrap();
        let out = dir.path().join("rendered");
        std::os::unix::fs::symlink(&victim, &out).unwrap();
        write_rendered(Some(&out), VALUE_A).unwrap();
        let meta = std::fs::symlink_metadata(&out).unwrap();
        assert!(meta.file_type().is_file());
        assert_eq!(meta.permissions().mode() & 0o777, 0o600);
        assert_eq!(std::fs::read_to_string(&out).unwrap(), VALUE_A);
        assert_eq!(std::fs::read_to_string(&victim).unwrap(), "untouched");
    }

    #[test]
    fn run_cli_requires_env_file_and_a_command_after_double_dash() {
        let m = run_cli_command()
            .try_get_matches_from(["run", "--env-file", "x.env", "--", "app", "--flag"])
            .expect("parse");
        let command: Vec<&String> = m.get_many::<String>(COMMAND).unwrap().collect();
        assert_eq!(command, ["app", "--flag"]);
        assert!(
            run_cli_command()
                .try_get_matches_from(["run", "--", "app"])
                .is_err()
        );
        assert!(
            run_cli_command()
                .try_get_matches_from(["run", "--env-file", "x.env"])
                .is_err()
        );
    }

    #[test]
    fn new_verbs_are_admin_and_allowlist_writes_super_admin() {
        use contract::OrcaToolDef;
        assert_eq!(<SecretInject as OrcaToolDef>::REQUIRED_ROLE, "admin");
        assert_eq!(<SecretItem as OrcaToolDef>::REQUIRED_ROLE, "admin");
        assert_eq!(
            <SecretAllowedRefsDetail as OrcaToolDef>::REQUIRED_ROLE,
            "admin"
        );
        assert_eq!(
            <SecretAllowedRefsUpdate as OrcaToolDef>::REQUIRED_ROLE,
            "super-admin"
        );
        const { assert!(!<SecretInject as OrcaToolDef>::DATA_MUTATION) };
        const { assert!(!<SecretInject as OrcaToolDef>::EXECUTE_GATED) };
        const { assert!(!<SecretItem as OrcaToolDef>::DATA_MUTATION) };
        const { assert!(!<SecretAllowedRefsUpdate as OrcaToolDef>::DATA_MUTATION) };
        const { assert!(!<SecretAllowedRefsUpdate as OrcaToolDef>::REMOTE_OK) };
        const { assert!(<SecretAllowedRefsUpdate as OrcaToolDef>::EXECUTE_GATED) };
    }
}
