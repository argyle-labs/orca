//! Comic filename parsing: issue/volume numbers, release tags, source ranking,
//! and series-name similarity. Pure functions; no I/O.

use std::cmp::Ordering;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NumberKind {
    Issue,
    Volume,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NumberEdge {
    Decimal,
    Suffixed,
    Ambiguous,
    Facsimile,
    Annual,
    SeriesNumber,
}

impl NumberEdge {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Decimal => "decimal",
            Self::Suffixed => "suffixed",
            Self::Ambiguous => "ambiguous",
            Self::Facsimile => "facsimile",
            Self::Annual => "annual",
            Self::SeriesNumber => "series_number",
        }
    }

    #[must_use]
    pub const fn pairs(self) -> bool {
        matches!(self, Self::Decimal | Self::Suffixed)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ParsedNumber {
    pub kind: NumberKind,
    pub number: f64,
    pub label: String,
    pub edge: Option<NumberEdge>,
    pub prefix: String,
    pub sole_number: bool,
    pos: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ComicFilename {
    pub parsed: Option<ParsedNumber>,
    pub tags: Vec<String>,
    pub ext: String,
    pub annual: bool,
}

const COLLECTED_WORDS: [&str; 5] = ["tpb", "hc", "omnibus", "deluxe", "compendium"];

pub fn parse(file: &str) -> ComicFilename {
    let (stem, ext) = split_ext(file);
    let (body, tags) = strip_groups(&stem.replace('_', " "));
    let chars: Vec<char> = body.chars().collect();
    let words: Vec<String> = body
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_owned)
        .collect();
    let tag_words: Vec<String> = tags
        .iter()
        .flat_map(|t| {
            t.to_lowercase()
                .split(|c: char| !c.is_alphanumeric())
                .filter(|w| !w.is_empty())
                .map(str::to_owned)
                .collect::<Vec<_>>()
        })
        .collect();
    let has = |w: &str| words.iter().chain(&tag_words).any(|x| x == w);

    let mut parsed = explicit_issue(&chars)
        .or_else(|| match (trailing_number(&chars), glued_volume(&chars)) {
            (Some(t), Some(v)) => Some(if v.pos > t.pos { v } else { t }),
            (t, v) => t.or(v),
        })
        .or_else(|| suffixed(&chars));
    if let Some(p) = parsed.as_mut() {
        if COLLECTED_WORDS.iter().any(|w| has(w)) {
            p.kind = NumberKind::Volume;
        }
        if has("facsimile") && p.edge.is_none() {
            p.edge = Some(NumberEdge::Facsimile);
        }
    }
    ComicFilename {
        parsed,
        tags,
        ext: ext.to_ascii_lowercase(),
        annual: words.iter().any(|w| w == "annual"),
    }
}

fn split_ext(file: &str) -> (&str, &str) {
    match file.rfind('.') {
        Some(i) if !file[..i].trim_start_matches('.').is_empty() => (&file[..i], &file[i + 1..]),
        _ => (file, ""),
    }
}

fn strip_groups(s: &str) -> (String, Vec<String>) {
    let mut out = String::with_capacity(s.len());
    let mut tags = Vec::new();
    let mut rest = s;
    while let Some(c) = rest.chars().next() {
        let close = match c {
            '(' => Some(')'),
            '[' => Some(']'),
            '{' => Some('}'),
            _ => None,
        };
        if let Some(close) = close
            && let Some(end) = rest[1..].find(close)
        {
            tags.push(rest[1..=end].trim().to_owned());
            out.push(' ');
            rest = &rest[1 + end + 1..];
            continue;
        }
        out.push(c);
        rest = &rest[c.len_utf8()..];
    }
    (out, tags)
}

fn word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn read_number(chars: &[char], i: usize) -> Option<(usize, bool)> {
    let mut j = i;
    while j < chars.len() && chars[j].is_ascii_digit() {
        j += 1;
    }
    if j == i {
        return None;
    }
    if j + 1 < chars.len() && chars[j] == '.' && chars[j + 1].is_ascii_digit() {
        let mut k = j + 1;
        while k < chars.len() && chars[k].is_ascii_digit() {
            k += 1;
        }
        return Some((k, true));
    }
    Some((j, false))
}

fn suffix_word(chars: &[char], end: usize) -> Option<usize> {
    if end + 1 < chars.len() && chars[end] == '.' && chars[end + 1].is_alphabetic() {
        let mut k = end + 1;
        while k < chars.len() && chars[k].is_alphabetic() {
            k += 1;
        }
        return Some(k);
    }
    None
}

fn text(chars: &[char]) -> String {
    chars.iter().collect::<String>().trim().to_owned()
}

fn number_at(
    chars: &[char],
    start: usize,
    end: usize,
    fraction: bool,
    kind: NumberKind,
    prefix_end: usize,
) -> Option<ParsedNumber> {
    let number: f64 = text(&chars[start..end]).parse().ok()?;
    Some(ParsedNumber {
        kind,
        number,
        label: canonical(number),
        edge: fraction.then_some(NumberEdge::Decimal),
        prefix: text(&chars[..prefix_end]),
        sole_number: false,
        pos: start,
    })
}

fn explicit_issue(chars: &[char]) -> Option<ParsedNumber> {
    for i in 0..chars.len() {
        let hash = chars[i] == '#';
        let after = if hash {
            i + 1
        } else if starts_with_ci(chars, i, "issue") && (i == 0 || !word_char(chars[i - 1])) {
            i + 5
        } else {
            continue;
        };
        let mut j = after;
        while j < chars.len() && chars[j].is_whitespace() {
            j += 1;
        }
        let Some((end, fraction)) = read_number(chars, j) else {
            continue;
        };
        let mut p = number_at(chars, j, end, fraction, NumberKind::Issue, i)?;
        if let (false, Some(k)) = (fraction, suffix_word(chars, end)) {
            let word: String = chars[end + 1..k].iter().collect();
            p.label = format!("{}.{word}", p.label);
            p.edge = Some(NumberEdge::Suffixed);
        } else if hash && standalone(chars).iter().any(|&(s, _, _)| s > end) {
            p.edge = Some(NumberEdge::Ambiguous);
        }
        return Some(p);
    }
    None
}

fn standalone(chars: &[char]) -> Vec<(usize, usize, bool)> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let digit_at = if chars[i] == '-' { i + 1 } else { i };
        let free_before = i == 0 || !(word_char(chars[i - 1]) || chars[i - 1] == '.');
        if free_before && let Some((end, fraction)) = read_number(chars, digit_at) {
            let free_after = end == chars.len() || !(word_char(chars[end]) || chars[end] == '.');
            if free_after {
                out.push((i, end, fraction));
                i = end;
                continue;
            }
        }
        i += 1;
    }
    out
}

