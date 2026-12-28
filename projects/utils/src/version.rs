use std::cmp::Ordering;

#[must_use]
pub fn extract(out: &str) -> Option<&str> {
    let tokens = || {
        out.split_whitespace()
            .map(|t| t.trim_matches(|c: char| !c.is_ascii_alphanumeric()))
    };
    let leading = |t: &&str| {
        let t = t.strip_prefix('v').unwrap_or(t);
        t.starts_with(|c: char| c.is_ascii_digit())
    };
    tokens()
        .find(leading)
        .or_else(|| tokens().find(|t| t.chars().any(|c| c.is_ascii_digit())))
        .map(|t| t.strip_prefix('v').unwrap_or(t))
}

fn core(v: &str) -> &str {
    let v = v.trim();
    let v = v.strip_prefix('v').unwrap_or(v);
    v.split(['-', '+']).next().unwrap_or("")
}

#[must_use]
pub fn parse_triple(v: &str) -> Option<(u64, u64, u64)> {
    let mut it = core(v).split('.').map(|n| n.parse::<u64>().ok());
    Some((it.next()??, it.next()??, it.next()??))
}

#[must_use]
pub fn parse_numeric(v: &str) -> Vec<u64> {
    core(v).split('.').map(|p| p.parse().unwrap_or(0)).collect()
}

#[must_use]
pub fn below(version: &str, minimum: &str) -> bool {
    let (a, b) = (parse_numeric(version), parse_numeric(minimum));
    for i in 0..a.len().max(b.len()) {
        let (x, y) = (
            a.get(i).copied().unwrap_or(0),
            b.get(i).copied().unwrap_or(0),
        );
        match x.cmp(&y) {
            Ordering::Less => return true,
            Ordering::Greater => return false,
            Ordering::Equal => {}
        }
    }
    false
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VersionScheme {
    Dpkg,
    Apk,
    Rpm,
    Semver,
    Pep440,
}

const RPM_ECOSYSTEMS: &[&str] = &[
    "rocky",
    "almalinux",
    "red hat",
    "redhat",
    "centos",
    "fedora",
    "suse",
    "opensuse",
    "oracle",
    "amazon",
];

impl VersionScheme {
    #[must_use]
    pub fn for_ecosystem(ecosystem: &str) -> Self {
        let e = ecosystem.to_ascii_lowercase();
        if e.starts_with("alpine") {
            Self::Apk
        } else if RPM_ECOSYSTEMS.iter().any(|p| e.starts_with(p)) {
            Self::Rpm
        } else {
            Self::Dpkg
        }
    }
}

#[must_use]
pub fn compare(scheme: VersionScheme, a: &str, b: &str) -> Ordering {
    match scheme {
        VersionScheme::Dpkg => dpkg_compare(a, b),
        VersionScheme::Apk => apk_compare(a, b),
        VersionScheme::Rpm => rpm_compare(a, b),
        VersionScheme::Semver => semver_compare(a, b),
        VersionScheme::Pep440 => pep440_compare(a, b),
    }
}

fn numeric(a: &str, b: &str) -> Ordering {
    let (a, b) = (a.trim_start_matches('0'), b.trim_start_matches('0'));
    a.len().cmp(&b.len()).then_with(|| a.cmp(b))
}

fn all_digits(s: &str) -> bool {
    s.chars().all(|c| c.is_ascii_digit())
}

fn split_epoch(v: &str) -> (u64, &str) {
    match v.split_once(':') {
        Some((e, r)) if all_digits(e) => (e.parse().unwrap_or(0), r),
        _ => (0, v),
    }
}

fn identifier(a: &str, b: &str) -> Ordering {
    match (all_digits(a), all_digits(b)) {
        (true, true) => numeric(a, b),
        (true, false) => Ordering::Less,
        (false, true) => Ordering::Greater,
        (false, false) => a.cmp(b),
    }
}

fn semver_parts(v: &str) -> (Vec<&str>, Option<Vec<&str>>) {
    let v = v.trim().trim_start_matches(['v', 'V']);
    let v = v.split('+').next().unwrap_or_default();
    let (core, pre) = match v.split_once('-') {
        Some((c, p)) => (c, Some(p.split('.').collect())),
        None => (v, None),
    };
    (core.split('.').collect(), pre)
}

#[must_use]
pub fn semver_compare(a: &str, b: &str) -> Ordering {
    let ((ca, pa), (cb, pb)) = (semver_parts(a), semver_parts(b));
    for i in 0..ca.len().max(cb.len()) {
        let x = ca.get(i).copied().unwrap_or("0");
        let y = cb.get(i).copied().unwrap_or("0");
        let ord = identifier(x, y);
        if ord != Ordering::Equal {
            return ord;
        }
    }
    match (pa, pb) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Greater,
        (Some(_), None) => Ordering::Less,
        (Some(x), Some(y)) => x
            .iter()
            .zip(&y)
            .map(|(p, q)| identifier(p, q))
            .find(|o| *o != Ordering::Equal)
            .unwrap_or_else(|| x.len().cmp(&y.len())),
    }
}

