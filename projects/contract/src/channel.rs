#[derive::orca_struct(args, copy, eq, rename_all = "lowercase")]
pub enum Channel {
    #[orca(
        alias = "dev",
        description = "Releases not flagged prerelease, with plain tags (e.g. `v0.0.4`)."
    )]
    Stable,
    #[orca(
        alias = "rc",
        alias = "prerelease",
        description = "Every release, flagged prerelease or not. Legacy `-rc.N` / `-beta.N` tags still resolve here."
    )]
    Beta,
}

impl Channel {
    #[must_use]
    pub const fn as_marker(&self) -> &'static str {
        match self {
            Self::Stable => "stable",
            Self::Beta => "beta",
        }
    }

    #[must_use]
    pub const fn all() -> [Self; 2] {
        [Self::Stable, Self::Beta]
    }

    #[must_use]
    pub fn from_version(v: &str) -> Self {
        let s = v.trim_start_matches('v');
        if s.contains("-rc") || s.contains("-beta") {
            Self::Beta
        } else {
            Self::Stable
        }
    }

    #[must_use]
    pub fn accepts(&self, tag: &str, prerelease: bool) -> bool {
        let plain = !tag.contains('-');
        match self {
            Self::Stable => plain && !prerelease,
            Self::Beta => plain || tag.contains("-rc.") || tag.contains("-beta."),
        }
    }
}
