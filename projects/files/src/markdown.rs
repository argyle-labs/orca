use regex::Regex;
use std::sync::OnceLock;

struct Patterns {
    bold1: Regex,
    bold2: Regex,
    italic: Regex,
    image: Regex,
    link: Regex,
    hr: Regex,
    html_tag: Regex,
}

impl Patterns {
    fn compile() -> Result<Self, regex::Error> {
        Ok(Self {
            bold1: Regex::new(r"\*\*(.+?)\*\*")?,
            bold2: Regex::new(r"__(.+?)__")?,
            italic: Regex::new(r"\*([^*\n]+)\*")?,
            image: Regex::new(r"!\[.*?\]\(.*?\)")?,
            link: Regex::new(r"\[([^\]]+)\]\([^)]+\)")?,
            hr: Regex::new(r"^[-*_]{3,}\s*$")?,
            html_tag: Regex::new(r"<[a-zA-Z/][^>]*>")?,
        })
    }

    fn get() -> Result<&'static Self, regex::Error> {
        static PATTERNS: OnceLock<Result<Patterns, regex::Error>> = OnceLock::new();
        PATTERNS
            .get_or_init(Self::compile)
            .as_ref()
            .map_err(Clone::clone)
    }

    fn strip_inline(&self, line: &str) -> String {
        let s = self.image.replace_all(line, "");
        let s = self.link.replace_all(&s, "$1");
        let s = self.bold1.replace_all(&s, "$1");
        let s = self.bold2.replace_all(&s, "$1");
        let s = self.italic.replace_all(&s, "$1");
        let s = self.html_tag.replace_all(&s, "");
        s.trim_end().to_owned()
    }
}

pub fn to_llm_text(input: &str) -> Result<String, regex::Error> {
    let patterns = Patterns::get()?;
    let mut in_fence = false;
    let mut out = String::with_capacity(input.len());
    let mut consecutive_blanks: usize = 0;

    for line in input.lines() {
        let trimmed = line.trim_start();

        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            out.push_str(line);
            out.push('\n');
            consecutive_blanks = 0;
            continue;
        }

        if in_fence {
            out.push_str(line);
            out.push('\n');
            consecutive_blanks = 0;
            continue;
        }

        if patterns.hr.is_match(line) {
            continue;
        }

        if line.trim().is_empty() {
            consecutive_blanks += 1;
            if consecutive_blanks == 1 {
                out.push('\n');
            }
            continue;
        }
        consecutive_blanks = 0;

        out.push_str(&patterns.strip_inline(line));
        out.push('\n');
    }

    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::to_llm_text;

    #[test]
    fn strips_bold_and_italic() {
        assert_eq!(
            to_llm_text("**bold** and *italic*").unwrap(),
            "bold and italic\n"
        );
    }

    #[test]
    fn strips_images() {
        assert_eq!(
            to_llm_text("see ![diagram](foo.png) here").unwrap(),
            "see  here\n"
        );
    }

    #[test]
    fn keeps_link_text() {
        assert_eq!(
            to_llm_text("[read more](https://example.com)").unwrap(),
            "read more\n"
        );
    }

    #[test]
    fn strips_horizontal_rules() {
        let input = "above\n---\nbelow\n";
        assert_eq!(to_llm_text(input).unwrap(), "above\nbelow\n");
    }

    #[test]
    fn collapses_blank_lines() {
        let input = "a\n\n\n\nb\n";
        assert_eq!(to_llm_text(input).unwrap(), "a\n\nb\n");
    }

    #[test]
    fn preserves_code_fence() {
        let input = "```rust\nlet x = **not bold**;\n```\n";
        assert_eq!(to_llm_text(input).unwrap(), input);
    }

    #[test]
    fn preserves_headings() {
        assert_eq!(to_llm_text("## Section").unwrap(), "## Section\n");
    }

    #[test]
    fn list_bullets_not_stripped() {
        let input = "* item one\n* item two\n";
        assert_eq!(to_llm_text(input).unwrap(), input);
    }
}