type Pep440Key = (u64, Vec<u64>, u8, u64, u8, u64);

fn pep440_tagged(s: &str, tags: &[&str]) -> Option<u64> {
    tags.iter()
        .find_map(|t| s.strip_prefix(t))
        .map(|n| n.parse().unwrap_or(0))
}

fn pep440_key(v: &str) -> Pep440Key {
    let v = v.trim().to_ascii_lowercase();
    let v = v.trim_start_matches('v');
    let (epoch, rest) = match v.split_once('!') {
        Some((e, r)) => (e.parse().unwrap_or(0), r),
        None => (0, v),
    };
    let rest = rest.split('+').next().unwrap_or_default();
    let release_len = rest
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(rest.len());
    let (release, tail) = rest.split_at(release_len);
    let mut release: Vec<u64> = release
        .split('.')
        .filter(|s| !s.is_empty())
        .map(|s| s.parse().unwrap_or(0))
        .collect();
    while release.last() == Some(&0) {
        release.pop();
    }
    let tail: String = tail
        .chars()
        .filter(|c| !matches!(c, '.' | '-' | '_'))
        .collect();
    let (body, dev) = match tail.split_once("dev") {
        Some((body, n)) => (body, Some(n.parse().unwrap_or(0))),
        None => (tail.as_str(), None),
    };
    let (phase, phase_num) = if body.is_empty() {
        (if dev.is_some() { 0 } else { 4 }, 0)
    } else if let Some(n) = pep440_tagged(body, &["alpha", "a"]) {
        (1, n)
    } else if let Some(n) = pep440_tagged(body, &["beta", "b"]) {
        (2, n)
    } else if let Some(n) = pep440_tagged(body, &["rc", "c", "preview", "pre"]) {
        (3, n)
    } else if let Some(n) = pep440_tagged(body, &["post", "rev", "r"]) {
        (5, n)
    } else {
        (5, body.parse().unwrap_or(0))
    };
    let (dev_rank, dev_num) = match dev {
        Some(n) if phase != 0 => (0, n),
        Some(n) => (1, n),
        None => (1, 0),
    };
    (epoch, release, phase, phase_num, dev_rank, dev_num)
}

#[must_use]
pub fn pep440_compare(a: &str, b: &str) -> Ordering {
    pep440_key(a).cmp(&pep440_key(b))
}

fn dpkg_order(c: Option<u8>) -> i32 {
    match c {
        None => 0,
        Some(c) if c.is_ascii_digit() => 0,
        Some(c) if c.is_ascii_alphabetic() => i32::from(c),
        Some(b'~') => -1,
        Some(c) => i32::from(c) + 256,
    }
}

fn verrevcmp(a: &str, b: &str) -> Ordering {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    let non_digit = |s: &[u8], k: usize| s.get(k).copied().filter(|c| !c.is_ascii_digit());
    let digit = |s: &[u8], k: usize| s.get(k).is_some_and(u8::is_ascii_digit);
    let (mut i, mut j) = (0, 0);
    while i < a.len() || j < b.len() {
        while non_digit(a, i).is_some() || non_digit(b, j).is_some() {
            let (ac, bc) = (dpkg_order(non_digit(a, i)), dpkg_order(non_digit(b, j)));
            if ac != bc {
                return ac.cmp(&bc);
            }
            if non_digit(a, i).is_some() {
                i += 1;
            }
            if non_digit(b, j).is_some() {
                j += 1;
            }
        }
        while a.get(i) == Some(&b'0') {
            i += 1;
        }
        while b.get(j) == Some(&b'0') {
            j += 1;
        }
        let mut first_diff = Ordering::Equal;
        while digit(a, i) && digit(b, j) {
            if first_diff == Ordering::Equal {
                first_diff = a.get(i).cmp(&b.get(j));
            }
            i += 1;
            j += 1;
        }
        if digit(a, i) {
            return Ordering::Greater;
        }
        if digit(b, j) {
            return Ordering::Less;
        }
        if first_diff != Ordering::Equal {
            return first_diff;
        }
    }
    Ordering::Equal
}

