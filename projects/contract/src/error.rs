use std::fmt;

use crate::ErrorCode;

#[orca_macros::object(
    copy,
    eq,
    hash,
    rename_all = "snake_case",
    description = "Stable classification of a failure mode. Drives HTTP status / CLI exit code / MCP error envelope. ADD new variants here — do NOT introduce parallel taxonomies elsewhere."
)]
pub enum ErrorKind {
    NotFound,
    Invalid,
    Unauthorized,
    Forbidden,
    Conflict,
    Unprocessable,
    Timeout,
    RateLimited,
    Unavailable,
    Internal,
}

impl ErrorKind {
    #[must_use]
    pub const fn http_status(self) -> u16 {
        match self {
            Self::NotFound => 404,
            Self::Invalid => 400,
            Self::Unauthorized => 401,
            Self::Forbidden => 403,
            Self::Conflict => 409,
            Self::Unprocessable => 422,
            Self::Timeout => 504,
            Self::RateLimited => 429,
            Self::Unavailable => 503,
            Self::Internal => 500,
        }
    }

    #[must_use]
    pub const fn cli_exit_code(self) -> i32 {
        match self {
            Self::NotFound => 66,
            Self::Invalid => 64,
            Self::Unauthorized | Self::Forbidden => 77,
            Self::Conflict => 73,
            Self::Unprocessable => 65,
            Self::Timeout | Self::RateLimited => 75,
            Self::Unavailable => 69,
            Self::Internal => 70,
        }
    }
}

#[orca_macros::object(
    verbatim,
    no_clone,
    description = "The body of every failed `/api/v1` call. `kind` is the broad bucket and sets the HTTP status; `code` is the stable reason a client branches on."
)]
pub struct OrcaError {
    pub kind: ErrorKind,
    pub message: String,
    #[orca(
        optional,
        description = "Stable error code for client matching (e.g. `\"secrets.backend_missing\"`). `kind` is the broad bucket; `code` is the specific reason."
    )]
    pub code: Option<ErrorCode>,
    #[orca(
        optional,
        description = "Caller-correlatable context (request id, tool name) — populated by the surface layer (axum middleware / cli wrapper / mcp handler)."
    )]
    pub context: Option<Box<str>>,
    #[orca(
        optional,
        description = "The argument the failure is about, as a dotted path into the request body, when there is one."
    )]
    pub field: Option<String>,
    #[orca(
        optional,
        description = "How to unblock the failure, when the tool knows. Carried intact through REST, MCP, and plugin transport rather than flattened to text."
    )]
    pub remediation: Option<Box<crate::remediation::Remediation>>,
    #[orca(
        optional,
        description = "Why a refusal was made. It reaches a caller only through `ApiError`, and only for admins and super-admins."
    )]
    #[orca(skip_serializing)]
    pub detail: Option<Box<str>>,
}

impl OrcaError {
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        let message = message.into();
        tracing::error!(
            error.kind = kind.as_str(),
            error.message = %message,
            "OrcaError",
        );
        Self {
            kind,
            message,
            code: None,
            context: None,
            field: None,
            remediation: None,
            detail: None,
        }
    }

    #[must_use]
    pub fn with_detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = Some(detail.into().into_boxed_str());
        self
    }

    pub fn blocked(
        reason_code: impl Into<ErrorCode>,
        detail: impl Into<String>,
        remediation: impl Into<crate::remediation::Remediation>,
    ) -> Self {
        Self::unavailable(detail)
            .with_code(reason_code)
            .with_remediation(remediation)
    }

    #[must_use]
    pub fn with_remediation(
        mut self,
        remediation: impl Into<crate::remediation::Remediation>,
    ) -> Self {
        self.remediation = Some(Box::new(remediation.into()));
        self
    }

    #[must_use]
    pub fn with_code(mut self, code: impl Into<ErrorCode>) -> Self {
        self.code = Some(code.into());
        self
    }

    #[must_use]
    pub fn with_field(mut self, field: impl Into<String>) -> Self {
        self.field = Some(field.into());
        self
    }

    #[must_use]
    pub fn with_context(mut self, context: impl Into<String>) -> Self {
        self.context = Some(context.into().into_boxed_str());
        self
    }

    #[must_use]
    pub fn reported(error: Option<Self>, context: impl Into<String>) -> Self {
        error
            .unwrap_or_else(|| Self::internal("the privileged helper gave no reason"))
            .with_context(context)
    }

    #[must_use]
    pub fn invalid_field(field: impl Into<String>, problem: impl Into<String>) -> anyhow::Error {
        Self::invalid(problem)
            .with_code(ErrorCode::ArgsInvalid)
            .with_field(field)
            .into()
    }

    pub fn not_found(msg: impl Into<String>) -> Self {
        Self::new(ErrorKind::NotFound, msg)
    }
    pub fn invalid(msg: impl Into<String>) -> Self {
        Self::new(ErrorKind::Invalid, msg)
    }
    pub fn unauthorized(msg: impl Into<String>) -> Self {
        Self::new(ErrorKind::Unauthorized, msg)
    }
    pub fn forbidden(msg: impl Into<String>) -> Self {
        Self::new(ErrorKind::Forbidden, msg)
    }
    pub fn conflict(msg: impl Into<String>) -> Self {
        Self::new(ErrorKind::Conflict, msg)
    }
    pub fn unprocessable(msg: impl Into<String>) -> Self {
        Self::new(ErrorKind::Unprocessable, msg)
    }
    pub fn timeout(msg: impl Into<String>) -> Self {
        Self::new(ErrorKind::Timeout, msg)
    }
    pub fn rate_limited(msg: impl Into<String>) -> Self {
        Self::new(ErrorKind::RateLimited, msg)
    }
    pub fn unavailable(msg: impl Into<String>) -> Self {
        Self::new(ErrorKind::Unavailable, msg)
    }
    pub fn internal(msg: impl Into<String>) -> Self {
        Self::new(ErrorKind::Internal, msg)
    }
}

