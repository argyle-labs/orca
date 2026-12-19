#[must_use]
pub fn slug(s: &str) -> String {
    let s: String = s
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect();
    let s = s
        .split('_')
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join("_");
    if s.is_empty() { "root".to_owned() } else { s }
}

#[must_use]
pub fn slug_hex(s: &str) -> String {
    s.trim_start_matches('/')
        .bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() {
                char::from(b).to_string()
            } else {
                format!("_{b:02x}")
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slug_collapses_separators_and_lowercases() {
        assert_eq!(slug("/var/lib/app data"), "var_lib_app_data");
        assert_eq!(slug("/Data//Media__x/"), "data_media_x");
        assert_eq!(slug("/"), "root");
        assert_eq!(slug(""), "root");
        assert_eq!(slug("caf\u{e9}"), "caf");
    }

    #[test]
    fn slug_hex_escapes_non_alnum() {
        assert_eq!(slug_hex("/mnt/media"), "mnt_2fmedia");
        assert_eq!(slug_hex("///a b"), "a_20b");
        assert_eq!(slug_hex("a_b"), "a_5fb");
        assert_eq!(slug_hex("\u{e9}"), "_c3_a9");
        assert_eq!(slug_hex(""), "");
        assert_ne!(slug_hex("/mnt/a_b"), slug_hex("/mnt/a/b"));
    }
}