fn split_revision(v: &str) -> (u64, &str, &str) {
    let (epoch, rest) = split_epoch(v);
    match rest.rsplit_once('-') {
        Some((up, rev)) => (epoch, up, rev),
        None => (epoch, rest, ""),
    }
}

#[must_use]
pub fn dpkg_compare(a: &str, b: &str) -> Ordering {
    let (ea, ua, ra) = split_revision(a);
    let (eb, ub, rb) = split_revision(b);
    ea.cmp(&eb)
        .then_with(|| verrevcmp(ua, ub))
        .then_with(|| verrevcmp(ra, rb))
}

fn rpm_segments(v: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut rest = v;
    while let Some(c) = rest.chars().next() {
        let run = |pred: fn(&char) -> bool| rest.find(|c: char| !pred(&c)).unwrap_or(rest.len());
        let len = if c == '~' || c == '^' {
            1
        } else if c.is_ascii_digit() {
            run(char::is_ascii_digit)
        } else if c.is_ascii_alphabetic() {
            run(char::is_ascii_alphabetic)
        } else {
            rest = rest.get(c.len_utf8()..).unwrap_or_default();
            continue;
        };
        let (segment, tail) = rest.split_at(len);
        out.push(segment);
        rest = tail;
    }
    out
}

fn rpmvercmp(a: &str, b: &str) -> Ordering {
    if a == b {
        return Ordering::Equal;
    }
    let (sa, sb) = (rpm_segments(a), rpm_segments(b));
    let mut i = 0;
    loop {
        match (sa.get(i).copied(), sb.get(i).copied()) {
            (Some("~"), Some("~")) | (Some("^"), Some("^")) => {}
            (Some("~"), _) | (None, Some("^")) => return Ordering::Less,
            (_, Some("~")) | (Some("^"), None) => return Ordering::Greater,
            (Some("^"), _) => return Ordering::Less,
            (_, Some("^")) => return Ordering::Greater,
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(x), Some(y)) => {
                let starts_digit = |s: &str| s.starts_with(|c: char| c.is_ascii_digit());
                let ord = match (starts_digit(x), starts_digit(y)) {
                    (true, true) => numeric(x, y),
                    (false, false) => x.cmp(y),
                    (true, false) => Ordering::Greater,
                    (false, true) => Ordering::Less,
                };
                if ord != Ordering::Equal {
                    return ord;
                }
            }
        }
        i += 1;
    }
}

#[must_use]
pub fn rpm_compare(a: &str, b: &str) -> Ordering {
    let (ea, va, ra) = split_revision(a);
    let (eb, vb, rb) = split_revision(b);
    ea.cmp(&eb).then_with(|| rpmvercmp(va, vb)).then_with(|| {
        if ra.is_empty() || rb.is_empty() {
            Ordering::Equal
        } else {
            rpmvercmp(ra, rb)
        }
    })
}

const APK_SUFFIXES: [(&str, i32); 10] = [
    ("alpha", -4),
    ("beta", -3),
    ("pre", -2),
    ("rc", -1),
    ("cvs", 1),
    ("svn", 2),
    ("git", 3),
    ("hg", 4),
    ("p", 5),
    ("", 0),
];

struct ApkVersion<'a> {
    numbers: Vec<&'a str>,
    letter: Option<char>,
    suffixes: Vec<(i32, &'a str)>,
    release: &'a str,
}

fn apk_parse(v: &str) -> ApkVersion<'_> {
    let (main, release) = match v.rsplit_once("-r") {
        Some((m, r)) if all_digits(r) => (m, r),
        _ => (v, "0"),
    };
    let mut parts = main.split('_');
    let mut numbers: Vec<&str> = parts.next().unwrap_or_default().split('.').collect();
    let mut letter = None;
    if let Some(last) = numbers.last_mut() {
        let mut chars = last.chars();
        if let Some(c) = chars.next_back().filter(char::is_ascii_alphabetic) {
            letter = Some(c);
            *last = chars.as_str();
        }
    }
    let suffixes = parts
        .map(|s| {
            let name_len = s
                .find(|c: char| !c.is_ascii_alphabetic())
                .unwrap_or(s.len());
            let (name, num) = s.split_at(name_len);
            let rank = APK_SUFFIXES
                .iter()
                .find(|(n, _)| *n == name)
                .map_or(0, |(_, r)| *r);
            (rank, num)
        })
        .collect();
    ApkVersion {
        numbers,
        letter,
        suffixes,
        release,
    }
}