impl fmt::Display for OrcaError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.kind.as_str(), self.message)?;
        if let Some(r) = &self.remediation {
            write!(f, "\n{r}")?;
        }
        Ok(())
    }
}

impl std::error::Error for OrcaError {}

impl From<anyhow::Error> for OrcaError {
    fn from(e: anyhow::Error) -> Self {
        Self::new(ErrorKind::Internal, format!("{e:#}"))
    }
}

const IO_ERROR_KINDS: &[(std::io::ErrorKind, ErrorKind)] = &[
    (std::io::ErrorKind::NotFound, ErrorKind::NotFound),
    (std::io::ErrorKind::PermissionDenied, ErrorKind::Forbidden),
    (std::io::ErrorKind::TimedOut, ErrorKind::Timeout),
    (
        std::io::ErrorKind::ConnectionRefused,
        ErrorKind::Unavailable,
    ),
    (std::io::ErrorKind::ConnectionReset, ErrorKind::Unavailable),
    (
        std::io::ErrorKind::ConnectionAborted,
        ErrorKind::Unavailable,
    ),
    (std::io::ErrorKind::HostUnreachable, ErrorKind::Unavailable),
    (
        std::io::ErrorKind::NetworkUnreachable,
        ErrorKind::Unavailable,
    ),
    (std::io::ErrorKind::InvalidInput, ErrorKind::Invalid),
    (std::io::ErrorKind::InvalidData, ErrorKind::Invalid),
    (std::io::ErrorKind::AlreadyExists, ErrorKind::Conflict),
];

impl From<std::io::Error> for OrcaError {
    fn from(e: std::io::Error) -> Self {
        let kind = IO_ERROR_KINDS
            .iter()
            .find(|(io, _)| *io == e.kind())
            .map_or(ErrorKind::Internal, |&(_, kind)| kind);
        Self::new(kind, e.to_string())
    }
}

impl From<serde_json::Error> for OrcaError {
    fn from(e: serde_json::Error) -> Self {
        Self::new(ErrorKind::Invalid, format!("json: {e}"))
    }
}

impl From<&str> for OrcaError {
    fn from(s: &str) -> Self {
        Self::new(ErrorKind::Internal, s)
    }
}

impl From<String> for OrcaError {
    fn from(s: String) -> Self {
        Self::new(ErrorKind::Internal, s)
    }
}

