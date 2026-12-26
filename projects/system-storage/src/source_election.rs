pub use plugin_toolkit::storage::RemountAggression;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Election {
    Elected {
        source: String,
        index: usize,
    },
    #[default]
    Empty,
}

pub fn elect(sources: &[String], is_live: impl Fn(&str) -> bool) -> Election {
    for (index, source) in sources.iter().enumerate() {
        if is_live(source) {
            return Election::Elected {
                source: source.clone(),
                index,
            };
        }
    }
    Election::Empty
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Transition {
    EmptyTarget,
    Unchanged,
    FailBack { to: String },
    Degrade { to: String },
    Mount { to: String },
}

#[must_use]
pub fn transition(sources: &[String], current: Option<&str>, election: &Election) -> Transition {
    let (elected, elected_idx) = match election {
        Election::Empty => return Transition::EmptyTarget,
        Election::Elected { source, index } => (source.as_str(), *index),
    };
    match current {
        Some(cur) if cur == elected => Transition::Unchanged,
        Some(cur) => match sources.iter().position(|s| s == cur) {
            Some(cur_idx) if elected_idx < cur_idx => Transition::FailBack {
                to: elected.to_owned(),
            },
            Some(_) => Transition::Degrade {
                to: elected.to_owned(),
            },
            None => Transition::Mount {
                to: elected.to_owned(),
            },
        },
        None => Transition::Mount {
            to: elected.to_owned(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn srcs(items: &[&str]) -> Vec<String> {
        items.iter().map(ToString::to_string).collect()
    }

    #[test]
    fn elect_picks_first_live_in_priority_order() {
        let s = srcs(&["primary:/x", "secondary:/x", "tertiary:/x"]);
        assert_eq!(
            elect(&s, |_| true),
            Election::Elected {
                source: "primary:/x".into(),
                index: 0,
            }
        );
    }

    #[test]
    fn elect_degrades_when_primary_down() {
        let s = srcs(&["primary:/x", "secondary:/x"]);
        assert_eq!(
            elect(&s, |src| src != "primary:/x"),
            Election::Elected {
                source: "secondary:/x".into(),
                index: 1,
            }
        );
    }

    #[test]
    fn elect_fails_back_when_primary_returns() {
        let s = srcs(&["primary:/x", "secondary:/x"]);
        assert_eq!(
            elect(&s, |_| true),
            Election::Elected {
                source: "primary:/x".into(),
                index: 0,
            }
        );
    }

    #[test]
    fn elect_empty_when_all_sources_down() {
        let s = srcs(&["primary:/x", "secondary:/x"]);
        assert_eq!(elect(&s, |_| false), Election::Empty);
    }

    #[test]
    fn elect_empty_for_no_sources() {
        assert_eq!(elect(&[], |_| true), Election::Empty);
    }

    #[test]
    fn elect_skips_dead_prefix_to_first_live() {
        let s = srcs(&["a", "b", "c", "d"]);
        assert_eq!(
            elect(&s, |src| src == "c" || src == "d"),
            Election::Elected {
                source: "c".into(),
                index: 2,
            }
        );
    }

    #[test]
    fn transition_empty_target_when_no_live_source() {
        let s = srcs(&["a", "b"]);
        assert_eq!(
            transition(&s, Some("a"), &Election::Empty),
            Transition::EmptyTarget
        );
    }

    #[test]
    fn transition_unchanged_when_elected_matches_current() {
        let s = srcs(&["a", "b"]);
        let e = Election::Elected {
            source: "a".into(),
            index: 0,
        };
        assert_eq!(transition(&s, Some("a"), &e), Transition::Unchanged);
    }

    #[test]
    fn transition_failback_when_higher_priority_elected() {
        let s = srcs(&["primary:/x", "secondary:/x"]);
        let e = Election::Elected {
            source: "primary:/x".into(),
            index: 0,
        };
        assert_eq!(
            transition(&s, Some("secondary:/x"), &e),
            Transition::FailBack {
                to: "primary:/x".into()
            }
        );
    }

    #[test]
    fn transition_degrade_when_lower_priority_elected() {
        let s = srcs(&["primary:/x", "secondary:/x"]);
        let e = Election::Elected {
            source: "secondary:/x".into(),
            index: 1,
        };
        assert_eq!(
            transition(&s, Some("primary:/x"), &e),
            Transition::Degrade {
                to: "secondary:/x".into()
            }
        );
    }

    #[test]
    fn transition_mount_when_nothing_currently_mounted() {
        let s = srcs(&["a", "b"]);
        let e = Election::Elected {
            source: "a".into(),
            index: 0,
        };
        assert_eq!(
            transition(&s, None, &e),
            Transition::Mount { to: "a".into() }
        );
    }

    #[test]
    fn transition_mount_when_current_not_in_ordered_list() {
        let s = srcs(&["a", "b"]);
        let e = Election::Elected {
            source: "a".into(),
            index: 0,
        };
        assert_eq!(
            transition(&s, Some("legacy:/x"), &e),
            Transition::Mount { to: "a".into() }
        );
    }
}