#[must_use]
pub fn apk_compare(a: &str, b: &str) -> Ordering {
    let (a, b) = (apk_parse(a), apk_parse(b));
    for i in 0..a.numbers.len().max(b.numbers.len()) {
        let ord = match (a.numbers.get(i), b.numbers.get(i)) {
            (Some(x), Some(y)) => numeric(x, y),
            (Some(_), None) => Ordering::Greater,
            (None, Some(_)) => Ordering::Less,
            (None, None) => Ordering::Equal,
        };
        if ord != Ordering::Equal {
            return ord;
        }
    }
    let ord = a.letter.cmp(&b.letter);
    if ord != Ordering::Equal {
        return ord;
    }
    for i in 0..a.suffixes.len().max(b.suffixes.len()) {
        let x = a.suffixes.get(i).copied().unwrap_or((0, ""));
        let y = b.suffixes.get(i).copied().unwrap_or((0, ""));
        let ord = x.0.cmp(&y.0).then_with(|| numeric(x.1, y.1));
        if ord != Ordering::Equal {
            return ord;
        }
    }
    numeric(a.release, b.release)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn follows_rpm_ordering() {
        assert_eq!(
            rpm_compare("1:3.0.7-24.el9", "3.0.7-27.el9"),
            Ordering::Greater
        );
        assert_eq!(rpm_compare("3.0.7-24.el9", "3.0.7-27.el9"), Ordering::Less);
        assert_eq!(rpm_compare("1.0~rc1-1", "1.0-1"), Ordering::Less);
        assert_eq!(rpm_compare("1.0a-1", "1.0-1"), Ordering::Greater);
        assert_eq!(rpm_compare("1.10-1", "1.9-1"), Ordering::Greater);
        assert_eq!(rpm_compare("1.0-1", "1.0"), Ordering::Equal);
        assert_eq!(rpm_compare("2.0", "2.0.1"), Ordering::Less);
        assert_eq!(rpm_compare("1.0^git1", "1.0"), Ordering::Greater);
        assert_eq!(rpm_compare("1.0^git1", "1.0.1"), Ordering::Less);
    }

    #[test]
    fn follows_apk_ordering() {
        assert_eq!(apk_compare("1.2.4-r2", "1.2.4-r10"), Ordering::Less);
        assert_eq!(apk_compare("1.2.4_rc1-r0", "1.2.4-r0"), Ordering::Less);
        assert_eq!(
            apk_compare("1.2.4_git20230717-r4", "1.2.4-r4"),
            Ordering::Greater
        );
        assert_eq!(apk_compare("1.2.4a-r0", "1.2.4-r0"), Ordering::Greater);
        assert_eq!(apk_compare("1.10-r0", "1.9-r0"), Ordering::Greater);
        assert_eq!(apk_compare("3.1.4-r5", "3.1.4-r5"), Ordering::Equal);
    }

    #[test]
    fn follows_semver_ordering() {
        assert_eq!(semver_compare("v1.2.3", "1.2.3"), Ordering::Equal);
        assert_eq!(semver_compare("1.10.0", "1.9.9"), Ordering::Greater);
        assert_eq!(semver_compare("1.0.0-rc.1", "1.0.0"), Ordering::Less);
        assert_eq!(
            semver_compare("1.0.0-alpha.2", "1.0.0-alpha.10"),
            Ordering::Less
        );
        assert_eq!(
            semver_compare("1.0.0-alpha", "1.0.0-alpha.1"),
            Ordering::Less
        );
        assert_eq!(semver_compare("1.0.0+build.5", "1.0.0"), Ordering::Equal);
        assert_eq!(
            semver_compare("0.0.0-20230101-abcdef", "0.1.0"),
            Ordering::Less
        );
    }

    #[test]
    fn follows_pep440_ordering() {
        assert_eq!(pep440_compare("1.0", "1.0.0"), Ordering::Equal);
        assert_eq!(pep440_compare("1.0.dev1", "1.0a1"), Ordering::Less);
        assert_eq!(pep440_compare("1.0a1", "1.0b1"), Ordering::Less);
        assert_eq!(pep440_compare("1.0rc1", "1.0"), Ordering::Less);
        assert_eq!(pep440_compare("1.0", "1.0.post1"), Ordering::Less);
        assert_eq!(pep440_compare("1.0rc1.dev1", "1.0rc1"), Ordering::Less);
        assert_eq!(pep440_compare("2.31.0", "2.9.0"), Ordering::Greater);
        assert_eq!(pep440_compare("1!0.5", "2.0"), Ordering::Greater);
    }

    #[test]
    fn follows_dpkg_ordering() {
        assert_eq!(dpkg_compare("1.0", "1.0"), Ordering::Equal);
        assert_eq!(dpkg_compare("1.0~rc1", "1.0"), Ordering::Less);
        assert_eq!(dpkg_compare("1:0.9", "2.0"), Ordering::Greater);
        assert_eq!(
            dpkg_compare("3.0.14-1~deb12u2", "3.0.11-1~deb12u2"),
            Ordering::Greater
        );
        assert_eq!(dpkg_compare("1.10", "1.9"), Ordering::Greater);
        assert_eq!(dpkg_compare("1.0-1", "1.0-1+b1"), Ordering::Less);
        assert_eq!(dpkg_compare("1.0a", "1.0"), Ordering::Greater);
    }

    #[test]
    fn picks_scheme_by_ecosystem_and_dispatches() {
        assert_eq!(
            VersionScheme::for_ecosystem("Alpine:v3.19"),
            VersionScheme::Apk
        );
        assert_eq!(
            VersionScheme::for_ecosystem("Rocky Linux:9"),
            VersionScheme::Rpm
        );
        assert_eq!(
            VersionScheme::for_ecosystem("Ubuntu:22.04:LTS"),
            VersionScheme::Dpkg
        );
        assert_eq!(
            compare(VersionScheme::Semver, "1.0.0-rc.1", "1.0.0"),
            Ordering::Less
        );
        assert_eq!(
            compare(VersionScheme::Pep440, "1.0rc1", "1.0"),
            Ordering::Less
        );
    }

    #[test]
    fn extract_finds_first_digit_token_and_strips_v() {
        assert_eq!(extract("gitea-runner version v4.1.0"), Some("4.1.0"));
        assert_eq!(extract("act_runner version v0.2.11"), Some("0.2.11"));
        assert_eq!(extract("rclone v1.75.1\n- os/version: x"), Some("1.75.1"));
        assert_eq!(extract("1.2.3"), Some("1.2.3"));
        assert_eq!(extract("Docker version 24.0.7, build x"), Some("24.0.7"));
        assert_eq!(extract("x86_64 v1.2"), Some("1.2"));
        assert_eq!(extract("(v2.3.4)"), Some("2.3.4"));
        assert_eq!(extract("build x86_64"), Some("x86_64"));
        assert_eq!(
            extract("Plex Media Server 1.40.2.8395-c67dce28e"),
            Some("1.40.2.8395-c67dce28e")
        );
        assert_eq!(extract("no version here"), None);
        assert_eq!(extract(""), None);
    }

    #[test]
    fn parse_triple_drops_pre_and_build() {
        assert_eq!(parse_triple("1.75.1"), Some((1, 75, 1)));
        assert_eq!(parse_triple("v1.75.1-beta.2+abc"), Some((1, 75, 1)));
        assert_eq!(parse_triple("1.2.3+build"), Some((1, 2, 3)));
        assert_eq!(parse_triple("1.2.3.4"), Some((1, 2, 3)));
        assert_eq!(parse_triple("1.2"), None);
        assert_eq!(parse_triple("1.x.3"), None);
        assert_eq!(parse_triple(""), None);
    }

    #[test]
    fn parse_numeric_is_lenient() {
        assert_eq!(parse_numeric("1.40.2.8395-c67dce28e"), vec![1, 40, 2, 8395]);
        assert_eq!(parse_numeric("1.x.3"), vec![1, 0, 3]);
        assert_eq!(parse_numeric("v2.0+meta"), vec![2, 0]);
        assert_eq!(parse_numeric(""), vec![0]);
    }

    #[test]
    fn below_compares_numeric_components() {
        assert!(below("1.40.0", "1.41.0"));
        assert!(below("1.9.0", "1.10.0"));
        assert!(!below("1.41.0", "1.41.0"));
        assert!(!below("2.0", "1.99.99"));
        assert!(below("1.40.2.8395-abc", "1.41"));
    }

    #[test]
    fn below_treats_missing_components_as_zero() {
        assert!(!below("1.2", "1.2.0"));
        assert!(!below("1.2.0", "1.2"));
        assert!(below("1.2", "1.2.1"));
    }
}
