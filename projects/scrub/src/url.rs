use crate::{REDACTED, is_sensitive_key};

const SENSITIVE_PARAMS: &[&str] = &[
    "signature",
    "sig",
    "credential",
    "x-amz-signature",
    "x-amz-credential",
    "x-amz-security-token",
];

fn hex(b: u8) -> Option<u8> {
    char::from(b)
        .to_digit(16)
        .and_then(|d| u8::try_from(d).ok())
}

#[must_use]
pub fn percent_decode(s: &str) -> String {
    let mut out = Vec::with_capacity(s.len());
    let mut bytes = s.bytes();
    while let Some(b) = bytes.next() {
        match b {
            b'%' => {
                let mut ahead = bytes.clone();
                match (ahead.next().and_then(hex), ahead.next().and_then(hex)) {
                    (Some(h), Some(l)) => {
                        out.push(h * 16 + l);
                        bytes = ahead;
                    }
                    _ => out.push(b'%'),
                }
            }
            b'+' => out.push(b' '),
            b => out.push(b),
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[must_use]
pub fn is_sensitive_param(raw: &str) -> bool {
    let name = percent_decode(raw);
    is_sensitive_key(&name)
        || SENSITIVE_PARAMS
            .iter()
            .any(|p| name.eq_ignore_ascii_case(p))
}

fn redact_query(tail: &str) -> String {
    let Some((before, query)) = tail.split_once('?') else {
        return tail.to_owned();
    };
    let (query, fragment) = query
        .split_once('#')
        .map_or((query, None), |(q, f)| (q, Some(f)));
    let query: Vec<String> = query
        .split('&')
        .map(|pair| match pair.split_once('=') {
            Some((k, _)) if is_sensitive_param(k) => format!("{k}={REDACTED}"),
            _ => pair.to_owned(),
        })
        .collect();
    let mut out = format!("{before}?{}", query.join("&"));
    if let Some(f) = fragment {
        out.push('#');
        out.push_str(f);
    }
    out
}

fn clean_token(token: &str) -> String {
    if let Some((scheme, rest)) = token.split_once("://") {
        let rest = rest.rsplit_once('@').map_or_else(
            || rest.to_owned(),
            |(_, after)| format!("{REDACTED}@{after}"),
        );
        return format!("{scheme}://{}", redact_query(&rest));
    }
    let token = match token.rsplit_once('@') {
        Some((userinfo, after)) if userinfo.contains(':') => format!("{REDACTED}@{after}"),
        _ => token.to_owned(),
    };
    redact_query(&token)
}

#[must_use]
pub fn redact_url(token: &str) -> Option<String> {
    let clean = clean_token(token);
    (clean != token).then_some(clean)
}

#[must_use]
pub fn redact_urls(text: &str) -> Option<String> {
    let mut out = String::with_capacity(text.len());
    let mut token = String::new();
    for c in text.chars() {
        if c.is_whitespace() {
            out.push_str(&clean_token(&token));
            token.clear();
            out.push(c);
        } else {
            token.push(c);
        }
    }
    out.push_str(&clean_token(&token));
    (out != text).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn userinfo_is_over_redacted_when_ambiguous() {
        assert_eq!(
            redact_url("postgres://u:pa/ss@db/x").unwrap(),
            format!("postgres://{REDACTED}@db/x")
        );
        assert_eq!(
            redact_url("u:p#w@host:6379").unwrap(),
            format!("{REDACTED}@host:6379")
        );
        assert!(redact_url("ops@example.com").is_none());
        assert!(redact_url("https://example.com/x").is_none());
    }

    #[test]
    fn tokens_inside_free_text_are_cleaned() {
        assert_eq!(
            redact_urls("fetch https://a:b@cfg.example.com/x then retry").unwrap(),
            format!("fetch https://{REDACTED}@cfg.example.com/x then retry")
        );
        assert!(redact_urls("nothing to see").is_none());
    }

    #[test]
    fn sensitive_query_params_are_redacted_and_others_kept() {
        assert_eq!(
            redact_url("https://cfg.example.com/c.json?token=abc&v=2#top").unwrap(),
            format!("https://cfg.example.com/c.json?token={REDACTED}&v=2#top")
        );
        assert_eq!(
            redact_url("https://x.example.com/a?api%5Fkey=x&v=1").unwrap(),
            format!("https://x.example.com/a?api%5Fkey={REDACTED}&v=1")
        );
        assert!(redact_url("https://cfg.example.com/c.json?v=2").is_none());
    }

    #[test]
    fn presigned_s3_urls_are_redacted() {
        let url = "https://bucket.s3.amazonaws.com/k?X-Amz-Algorithm=AWS4-HMAC-SHA256\
                   &X-Amz-Credential=AKIA%2F20260101&X-Amz-Signature=deadbeef\
                   &X-Amz-Security-Token=tok&sig=s1&X-Amz-Expires=60";
        let out = redact_url(url).unwrap();
        for leaked in ["AKIA", "deadbeef", "=tok", "s1"] {
            assert!(!out.contains(leaked), "{leaked} in {out}");
        }
        assert!(
            out.contains("X-Amz-Algorithm=AWS4-HMAC-SHA256") && out.contains("X-Amz-Expires=60")
        );
    }

    #[test]
    fn percent_decode_handles_plus_and_bad_escapes() {
        assert_eq!(percent_decode("a%5Fb+c%zz%"), "a_b c%zz%");
    }
}
