#[must_use]
pub fn strip_ansi(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c != '\u{1b}' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('[') => skip_csi(&mut chars),
            Some(']' | 'P' | 'X' | '^' | '_') => skip_string(&mut chars),
            _ => {}
        }
    }
    out
}

fn skip_csi(chars: &mut std::str::Chars<'_>) {
    for c in chars.by_ref() {
        if ('@'..='~').contains(&c) {
            break;
        }
    }
}

fn skip_string(chars: &mut std::str::Chars<'_>) {
    loop {
        let at_escape = chars.clone();
        match chars.next() {
            None | Some('\u{7}') => return,
            Some('\u{1b}') => {
                if chars.next() != Some('\\') {
                    *chars = at_escape;
                }
                return;
            }
            Some(_) => {}
        }
    }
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

    #[test]
    fn string_sequences_drop_their_payload() {
        assert_eq!(
            strip_ansi("\u{1b}]8;;https://x.example\u{1b}\\link\u{1b}]8;;\u{1b}\\ end"),
            "link end"
        );
        assert_eq!(strip_ansi("\u{1b}]0;title\u{7}shell"), "shell");
        assert_eq!(strip_ansi("\u{1b}Pq#0;2\u{1b}\\x"), "x");
        assert_eq!(strip_ansi("a\u{1b}]unterminated"), "a");
        assert_eq!(strip_ansi("\u{1b}]0;t\u{1b}[1mbold"), "bold");
    }
}
