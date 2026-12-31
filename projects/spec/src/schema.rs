#[cfg(test)]
mod tests {
    use super::*;
    use contract::OrcaToolDef;

    #[test]
    fn schema_writes_require_admin() {
        assert_eq!(<AddSchema as OrcaToolDef>::REQUIRED_ROLE, "admin");
        assert_eq!(<RemoveSchema as OrcaToolDef>::REQUIRED_ROLE, "admin");
    }
}