#[must_use]
pub fn name_numbers(name: &str) -> Vec<f64> {
    let (body, _) = strip_groups(name);
    let chars: Vec<char> = body.chars().collect();
    standalone(&chars)
        .into_iter()
        .filter_map(|(s, e, _)| text(&chars[s..e]).parse().ok())
        .collect()
}

fn trailing_number(chars: &[char]) -> Option<ParsedNumber> {
    let nums = standalone(chars);
    let mut pick = nums.len().checked_sub(1)?;
    if pick > 0 && word_before(chars, nums[pick].0).as_deref() == Some("of") {
        pick -= 1;
    }
    let (start, end, fraction) = nums[pick];
    let mut p = volume_keyword_before(chars, start).map_or_else(
        || number_at(chars, start, end, fraction, NumberKind::Issue, start),
        |kw| number_at(chars, start, end, fraction, NumberKind::Volume, kw),
    )?;
    p.sole_number = nums.len() == 1;
    Some(p)
}

fn word_before(chars: &[char], at: usize) -> Option<String> {
    let mut end = at;
    while end > 0 && (chars[end - 1].is_whitespace() || chars[end - 1] == '.') {
        end -= 1;
    }
    let mut start = end;
    while start > 0 && chars[start - 1].is_alphabetic() {
        start -= 1;
    }
    (start < end).then(|| chars[start..end].iter().collect::<String>().to_lowercase())
}

const VOLUME_WORDS: [&str; 4] = ["volume", "book", "vol", "v"];

