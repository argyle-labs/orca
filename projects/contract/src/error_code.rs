#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ErrorCode {
    ActionUnknown,
    ActivitiesNotFound,
    AlertsNotFound,
    ArgsConflict,
    ArgsInvalid,
    ArgsSwitchSpelling,
    AuthForbidden,
    AuthRequired,
    CacheWarming,
    ChangesRequired,
    ConfirmationMismatch,
    CredentialCallerRequired,
    DevicesNotFound,
    FilterRequired,
    LogUnknownSubject,
    MethodUndeclared,
    ModelsNotFound,
    PlanCallerRequired,
    PlanExpired,
    PlanRefused,
    PlanRoutingChanged,
    PlanStale,
    PlanTokenExpired,
    PluginReinstallLoop,
    PluginUpdateUnwired,
    RouteNotFound,
    SecretsNotFound,
    SecretsRefForbidden,
    SecretsResolverMissing,
    SharesNotFound,
    TitlesNotFound,
    ToolLocalOnly,
    ToolUnknown,
    UsersNotFound,
    ViewNotImplemented,
    WorkloadsNotFound,
    Other(String),
}

static KNOWN: [ErrorCode; 36] = [
    ErrorCode::ActionUnknown,
    ErrorCode::ActivitiesNotFound,
    ErrorCode::AlertsNotFound,
    ErrorCode::ArgsConflict,
    ErrorCode::ArgsInvalid,
    ErrorCode::ArgsSwitchSpelling,
    ErrorCode::AuthForbidden,
    ErrorCode::AuthRequired,
    ErrorCode::CacheWarming,
    ErrorCode::ChangesRequired,
    ErrorCode::ConfirmationMismatch,
    ErrorCode::CredentialCallerRequired,
    ErrorCode::DevicesNotFound,
    ErrorCode::FilterRequired,
    ErrorCode::LogUnknownSubject,
    ErrorCode::MethodUndeclared,
    ErrorCode::ModelsNotFound,
    ErrorCode::PlanCallerRequired,
    ErrorCode::PlanExpired,
    ErrorCode::PlanRefused,
    ErrorCode::PlanRoutingChanged,
    ErrorCode::PlanStale,
    ErrorCode::PlanTokenExpired,
    ErrorCode::PluginReinstallLoop,
    ErrorCode::PluginUpdateUnwired,
    ErrorCode::RouteNotFound,
    ErrorCode::SecretsNotFound,
    ErrorCode::SecretsRefForbidden,
    ErrorCode::SecretsResolverMissing,
    ErrorCode::SharesNotFound,
    ErrorCode::TitlesNotFound,
    ErrorCode::ToolLocalOnly,
    ErrorCode::ToolUnknown,
    ErrorCode::UsersNotFound,
    ErrorCode::ViewNotImplemented,
    ErrorCode::WorkloadsNotFound,
];

impl ErrorCode {
    #[must_use]
    pub fn as_str(&self) -> &str {
        match self {
            Self::ActionUnknown => "action.unknown",
            Self::ActivitiesNotFound => "activities.not_found",
            Self::AlertsNotFound => "alerts.not_found",
            Self::ArgsConflict => "args.conflict",
            Self::ArgsInvalid => "args.invalid",
            Self::ArgsSwitchSpelling => "args.switch_spelling",
            Self::AuthForbidden => "auth.forbidden",
            Self::AuthRequired => "auth.required",
            Self::CacheWarming => "cache.warming",
            Self::ChangesRequired => "changes.required",
            Self::ConfirmationMismatch => "confirmation_mismatch",
            Self::CredentialCallerRequired => "credential.caller_required",
            Self::DevicesNotFound => "devices.not_found",
            Self::FilterRequired => "filter.required",
            Self::LogUnknownSubject => "log.unknown_subject",
            Self::MethodUndeclared => "method.undeclared",
            Self::ModelsNotFound => "models.not_found",
            Self::PlanCallerRequired => "plan_caller_required",
            Self::PlanExpired => "plan_expired",
            Self::PlanRefused => "plan_refused",
            Self::PlanRoutingChanged => "plan_routing_changed",
            Self::PlanStale => "plan_stale",
            Self::PlanTokenExpired => "plan.expired",
            Self::PluginReinstallLoop => "plugin.reinstall_loop",
            Self::PluginUpdateUnwired => "plugin.update.unwired",
            Self::RouteNotFound => "route.not_found",
            Self::SecretsNotFound => "secrets.not_found",
            Self::SecretsRefForbidden => "secrets.ref_forbidden",
            Self::SecretsResolverMissing => "secrets.resolver_missing",
            Self::SharesNotFound => "shares.not_found",
            Self::TitlesNotFound => "titles.not_found",
            Self::ToolLocalOnly => "tool.local_only",
            Self::ToolUnknown => "tool.unknown",
            Self::UsersNotFound => "users.not_found",
            Self::ViewNotImplemented => "view.not_implemented",
            Self::WorkloadsNotFound => "workloads.not_found",
            Self::Other(code) => code,
        }
    }
}

impl From<&str> for ErrorCode {
    fn from(raw: &str) -> Self {
        KNOWN
            .iter()
            .find(|code| code.as_str() == raw)
            .cloned()
            .unwrap_or_else(|| Self::Other(raw.to_owned()))
    }
}

impl From<String> for ErrorCode {
    fn from(raw: String) -> Self {
        Self::from(raw.as_str())
    }
}

impl std::ops::Deref for ErrorCode {
    type Target = str;

    fn deref(&self) -> &str {
        self.as_str()
    }
}

impl std::fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl serde::Serialize for ErrorCode {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.as_str())
    }
}

impl<'de> serde::Deserialize<'de> for ErrorCode {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        String::deserialize(d).map(Self::from)
    }
}

impl schemars::JsonSchema for ErrorCode {
    fn inline_schema() -> bool {
        true
    }

    fn schema_name() -> std::borrow::Cow<'static, str> {
        "ErrorCode".into()
    }

    fn json_schema(_g: &mut schemars::SchemaGenerator) -> schemars::Schema {
        let known: Vec<&str> = KNOWN.iter().map(Self::as_str).collect();
        schemars::json_schema!({
            "type": "string",
            "examples": known,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_codes_round_trip_and_others_are_kept() {
        for code in &KNOWN {
            assert_eq!(&ErrorCode::from(code.as_str()), code);
        }
        let plugin = ErrorCode::from("unraid.vm_service_disabled");
        assert_eq!(
            plugin,
            ErrorCode::Other("unraid.vm_service_disabled".to_owned())
        );
        assert_eq!(
            serde_json::to_string(&ErrorCode::ArgsInvalid).unwrap(),
            "\"args.invalid\""
        );
    }
}
