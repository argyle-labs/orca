#[must_use]
pub const fn embedded_command_names() -> &'static [&'static str] {
    &[]
}

#[must_use]
pub fn list_embedded_commands() -> Vec<String> {
    embedded_command_names()
        .iter()
        .map(|name| format!("/{name}"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_embedded_commands_prefixes_slash() {
        for cmd in list_embedded_commands() {
            assert!(cmd.starts_with('/'), "missing slash: {cmd}");
            assert!(!cmd.contains(' '), "whitespace in command: {cmd}");
            assert!(cmd.len() > 1, "empty command name: {cmd}");
        }
    }

    #[test]
    fn embedded_command_names_match_listed() {
        let listed = list_embedded_commands();
        let raw: Vec<&str> = embedded_command_names().to_vec();
        assert_eq!(listed.len(), raw.len());
        for (a, b) in listed.iter().zip(raw.iter()) {
            assert_eq!(a, &format!("/{b}"));
        }
    }
}
