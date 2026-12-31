#[orca::object(args, copy)]
#[orca(default)]
pub struct RefusalDetailArgs {
    #[arg(long)]
    #[orca(
        description = "Turn refusal detail on (`true`) or off (`false`). Omit to read the current setting."
    )]
    pub enabled: Option<bool>,
}

#[orca::object(copy)]
pub struct RefusalDetailOutput {
    pub enabled: bool,
}

#[cfg(test)]
mod tests {
    #[test]
    fn refusal_detail_is_admin_only() {
        assert_eq!(
            dispatch::required_role("system.refusal_detail"),
            Some("admin")
        );
        assert!(!dispatch::tool_roles::is_data_mutation(
            "system.refusal_detail"
        ));
    }
}
