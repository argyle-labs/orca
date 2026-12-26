#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MountOpt<'a> {
    pub key: &'a str,
    pub value: Option<&'a str>,
}

pub fn parse_option_string(raw: &str) -> impl Iterator<Item = MountOpt<'_>> {
    raw.split(',')
        .map(str::trim)
        .filter(|tok| !tok.is_empty())
        .map(|tok| match tok.split_once('=') {
            Some((k, v)) => MountOpt {
                key: k.trim(),
                value: Some(v.trim()),
            },
            None => MountOpt {
                key: tok,
                value: None,
            },
        })
}

#[must_use]
pub fn option_present(parts: &[String], key: &str) -> bool {
    parts
        .iter()
        .any(|p| p == key || p.split('=').next() == Some(key))
}

pub fn apply_option_floor(
    parts: &mut Vec<String>,
    defaults: &[(&str, &str)],
    skip_if_present: &[&str],
) {
    if skip_if_present.iter().any(|k| option_present(parts, k)) {
        return;
    }
    for (key, token) in defaults {
        if !option_present(parts, key) {
            parts.push((*token).to_owned());
        }
    }
}

#[derive(Debug, Default)]
pub struct OptionBuilder {
    parts: Vec<String>,
}

impl OptionBuilder {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn opt(&mut self, k: &str, v: Option<&str>) -> &mut Self {
        match v {
            Some(v) => self.parts.push(format!("{k}={v}")),
            None => self.parts.push(k.to_owned()),
        }
        self
    }

    pub fn flag(&mut self, name: &str, on: bool) -> &mut Self {
        if on {
            self.parts.push(name.to_owned());
        }
        self
    }

    pub fn extra(&mut self, items: Vec<String>) -> &mut Self {
        self.parts.extend(items);
        self
    }

    #[must_use]
    pub fn finish(self) -> String {
        self.parts.join(",")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_option_string_splits_flags_and_pairs() {
        let opts: Vec<MountOpt<'_>> = parse_option_string("vers=4.2,hard,nconnect=4").collect();
        assert_eq!(
            opts,
            vec![
                MountOpt {
                    key: "vers",
                    value: Some("4.2")
                },
                MountOpt {
                    key: "hard",
                    value: None
                },
                MountOpt {
                    key: "nconnect",
                    value: Some("4")
                },
            ]
        );
    }

    #[test]
    fn parse_option_string_trims_and_skips_empties() {
        let opts: Vec<MountOpt<'_>> = parse_option_string("  vers = 4.2 , , hard ,").collect();
        assert_eq!(
            opts,
            vec![
                MountOpt {
                    key: "vers",
                    value: Some("4.2")
                },
                MountOpt {
                    key: "hard",
                    value: None
                },
            ]
        );
    }

    #[test]
    fn parse_option_string_empty_yields_nothing() {
        assert_eq!(parse_option_string("").count(), 0);
        assert_eq!(parse_option_string("  , ,").count(), 0);
    }

    #[test]
    fn option_present_matches_flag_and_keyed() {
        let parts = vec!["vers=4.2".to_owned(), "hard".to_owned()];
        assert!(option_present(&parts, "vers"));
        assert!(option_present(&parts, "hard"));
        assert!(!option_present(&parts, "soft"));
        assert!(!option_present(&parts, "ver"));
    }

    #[test]
    fn apply_option_floor_skips_when_opt_out_present() {
        let mut parts = vec!["vers=4.2".to_owned(), "hard".to_owned()];
        apply_option_floor(
            &mut parts,
            &[("soft", "soft"), ("timeo", "timeo=50")],
            &["hard"],
        );
        assert_eq!(parts, vec!["vers=4.2".to_owned(), "hard".to_owned()]);
    }

    #[test]
    fn apply_option_floor_adds_absent_defaults_only() {
        let mut parts = vec!["vers=4.2".to_owned(), "timeo=100".to_owned()];
        apply_option_floor(
            &mut parts,
            &[
                ("soft", "soft"),
                ("softreval", "softreval"),
                ("timeo", "timeo=50"),
                ("retrans", "retrans=2"),
            ],
            &["hard"],
        );
        assert_eq!(
            parts,
            vec![
                "vers=4.2".to_owned(),
                "timeo=100".to_owned(),
                "soft".to_owned(),
                "softreval".to_owned(),
                "retrans=2".to_owned(),
            ]
        );
    }

    #[test]
    fn option_builder_composes_flags_pairs_and_extra() {
        let mut b = OptionBuilder::new();
        b.opt("vers", Some("4.2"))
            .flag("hard", true)
            .flag("soft", false)
            .opt("guest", None)
            .extra(vec!["nofail".to_owned(), "ro".to_owned()]);
        assert_eq!(b.finish(), "vers=4.2,hard,guest,nofail,ro");
    }

    #[test]
    fn option_builder_empty_is_empty_string() {
        assert_eq!(OptionBuilder::new().finish(), "");
    }
}
