#[must_use]
pub fn is_read_shaped(verb: &str) -> bool {
    let verb = verb.rsplit('.').next().unwrap_or(verb);
    matches!(
        verb,
        "list"
            | "detail"
            | "search"
            | "info"
            | "health"
            | "status"
            | "tree"
            | "topology"
            | "stat"
            | "read"
            | "logs"
            | "history"
            | "audit"
            | "backends_check"
            | "exports"
            | "entities"
            | "server_info"
            | "diff"
            | "serve_asset"
            | "serve_release"
            | "render"
            | "get"
            | "inspect"
            | "lint"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inspect_is_read_shaped() {
        assert!(is_read_shaped("inspect"));
        assert!(is_read_shaped("system.power.inspect"));
        assert!(!is_read_shaped("update"));
    }

    #[test]
    fn lint_is_read_shaped() {
        assert!(is_read_shaped("config.lint"));
    }
}