fn volume_keyword_before(chars: &[char], at: usize) -> Option<usize> {
    let word = word_before(chars, at)?;
    if !VOLUME_WORDS.contains(&word.as_str()) {
        return None;
    }
    let mut end = at;
    while end > 0 && (chars[end - 1].is_whitespace() || chars[end - 1] == '.') {
        end -= 1;
    }
    Some(end - word.chars().count())
}

fn glued_volume(chars: &[char]) -> Option<ParsedNumber> {
    let mut found = None;
    for i in 0..chars.len() {
        if i > 0 && chars[i - 1].is_alphanumeric() {
            continue;
        }
        for kw in VOLUME_WORDS {
            if !starts_with_ci(chars, i, kw) {
                continue;
            }
            let mut j = i + kw.len();
            while j < chars.len() && (chars[j] == '.' || chars[j] == ' ') {
                j += 1;
            }
            if let Some((end, fraction)) = read_number(chars, j)
                && (end == chars.len() || !chars[end].is_alphanumeric())
            {
                found = number_at(chars, j, end, fraction, NumberKind::Volume, i);
            }
            break;
        }
    }
    found
}

fn suffixed(chars: &[char]) -> Option<ParsedNumber> {
    let mut found = None;
    for i in 0..chars.len() {
        if i > 0 && (word_char(chars[i - 1]) || chars[i - 1] == '.') {
            continue;
        }
        let Some((end, false)) = read_number(chars, i) else {
            continue;
        };
        if let Some(k) = suffix_word(chars, end) {
            let mut p = number_at(chars, i, end, false, NumberKind::Issue, i)?;
            let word: String = chars[end + 1..k].iter().collect();
            p.label = format!("{}.{word}", p.label);
            p.edge = Some(NumberEdge::Suffixed);
            found = Some(p);
        }
    }
    found
}

fn starts_with_ci(chars: &[char], at: usize, word: &str) -> bool {
    let n = word.chars().count();
    at + n <= chars.len()
        && chars[at..at + n]
            .iter()
            .zip(word.chars())
            .all(|(a, b)| a.to_ascii_lowercase() == b)
}

#[must_use]
pub fn canonical(n: f64) -> String {
    if n.fract() == 0.0 {
        format!("{}", n as i64)
    } else {
        format!("{n}")
    }
}

const NOT_GROUP_WORDS: [&str; 7] = [
    "variant", "cover", "print", "sized", "c2c", "mobile", "webrip",
];

#[must_use]
pub fn is_release_tag(tag: &str) -> bool {
    let t = tag.trim();
    let lower = t.to_lowercase();
    if lower == "digital" {
        return true;
    }
    if NOT_GROUP_WORDS.iter().any(|w| lower.contains(w)) {
        return false;
    }
    match t.rsplit_once('-') {
        Some((who, group)) => {
            !who.trim().is_empty()
                && !group.is_empty()
                && group.chars().all(|c| c.is_ascii_alphanumeric())
        }
        None => false,
    }
}

#[must_use]
pub fn is_mobile(tags: &[String]) -> bool {
    tags.iter().any(|t| {
        let l = t.to_lowercase();
        l.contains("mobile") || l.contains("webrip") || l.contains("web-rip")
    })
}

/// Source quality from tags: 2 = `(Digital)`, 1 = untagged, 0 = mobile/webrip.
#[must_use]
pub fn digital_tier(tags: &[String]) -> u8 {
    if is_mobile(tags) {
        0
    } else if tags.iter().any(|t| t.to_lowercase().contains("digital")) {
        2
    } else {
        1
    }
}

#[must_use]
pub fn is_generic(file: &str) -> bool {
    let (stem, _) = split_ext(file);
    let (body, tags) = strip_groups(stem);
    if tags.is_empty() || tags.iter().any(|t| is_release_tag(t)) {
        return false;
    }
    let words: Vec<&str> = body.split_whitespace().collect();
    let digits = |w: &str| !w.is_empty() && w.chars().all(|c| c.is_ascii_digit());
    matches!(
        words.as_slice(),
        [_, .., v, n, i, m]
            if v.eq_ignore_ascii_case("volume") && digits(n)
                && i.eq_ignore_ascii_case("issue") && digits(m)
    )
}