pub type OrcaResult<T> = Result<T, OrcaError>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kind_status_codes_are_distinct_enough() {
        assert_eq!(ErrorKind::NotFound.http_status(), 404);
        assert_eq!(ErrorKind::Invalid.http_status(), 400);
        assert_eq!(ErrorKind::Internal.http_status(), 500);
    }

    #[test]
    fn anyhow_conversion_defaults_to_internal() {
        let e: OrcaError = anyhow::anyhow!("boom").into();
        assert_eq!(e.kind, ErrorKind::Internal);
        assert_eq!(e.message, "boom");
    }

    #[test]
    fn anyhow_conversion_keeps_the_full_context_chain() {
        let io = std::io::Error::new(std::io::ErrorKind::HostUnreachable, "No route to host");
        let e: OrcaError = anyhow::Error::new(io)
            .context("connect 10.0.0.5:7443")
            .into();
        assert_eq!(e.message, "connect 10.0.0.5:7443: No route to host");
    }

    #[test]
    fn io_not_found_maps_to_kind_not_found() {
        let io = std::io::Error::new(std::io::ErrorKind::NotFound, "no such file");
        let e: OrcaError = io.into();
        assert_eq!(e.kind, ErrorKind::NotFound);
    }

    #[test]
    fn display_includes_kind_and_message() {
        let e = OrcaError::invalid("bad input");
        assert_eq!(format!("{e}"), "invalid: bad input");
    }

    #[test]
    fn every_kind_round_trips_through_serde_and_lookup_tables() {
        for k in [
            ErrorKind::NotFound,
            ErrorKind::Invalid,
            ErrorKind::Unauthorized,
            ErrorKind::Forbidden,
            ErrorKind::Conflict,
            ErrorKind::Unprocessable,
            ErrorKind::Timeout,
            ErrorKind::RateLimited,
            ErrorKind::Unavailable,
            ErrorKind::Internal,
        ] {
            let s = serde_json::to_string(&k).unwrap();
            let back: ErrorKind = serde_json::from_str(&s).unwrap();
            assert_eq!(k, back);
            assert_eq!(format!("\"{}\"", k.as_str()), s);
            assert!((400..=599).contains(&k.http_status()));
            assert!((64..=78).contains(&k.cli_exit_code()));
        }
    }

    #[test]
    fn every_constructor_sets_matching_kind() {
        assert_eq!(OrcaError::not_found("x").kind, ErrorKind::NotFound);
        assert_eq!(OrcaError::invalid("x").kind, ErrorKind::Invalid);
        assert_eq!(OrcaError::unauthorized("x").kind, ErrorKind::Unauthorized);
        assert_eq!(OrcaError::forbidden("x").kind, ErrorKind::Forbidden);
        assert_eq!(OrcaError::conflict("x").kind, ErrorKind::Conflict);
        assert_eq!(OrcaError::timeout("x").kind, ErrorKind::Timeout);
        assert_eq!(OrcaError::unavailable("x").kind, ErrorKind::Unavailable);
        assert_eq!(OrcaError::internal("x").kind, ErrorKind::Internal);
    }

    #[test]
    fn io_error_kind_mapping_covers_each_branch() {
        let unmapped = [(std::io::ErrorKind::WriteZero, ErrorKind::Internal)];
        for (io_kind, expected) in IO_ERROR_KINDS.iter().chain(&unmapped) {
            let io = std::io::Error::new(*io_kind, "x");
            let e: OrcaError = io.into();
            assert_eq!(e.kind, *expected, "{io_kind:?}");
        }
    }

    #[test]
    fn serde_json_error_maps_to_invalid_with_prefixed_message() {
        let json_err = serde_json::from_str::<u32>("not a number").unwrap_err();
        let e: OrcaError = json_err.into();
        assert_eq!(e.kind, ErrorKind::Invalid);
        assert!(e.message.starts_with("json:"));
    }

    #[test]
    fn str_and_string_conversions_default_to_internal() {
        let from_str: OrcaError = "oops".into();
        assert_eq!(from_str.kind, ErrorKind::Internal);
        assert_eq!(from_str.message, "oops");

        let from_string: OrcaError = String::from("bang").into();
        assert_eq!(from_string.kind, ErrorKind::Internal);
        assert_eq!(from_string.message, "bang");
    }

    #[test]
    fn error_trait_is_implemented_for_dyn_error_use() {
        let e = OrcaError::invalid("x");
        let dyn_err: &dyn std::error::Error = &e;
        assert_eq!(dyn_err.to_string(), "invalid: x");
    }

    #[test]
    fn json_serialization_omits_none_fields_and_includes_set_fields() {
        let plain = OrcaError::not_found("x");
        let s = serde_json::to_string(&plain).unwrap();
        assert!(!s.contains("code"));
        assert!(!s.contains("context"));

        let full = OrcaError::not_found("x").with_code("c").with_context("ctx");
        let s = serde_json::to_string(&full).unwrap();
        assert!(s.contains("\"code\":\"c\""));
        assert!(s.contains("\"context\":\"ctx\""));
    }

    #[test]
    fn blocked_error_round_trips_remediation_and_renders_steps() {
        let e = OrcaError::blocked(
            "x.disabled",
            "service off",
            crate::ManualSteps::new("no API").step("Turn it on", "in the web UI"),
        );
        let v = serde_json::to_value(&e).unwrap();
        assert_eq!(v["kind"], "unavailable");
        assert_eq!(v["code"], "x.disabled");
        assert_eq!(v["remediation"]["steps"][0]["title"], "Turn it on");
        let back: OrcaError = serde_json::from_value(v).unwrap();
        assert!(back.remediation.is_some());
        let text = back.to_string();
        assert!(text.starts_with("unavailable: service off\nManual steps required: no API"));
        assert!(text.contains("  1. Turn it on"));
    }

    #[test]
    fn with_code_and_context_attach() {
        let e = OrcaError::not_found("missing")
            .with_code(ErrorCode::SecretsNotFound)
            .with_context("req-abc");
        assert_eq!(e.code, Some(ErrorCode::SecretsNotFound));
        assert_eq!(e.context.as_deref(), Some("req-abc"));
    }
}
