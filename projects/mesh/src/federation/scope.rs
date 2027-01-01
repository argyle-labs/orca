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
pub struct Scope {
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

pub const DEFAULT_SCOPES: [Scope; 3] = [
    Scope {
        verb: GrantVerb::Read,
        resource: Grantable::Workloads,
    },
    Scope {
        verb: GrantVerb::Read,
        resource: Grantable::Systems,
    },
    Scope {
        verb: GrantVerb::Read,
        resource: Grantable::Titles,
    },
];

impl Grantable {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Workloads => "workloads",
            Self::Titles => "titles",
            Self::Shares => "shares",
            Self::Systems => "systems",
            Self::Backups => "backups",
        }
    }

    pub fn parse(name: &str) -> Result<Self, OrcaError> {
        let name = name.trim().to_ascii_lowercase();
        if NEVER_GRANTABLE.contains(&name.as_str()) {
            return Err(
                OrcaError::forbidden(format!("`{name}` can never be federated"))
                    .with_code("federation.ungrantable"),
            );
        }
        [
            Self::Workloads,
            Self::Titles,
            Self::Shares,
            Self::Systems,
            Self::Backups,
        ]
        .into_iter()
        .find(|g| g.as_str() == name)
        .ok_or_else(|| {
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
            Method::Create | Method::Patch | Method::BulkPatch | Method::Delete => Self::Call,
        }
    }

    fn parse(verb: &str) -> Result<Self, OrcaError> {
        match verb.trim() {
            "read" => Ok(Self::Read),
            "use" => Ok(Self::Use),
            "call" => Ok(Self::Call),
            other => Err(OrcaError::invalid(format!("`{other}` is not a grant verb"))
                .with_code("federation.unknown_verb")),
        }
    }
}

impl Scope {
    pub fn parse(spec: &str) -> Result<Self, OrcaError> {
        let (verb, resource) = spec.split_once(':').ok_or_else(|| {
            OrcaError::invalid(format!("`{spec}` is not `verb:resource`"))
                .with_code("federation.bad_scope")
        })?;
        let resource = Grantable::parse(resource)?;
        Ok(Self {
            verb: GrantVerb::parse(verb)?,
            resource,
        })
    }
}

pub fn parse_scope(spec: &str) -> Result<Scope, String> {
    Scope::parse(spec).map_err(|e| e.to_string())
}

pub fn parse_scopes<'a>(specs: impl IntoIterator<Item = &'a str>) -> Result<Vec<Scope>, OrcaError> {
    let mut scopes = specs
        .into_iter()
        .map(Scope::parse)
        .collect::<Result<Vec<_>, _>>()?;
    scopes.sort();
    scopes.dedup();
    Ok(scopes)
}

#[must_use]
pub fn allows(scopes: &[Scope], resource: Grantable, verb: GrantVerb) -> bool {
    scopes
        .iter()
        .any(|s| s.resource == resource && s.verb == verb)
}

pub fn ensure_watchable(scopes: &[Scope]) -> Result<(), OrcaError> {
    match scopes.iter().find(|s| {
        s.verb == GrantVerb::Read
            && !plugin_toolkit::tool_registry::federation::watched(s.resource.as_str())
    }) {
        Some(s) => Err(OrcaError::invalid(format!(
            "`{}` publishes no watch, so it cannot be granted for reading",
            s.resource.as_str()
        ))
        .with_code("federation.unwatched")),
        None => Ok(()),
    }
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
            Method::List | Method::Get | Method::BulkPatch => None,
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
