#[must_use]
pub fn strip_ansi(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c != '\u{1b}' {
            out.push(c);
            continue;
        }
        if chars.next() == Some('[') {
            for c in chars.by_ref() {
                if ('@'..='~').contains(&c) {
                    break;
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colour_and_cursor_sequences_are_removed() {
        assert_eq!(strip_ansi("\u{1b}[1;31merror\u{1b}[0m: x"), "error: x");
        assert_eq!(strip_ansi("\u{1b}[2Kdone"), "done");
        assert_eq!(strip_ansi("plain"), "plain");
    }

    #[test]
    fn a_two_byte_escape_drops_its_final_byte() {
        assert_eq!(strip_ansi("a\u{1b}=b"), "ab");
        assert_eq!(strip_ansi("trailing\u{1b}"), "trailing");
    }
}
