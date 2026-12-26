#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answers {
    Locally,
    Owner(String),
}

#[must_use]
pub fn answers_for(owner: &str, this_host: &str) -> Answers {
    let owner = owner.trim();
    if owner.is_empty() || owner.eq_ignore_ascii_case(this_host.trim()) {
        Answers::Locally
    } else {
        Answers::Owner(owner.to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn this_systems_own_resource_is_answered_here() {
        assert_eq!(answers_for("node-14", "node-14"), Answers::Locally);
        assert_eq!(answers_for("NODE-14", "node-14"), Answers::Locally);
        assert_eq!(answers_for("  node-14  ", "node-14"), Answers::Locally);
    }

    #[test]
    fn an_unrecorded_owner_is_answered_here_not_dialed() {
        assert_eq!(answers_for("", "node-14"), Answers::Locally);
        assert_eq!(answers_for("   ", "node-14"), Answers::Locally);
    }

    #[test]
    fn another_systems_resource_resolves_to_that_system() {
        assert_eq!(
            answers_for("node-11", "node-14"),
            Answers::Owner("node-11".to_owned())
        );
    }
}