#[must_use]
pub fn split_year(name: &str) -> (String, Option<i32>) {
    let t = name.trim_end();
    if let Some(open) = t.rfind('(') {
        let inner = &t[open + 1..];
        if let Some(y) = inner.strip_suffix(')')
            && y.len() == 4
            && y.chars().all(|c| c.is_ascii_digit())
        {
            return (t[..open].trim_end().to_owned(), y.parse().ok());
        }
    }
    (t.to_owned(), None)
}

pub fn normalize_series(name: &str) -> String {
    let name = name.to_lowercase();
    let mut stripped = String::with_capacity(name.len());
    let chars: Vec<char> = name.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '('
            && i + 5 < chars.len()
            && chars[i + 1..i + 5].iter().all(char::is_ascii_digit)
            && chars[i + 5] == ')'
        {
            stripped.push(' ');
            i += 6;
            continue;
        }
        stripped.push(chars[i]);
        i += 1;
    }
    let s = crate::matching::normalize(&stripped);
    let words: Vec<&str> = s.split_whitespace().collect();
    let mut out: Vec<&str> = Vec::with_capacity(words.len());
    let mut k = 0;
    while k < words.len() {
        let w = words[k];
        let glued = ["volume", "vol"].iter().any(|kw| {
            w.strip_prefix(kw)
                .is_some_and(|d| !d.is_empty() && d.chars().all(|c| c.is_ascii_digit()))
        });
        if glued {
            k += 1;
            continue;
        }
        if (w == "vol" || w == "volume")
            && words
                .get(k + 1)
                .is_some_and(|n| n.chars().all(|c| c.is_ascii_digit()))
        {
            k += 2;
            continue;
        }
        out.push(w);
        k += 1;
    }
    out.join(" ")
}

