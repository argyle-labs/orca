use contract::OrcaError;
use contract::resource::Method;

#[orca::object(
    args,
    copy,
    eq,
    ord,
    rename_all = "snake_case",
    description = "A resource another mesh may be granted. Sign-in, credentials, secrets, tier and repair have no variant, so they can never be granted."
)]
pub enum Grantable {
    Workloads,
    Titles,
    Shares,
    Systems,
    Backups,
}

#[orca::object(
    args,
    copy,
    eq,
    ord,
    rename_all = "snake_case",
    description = "What a grant allows: `read` lists, gets and watches; `use` mounts or consumes; `call` runs writes on the home mesh."
)]
pub enum GrantVerb {
    Read,
    Use,
    Call,
}

#[orca::object(
    copy,
    eq,
    ord,
    description = "One scope of a grant: a verb on a resource, written `verb:resource`."
)]
pub struct GrantScope {
    pub verb: GrantVerb,
    pub resource: Grantable,
}

pub const NEVER_GRANTABLE: &[&str] = &[
    "sign_in",
    "signin",
    "auth",
    "sessions",
    "tokens",
    "users",
    "credentials",
    "secrets",
    "tier",
    "repair",
    "remediation",
    "meshes",
];

pub const DEFAULT_SCOPES: [GrantScope; 3] = [
    GrantScope {
        verb: GrantVerb::Read,
        resource: Grantable::Workloads,
    },
    GrantScope {
        verb: GrantVerb::Read,
        resource: Grantable::Systems,
    },
    GrantScope {
        verb: GrantVerb::Read,
        resource: Grantable::Titles,
    },
];

impl Grantable {
    pub fn granted(name: &str) -> Result<Self, OrcaError> {
        let name = name.trim().to_ascii_lowercase();
        if NEVER_GRANTABLE.contains(&name.as_str()) {
            return Err(
                OrcaError::forbidden(format!("`{name}` can never be federated"))
                    .with_code("federation.ungrantable"),
            );
        }
        Self::parse(&name).map_err(|_| {
            OrcaError::invalid(format!("`{name}` is not a grantable resource"))
                .with_code("federation.unknown_resource")
        })
    }
}

impl GrantVerb {
    #[must_use]
    pub const fn for_method(method: Method) -> Self {
        match method {
            Method::List | Method::Get => Self::Read,
            Method::Create
            | Method::Patch
            | Method::BulkPatch
            | Method::Delete
            | Method::Upsert => Self::Call,
        }
    }

    fn named(verb: &str) -> Result<Self, OrcaError> {
        let verb = verb.trim();
        Self::parse(verb).map_err(|_| {
            OrcaError::invalid(format!("`{verb}` is not a grant verb"))
                .with_code("federation.unknown_verb")
        })
    }
}

impl GrantScope {
    pub fn parse(spec: &str) -> Result<Self, OrcaError> {
        let (verb, resource) = spec.split_once(':').ok_or_else(|| {
            OrcaError::invalid(format!("`{spec}` is not `verb:resource`"))
                .with_code("federation.bad_scope")
        })?;
        let resource = Grantable::granted(resource)?;
        Ok(Self {
            verb: GrantVerb::named(verb)?,
            resource,
        })
    }
}

pub fn parse_scope(spec: &str) -> Result<GrantScope, String> {
    GrantScope::parse(spec).map_err(|e| e.to_string())
}

pub fn parse_scopes<'a>(
    specs: impl IntoIterator<Item = &'a str>,
) -> Result<Vec<GrantScope>, OrcaError> {
    let mut scopes = specs
        .into_iter()
        .map(GrantScope::parse)
        .collect::<Result<Vec<_>, _>>()?;
    scopes.sort();
    scopes.dedup();
    Ok(scopes)
}

#[must_use]
pub fn allows(scopes: &[GrantScope], resource: Grantable, verb: GrantVerb) -> bool {
    scopes
        .iter()
        .any(|s| s.resource == resource && s.verb == verb)
}

pub fn ensure_watchable(scopes: &[GrantScope]) -> Result<(), OrcaError> {
    scopes
        .iter()
        .find(|s| {
            s.verb == GrantVerb::Read
                && !plugin_toolkit::tool_registry::federation::watched(s.resource.as_str())
        })
        .map_or(Ok(()), |s| {
            Err(OrcaError::invalid(format!(
                "`{}` publishes no watch, so it cannot be granted for reading",
                s.resource.as_str()
            ))
            .with_code("federation.unwatched"))
        })
}

#[orca::object(
    copy,
    eq,
    rename_all = "snake_case",
    description = "A write sent to a row's home mesh."
)]
pub enum HomeVerb {
    Create,
    Patch,
    Delete,
}

impl HomeVerb {
    #[must_use]
    pub const fn from_method(method: Method) -> Option<Self> {
        match method {
            Method::Create => Some(Self::Create),
            Method::Patch => Some(Self::Patch),
            Method::Delete => Some(Self::Delete),
            Method::List | Method::Get | Method::BulkPatch | Method::Upsert => None,
        }
    }

    #[must_use]
    pub const fn method(self) -> Method {
        match self {
            Self::Create => Method::Create,
            Self::Patch => Method::Patch,
            Self::Delete => Method::Delete,
        }
    }
}
