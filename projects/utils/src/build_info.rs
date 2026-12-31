use std::sync::OnceLock;

pub use build_env::BuildKind;

static VERSION: OnceLock<&'static str> = OnceLock::new();
static KIND: OnceLock<BuildKind> = OnceLock::new();

pub fn set_version(version: &'static str) {
    VERSION.set(version).ok();
}

pub fn set_kind(kind: BuildKind) {
    KIND.set(kind).ok();
}

pub fn version() -> &'static str {
    VERSION
        .get()
        .copied()
        .unwrap_or(concat!(env!("CARGO_PKG_VERSION"), "-dev+local"))
}

pub fn kind() -> Option<BuildKind> {
    KIND.get().copied()
}

#[macro_export]
macro_rules! set_build_kind {
    () => {
        $crate::build_info::set_kind($crate::build_info::BuildKind::parse(
            option_env!("ORCA_BUILD_KIND").unwrap_or_default(),
        ))
    };
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    fn bin_paths(manifest: &str) -> Vec<&str> {
        manifest
            .split("[[bin]]")
            .skip(1)
            .filter_map(|bin| {
                bin.lines()
                    .take_while(|line| !line.starts_with('['))
                    .find_map(|line| line.strip_prefix("path = "))
                    .map(|path| path.trim().trim_matches('"'))
            })
            .collect()
    }

    fn depends_on(manifest: &str, krate: &str) -> bool {
        manifest
            .lines()
            .any(|line| line.starts_with(&format!("{krate} = ")))
    }

    #[test]
    fn every_binary_entry_point_sets_its_build_kind() -> anyhow::Result<()> {
        let projects = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let mut checked = 0;
        for entry in fs::read_dir(&projects)? {
            let dir = entry?.path();
            let Ok(manifest) = fs::read_to_string(dir.join("Cargo.toml")) else {
                continue;
            };
            let marker = if depends_on(&manifest, "utils") {
                "utils::set_build_kind!();"
            } else if depends_on(&manifest, "plugin-toolkit") {
                ".serve()"
            } else {
                continue;
            };
            for path in bin_paths(&manifest) {
                let main = fs::read_to_string(dir.join(path))?;
                assert!(
                    main.contains(marker),
                    "{} must call `{marker}`",
                    dir.join(path).display()
                );
                checked += 1;
            }
        }
        assert!(checked >= 4, "found only {checked} binary entry points");
        Ok(())
    }
}