#[must_use]
pub fn prefix_key(prefix: &str) -> String {
    let n = normalize_series(prefix);
    match n.strip_prefix("the ") {
        Some(rest) => rest.to_owned(),
        None => n,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComicKey {
    key: String,
    scene: Option<String>,
}

pub fn comic_key(prefix: &str) -> ComicKey {
    let raw = prefix.trim().trim_end_matches(['.', '-']);
    let glued = !raw.is_empty()
        && !raw.contains(char::is_whitespace)
        && raw.matches(['.', '-']).count() >= 2;
    let scene = glued
        .then(|| raw.split_once(['.', '-']))
        .flatten()
        .filter(|(head, _)| !head.is_empty())
        .map(|(_, rest)| prefix_key(rest))
        .filter(|k| !k.is_empty());
    ComicKey {
        key: prefix_key(prefix),
        scene,
    }
}

#[must_use]
pub fn same_comic(a: &ComicKey, b: &ComicKey) -> bool {
    if a.key.is_empty() || b.key.is_empty() {
        return false;
    }
    a.key == b.key || a.scene.as_ref() == Some(&b.key) || b.scene.as_ref() == Some(&a.key)
}

#[must_use]
pub fn tag_year(tags: &[String]) -> Option<i32> {
    tags.iter()
        .map(|t| t.trim())
        .find(|t| t.len() == 4 && t.chars().all(|c| c.is_ascii_digit()))
        .and_then(|t| t.parse().ok())
}

#[must_use]
pub fn similarity(a: &str, b: &str) -> f64 {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    if a.is_empty() && b.is_empty() {
        return 1.0;
    }
    let matched = matching_chars(&a, &b);
    2.0 * matched as f64 / (a.len() + b.len()) as f64
}

fn matching_chars(a: &[char], b: &[char]) -> usize {
    let mut queue = vec![(0, a.len(), 0, b.len())];
    let mut total = 0;
    while let Some((a_lo, a_hi, b_lo, b_hi)) = queue.pop() {
        let (i, j, k) = longest_match(a, b, a_lo, a_hi, b_lo, b_hi);
        if k == 0 {
            continue;
        }
        total += k;
        if a_lo < i && b_lo < j {
            queue.push((a_lo, i, b_lo, j));
        }
        if i + k < a_hi && j + k < b_hi {
            queue.push((i + k, a_hi, j + k, b_hi));
        }
    }
    total
}

fn longest_match(
    a: &[char],
    b: &[char],
    a_lo: usize,
    a_hi: usize,
    b_lo: usize,
    b_hi: usize,
) -> (usize, usize, usize) {
    let (mut bi, mut bj, mut bk) = (a_lo, b_lo, 0);
    let mut prev = vec![0usize; b_hi - b_lo + 1];
    for (i, ca) in a.iter().enumerate().take(a_hi).skip(a_lo) {
        let mut cur = vec![0usize; b_hi - b_lo + 1];
        for (j, cb) in b.iter().enumerate().take(b_hi).skip(b_lo) {
            if ca == cb {
                let k = prev[j - b_lo] + 1;
                cur[j - b_lo + 1] = k;
                if k > bk {
                    (bi, bj, bk) = (i + 1 - k, j + 1 - k, k);
                }
            }
        }
        prev = cur;
    }
    (bi, bj, bk)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceRank {
    pub full: bool,
    pub release: bool,
    pub digital: u8,
    pub archive: bool,
    pub size: i64,
    pub file: String,
}

impl SourceRank {
    #[must_use]
    pub fn of(name: &ComicFilename, file: &str, size: i64) -> Self {
        Self {
            full: !is_mobile(&name.tags),
            release: name.tags.iter().any(|t| is_release_tag(t)),
            digital: digital_tier(&name.tags),
            archive: matches!(name.ext.as_str(), "cbz" | "cbr"),
            size,
            file: file.to_owned(),
        }
    }

    /// `Less` when `self` should be kept over `other`; the filename tie-break
    /// keeps the ordering total and deterministic.
    #[must_use]
    pub fn keep_order(&self, other: &Self) -> Ordering {
        other
            .full
            .cmp(&self.full)
            .then(other.release.cmp(&self.release))
            .then(other.digital.cmp(&self.digital))
            .then(other.archive.cmp(&self.archive))
            .then(other.size.cmp(&self.size))
            .then(self.file.cmp(&other.file))
    }

    #[must_use]
    pub fn loss_reason(&self, lose: &Self, keep_ext: &str, lose_ext: &str) -> String {
        if self.full != lose.full {
            "this one is a mobile/webrip source".into()
        } else if self.release != lose.release {
            "kept file carries a release tag; this one has none".into()
        } else if self.digital != lose.digital {
            let tier = |t: u8| match t {
                2 => "(Digital)",
                1 => "not tagged (Digital)",
                _ => "mobile/webrip",
            };
            format!(
                "kept file is {}; this one is {}",
                tier(self.digital),
                tier(lose.digital)
            )
        } else if self.archive != lose.archive {
            format!("kept file is {keep_ext}; this one is {lose_ext}")
        } else if self.size != lose.size {
            format!("kept file is larger ({} vs {} bytes)", self.size, lose.size)
        } else {
            "identical rank; kept the first by name".into()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(file: &str) -> ParsedNumber {
        parse(file)
            .parsed
            .unwrap_or_else(|| panic!("{file}: no number"))
    }

    #[test]
    fn trailing_number_after_stripping_tags() {
        let x = p("Saga 03 (2012) (Digital) (Empire).cbz");
        assert_eq!(
            (x.kind, x.number, x.label.as_str()),
            (NumberKind::Issue, 3.0, "3")
        );
        assert_eq!(x.edge, None);
        assert_eq!(x.prefix, "Saga");
    }

    #[test]
    fn underscores_are_spaces() {
        let x = p("Saga_026_(2015).cbr");
        assert_eq!((x.number, x.prefix.as_str()), (26.0, "Saga"));
    }

    #[test]
    fn explicit_issue_beats_volume_and_year() {
        let x = p("The Amazing Spider-Man (2022) Volume 06 Issue 008.cbr");
        assert_eq!((x.kind, x.number), (NumberKind::Issue, 8.0));
        assert!(x.prefix.ends_with("Volume 06"), "{}", x.prefix);
        assert!((p("Batman #12 (2016).cbz").number - 12.0).abs() < f64::EPSILON);
    }

    #[test]
    fn padding_does_not_change_the_number() {
        assert_eq!(p("All Star Superman 07 (2007).cbr").label, "7");
        assert_eq!(p("All Star Superman 007 (2007).cbr").label, "7");
    }

    #[test]
    fn number_glued_to_another_number_is_not_the_issue() {
        let x = p("Amazing Spider-Man 1000-Queen in Black CGD 2026 001 (2026).cbz");
        assert!((x.number - 1.0).abs() < f64::EPSILON);
    }

    #[test]
    fn decimal_issue_is_an_edge() {
        let x = p("Amazing Spider-Man 605.1 (2009).cbz");
        assert_eq!((x.number, x.label.as_str()), (605.1, "605.1"));
        assert_eq!(x.edge, Some(NumberEdge::Decimal));
    }

    #[test]
    fn suffixed_number_is_an_edge() {
        let x = p("Amazing Spider-Man 065.Deaths (2025) (Digital) (Shan-Empire).cbz");
        assert_eq!((x.kind, x.number), (NumberKind::Issue, 65.0));
        assert_eq!(x.label, "65.Deaths");
        assert_eq!(x.edge, Some(NumberEdge::Suffixed));
    }

    #[test]
    fn volumes_are_their_own_kind() {
        let x = p("Lazarus v07 (2023) (Digital) (EJGriffin-Empire).cbz");
        assert_eq!(
            (x.kind, x.number, x.prefix.as_str()),
            (NumberKind::Volume, 7.0, "Lazarus")
        );
        let x = p("bb-green.lantern.earth.one.volume.1.pdf");
        assert_eq!((x.kind, x.number), (NumberKind::Volume, 1.0));
        let x = p("Green Lantern - Earth One  v01 (2018) (digital) (Son of Ultron-Empire).cbr");
        assert_eq!((x.kind, x.number), (NumberKind::Volume, 1.0));
        let x = p("Saga Vol. 2 (2013).cbz");
        assert_eq!((x.kind, x.number), (NumberKind::Volume, 2.0));
        let x = p("Blackest Night 10th Anniversary Omnibus v01 (2019) (hybrid).cbz");
        assert_eq!((x.kind, x.number), (NumberKind::Volume, 1.0));
    }

    #[test]
    fn issue_after_a_volume_word_is_still_the_issue() {
        let x = p("Batman Vol 3 012 (2017).cbz");
        assert_eq!((x.kind, x.number), (NumberKind::Issue, 12.0));
    }

    #[test]
    fn single_volume_without_a_number_is_unparsed() {
        assert!(parse("Brit (2003).cbr").parsed.is_none());
        assert!(
            parse("Brit - Red White Black And Blue.cbr")
                .parsed
                .is_none()
        );
        assert!(
            parse("Spider-Verse (2015) (Digital) (F) (Zone-Empire).cbr")
                .parsed
                .is_none()
        );
    }

    #[test]
    fn tags_and_extension_are_kept() {
        let f = parse("Amazing Spider-Man 008 (2025) (Digital) (Shan-Empire).CBZ");
        assert_eq!(f.tags, vec!["2025", "Digital", "Shan-Empire"]);
        assert_eq!(f.ext, "cbz");
    }

    #[test]
    fn release_tags_exclude_bare_years() {
        assert!(!is_release_tag("2025"));
        assert!(is_release_tag("Digital"));
        assert!(is_release_tag("Shan-Empire"));
    }

    #[test]
    fn digital_tier_ranks_sources() {
        let t = |v: &[&str]| digital_tier(&v.iter().map(ToString::to_string).collect::<Vec<_>>());
        assert_eq!(t(&["2010", "digital-Empire"]), 2);
        assert_eq!(t(&["2007", "Empire-Megan"]), 1);
        assert_eq!(t(&["2020", "digital-mobile", "Empire"]), 0);
        assert_eq!(t(&["webrip"]), 0);
    }

    #[test]
    fn normalize_series_drops_years_and_volume_words() {
        assert_eq!(
            normalize_series("The Amazing Spider-Man (2022)"),
            "the amazing spider man"
        );
        assert_eq!(normalize_series("Saga Vol 2"), "saga");
        assert_eq!(normalize_series("Saga vol07"), "saga");
    }

    #[test]
    fn similarity_matches_difflib() {
        assert!((similarity("abcd", "bcde") - 0.75).abs() < f64::EPSILON);
        assert!((similarity("", "") - 1.0).abs() < f64::EPSILON);
        assert!(similarity("abc", "xyz").abs() < f64::EPSILON);
        assert!((similarity("amazing spider man", "the amazing spider man") - 0.9).abs() < 1e-9);
    }

    #[test]
    fn generic_names_are_volume_issue_renames_without_tags() {
        assert!(is_generic(
            "The Amazing Spider-Man (2025) Volume 01 Issue 008.cbz"
        ));
        assert!(is_generic(
            "Absolute Wonder Woman (2024) Volume 01 Issue 001.cbz"
        ));
        assert!(!is_generic(
            "Amazing Spider-Man 008 (2025) (Digital) (Shan-Empire).cbz"
        ));
        assert!(!is_generic("Invincible 075 (2010).cbr"));
        assert!(!is_generic("Volume 01 Issue 008 (2025).cbz"));
        assert!(!is_generic("X (2025) (Digital) Volume 01 Issue 008.cbz"));
    }

    #[test]
    fn split_year_peels_a_trailing_year() {
        assert_eq!(split_year("Saga (2012)"), ("Saga".to_owned(), Some(2012)));
        assert_eq!(split_year("Brit"), ("Brit".to_owned(), None));
    }

    #[test]
    fn hash_with_a_later_number_is_ambiguous_and_facsimile_is_an_edge() {
        let x = p(
            "Marvel Super Heroes Secret Wars #10 Facsimile Edition 001 (1985) (c2c) (digital) (Marika-Empire).cbz",
        );
        assert!((x.number - 10.0).abs() < f64::EPSILON);
        assert_eq!(x.edge, Some(NumberEdge::Ambiguous));
        let x = p("Marvel Super Heroes Secret Wars #10 Facsimile Edition.cbz");
        assert_eq!(x.edge, Some(NumberEdge::Facsimile));
        let x = p("Civil War 001 Facsimile Edition (2006 2025) (digital) (Marika-Empire).cbz");
        assert_eq!((x.number, x.edge), (1.0, Some(NumberEdge::Facsimile)));
        let x = p("Batman #12 (2016).cbz");
        assert_eq!(x.edge, None);
    }

    #[test]
    fn hash_with_a_suffix_is_suffixed() {
        let x = p("Spider-Gwen #1.MU (2015).cbz");
        assert_eq!((x.number, x.label.as_str()), (1.0, "1.MU"));
        assert_eq!(x.edge, Some(NumberEdge::Suffixed));
    }

    #[test]
    fn of_n_takes_the_number_before_it() {
        assert!(
            (p("Deadpools Secret Secret Wars 03 (of 04) (2015).cbr").number - 3.0).abs()
                < f64::EPSILON
        );
        assert!((p("Master of Kung Fu 02 of 04 (2015).cbr").number - 2.0).abs() < f64::EPSILON);
        assert_eq!(
            p("Master of Kung Fu 02 of 04 (2015).cbr").prefix,
            "Master of Kung Fu"
        );
    }

    #[test]
    fn collected_edition_words_make_a_volume() {
        for f in [
            "Saga TPB 2 (2013).cbz",
            "Saga HC 1 (2014).cbz",
            "Invincible Compendium 1 (2011).cbz",
            "Saga Deluxe Edition 1 (2014).cbz",
            "Invincible Omnibus 02 (2012).cbz",
            "Saga Book 3 (2019).cbz",
            "Lazarus Vol 04 TPB (2016) (Digital) (DR & Quinch-Empire).cbr",
            "Saga 1 (2014) (TPB).cbz",
        ] {
            assert_eq!(p(f).kind, NumberKind::Volume, "{f}");
        }
    }

    #[test]
    fn annual_is_noted() {
        assert!(parse("Invincible Annual 01 (2011).cbz").annual);
        assert!(!parse("Invincible 001 (2003).cbz").annual);
    }

    #[test]
    fn a_later_glued_volume_beats_a_series_name_number() {
        let x = p("Spider-Man 2099 v01 - Out of Time (2014).cbz");
        assert_eq!((x.kind, x.number), (NumberKind::Volume, 1.0));
        let x = p("Batman v2 012 (2012).cbz");
        assert_eq!((x.kind, x.number), (NumberKind::Issue, 12.0));
    }

    #[test]
    fn sole_number_is_flagged_for_series_name_checks() {
        assert!(p("Spider-Man 2099 (2014).cbz").sole_number);
        assert!(!p("Secret Wars 2099 001 (2015).cbz").sole_number);
        assert!((p("1602 - Witch Hunter Angela 004 (2015).cbr").number - 4.0).abs() < f64::EPSILON);
        assert_eq!(name_numbers("Spider-Man 2099 (2014)"), vec![2099.0]);
        assert_eq!(
            name_numbers("1602 Witch Hunter Angela (2015)"),
            vec![1602.0]
        );
    }

    #[test]
    fn loose_tags_are_not_release_tags() {
        for t in [
            "F",
            "c2c",
            "C2C REMIX",
            "Variant",
            "2nd Printing Variant Cover",
            "hybrid",
            "2006 2025",
            "2 covers",
            "of 04",
            "Image",
            "Zhang Chin Ant-Sized variant",
            "digital-mobile",
            "Digital-Infinite Comic",
        ] {
            assert!(!is_release_tag(t), "{t}");
        }
        for t in [
            "Digital",
            "digital",
            "Shan-Empire",
            "Son of Ultron-Empire",
            "Digital-Empire",
            "Archangel+Zone-Empire",
            "DR & Quinch-Empire",
            "Pyrate-DCP",
        ] {
            assert!(is_release_tag(t), "{t}");
        }
    }

    #[test]
    fn same_comic_allows_the_and_a_scene_token_only() {
        let k = comic_key;
        assert!(same_comic(
            &k("The Amazing Spider-Man   Volume 06"),
            &k("Amazing Spider-Man")
        ));
        assert!(same_comic(&k("All-Star Superman"), &k("All Star Superman")));
        assert!(same_comic(
            &k("bb-green.lantern.earth.one."),
            &k("Green Lantern - Earth One")
        ));
        for (a, b) in [
            ("Secret Wars Journal", "Secret Wars"),
            ("Absolute Batman", "Batman"),
            ("Ultimate Spider-Man", "Spider-Man"),
            ("Superior Spider-Man", "Spider-Man"),
            ("Uncanny X-Men", "X-Men"),
            ("Absolute Wonder Woman   Volume 01", "Wonder Woman"),
            ("Invincible", ""),
            ("", ""),
        ] {
            assert!(!same_comic(&k(a), &k(b)), "{a} vs {b}");
        }
    }

    #[test]
    fn tag_year_takes_the_first_bare_year() {
        let t = |v: &[&str]| tag_year(&v.iter().map(ToString::to_string).collect::<Vec<_>>());
        assert_eq!(t(&["2016", "Digital"]), Some(2016));
        assert_eq!(t(&["2006 2025", "digital"]), None);
        assert_eq!(t(&["Digital"]), None);
    }

    #[test]
    fn keep_order_prefers_release_digital_archive_then_size() {
        let r = |f: &str, size: i64| SourceRank::of(&parse(f), f, size);
        let digital = r("Saga 03 (2012) (Digital) (Empire-X).cbz", 10);
        let untagged = r("Saga 03 (2012).cbz", 99);
        let mobile = r("Saga 03 (2012) (digital-mobile).cbz", 999);
        let pdf = r("Saga 03 (2012).pdf", 99);
        assert_eq!(digital.keep_order(&untagged), Ordering::Less);
        assert_eq!(untagged.keep_order(&mobile), Ordering::Less);
        assert_eq!(untagged.keep_order(&pdf), Ordering::Less);
        let a = r("Saga 03 (2012) (a).cbz", 99);
        let b = r("Saga 03 (2012) (b).cbz", 99);
        assert_eq!(a.keep_order(&b), Ordering::Less);
        assert_eq!(b.keep_order(&a), Ordering::Greater);
        assert_eq!(a.keep_order(&a.clone()), Ordering::Equal);
        assert_eq!(
            digital.loss_reason(&untagged, "cbz", "cbz"),
            "kept file carries a release tag; this one has none"
        );
        assert_eq!(
            untagged.loss_reason(&pdf, "cbz", "pdf"),
            "kept file is cbz; this one is pdf"
        );
    }
}
