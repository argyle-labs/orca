#[must_use]
pub fn setting(backend: &str) -> String {
    format!("secrets.backends.{backend}.allowed_refs")
}

#[must_use]
pub fn parse(raw: &str) -> Vec<String> {
    raw.split(',')
        .map(str::trim)
        .filter(|e| !e.is_empty())
        .map(str::to_owned)
        .collect()
}

#[must_use]
pub fn allows(allowlist: &[String], scope: &[String]) -> bool {
    allowlist.iter().any(|entry| {
        let segments: Vec<&str> = entry.split('/').collect();
        segments.len() <= scope.len() && segments.iter().zip(scope).all(|(a, b)| *a == b)
    })
}
