pub const BUILD_KIND: &str = "ORCA_BUILD_KIND";
pub const BUILD_SHA: &str = "ORCA_BUILD_SHA";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BuildKind {
    Dev,
    Release,
}

impl BuildKind {
    #[must_use]
    pub fn parse(raw: &str) -> Self {
        if raw.trim() == "release" {
            Self::Release
        } else {
            Self::Dev
        }
    }

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Dev => "dev",
            Self::Release => "release",
        }
    }

    #[must_use]
    pub fn of_version(version: &str) -> Self {
        if version.contains("-dev") {
            Self::Dev
        } else {
            Self::Release
        }
    }

    #[must_use]
    pub fn version_suffix(self, sha: Option<&str>) -> String {
        match (self, sha) {
            (Self::Release, _) => String::new(),
            (Self::Dev, Some(sha)) => format!("-dev+g{sha}"),
            (Self::Dev, None) => "-dev+local".to_owned(),
        }
    }
}

#[must_use]
#[expect(
    clippy::disallowed_methods,
    reason = "the one build-script environment read"
)]
fn read(name: &str) -> Option<String> {
    let raw = std::env::var(name).ok()?;
    let v = raw.trim();
    (!v.is_empty()).then(|| v.to_owned())
}

#[must_use]
pub fn build_kind() -> BuildKind {
    read(BUILD_KIND).map_or(BuildKind::Dev, |raw| BuildKind::parse(&raw))
}

#[must_use]
pub fn build_sha() -> Option<String> {
    read(BUILD_SHA)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_explicit_release_kind_is_a_release() {
        assert_eq!(BuildKind::parse(" release "), BuildKind::Release);
        assert_eq!(BuildKind::parse(""), BuildKind::Dev);
        assert_eq!(BuildKind::parse("Release"), BuildKind::Dev);
        assert_eq!(BuildKind::parse("dev"), BuildKind::Dev);
    }

    #[test]
    fn a_dev_build_carries_its_sha_and_a_release_carries_nothing() {
        assert_eq!(BuildKind::Release.version_suffix(Some("abc1234")), "");
        assert_eq!(
            BuildKind::Dev.version_suffix(Some("abc1234")),
            "-dev+gabc1234"
        );
        assert_eq!(BuildKind::Dev.version_suffix(Some("ci")), "-dev+gci");
        assert_eq!(BuildKind::Dev.version_suffix(None), "-dev+local");
    }

    #[test]
    fn the_kind_is_read_back_from_a_stamped_version() {
        assert_eq!(BuildKind::of_version("0.2.26"), BuildKind::Release);
        assert_eq!(BuildKind::of_version("0.2.26-rc.1"), BuildKind::Release);
        assert_eq!(BuildKind::of_version("0.2.26-dev+gabc1234"), BuildKind::Dev);
        assert_eq!(BuildKind::of_version("v0.2.26-dev"), BuildKind::Dev);
    }
}
