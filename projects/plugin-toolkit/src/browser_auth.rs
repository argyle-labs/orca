use anyhow::{Context, Result, bail};
use rand::Rng;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::TcpListener;

/// Open `url` in the user's default browser. The URL is passed as a single
/// argv entry, never through a shell.
pub fn open_url(url: &str) -> Result<()> {
    #[cfg(target_os = "macos")]
    let opener = "open";
    #[cfg(target_os = "linux")]
    let opener = "xdg-open";
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    bail!("cannot open a browser on this platform; visit {url} manually");

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        std::process::Command::new(opener)
            .arg(url)
            .spawn()
            .with_context(|| format!("failed to launch `{opener}`"))?;
        Ok(())
    }
}

/// RFC 7636 PKCE pair using the S256 method.
#[derive(Debug, Clone)]
pub struct Pkce {
    pub verifier: String,
    pub challenge: String,
}

impl Pkce {
    pub fn generate() -> Self {
        let mut bytes = [0u8; 32];
        rand::rng().fill_bytes(&mut bytes);
        Self::from_verifier(utils::encoding::base64url_encode(&bytes))
    }

    fn from_verifier(verifier: String) -> Self {
        let challenge =
            utils::encoding::base64url_encode(&utils::hash::sha256(verifier.as_bytes()));
        Self {
            verifier,
            challenge,
        }
    }
}

/// Bind an ephemeral port on 127.0.0.1 for an OAuth redirect.
pub fn bind_loopback() -> Result<TcpListener> {
    TcpListener::bind("127.0.0.1:0").context("failed to bind loopback callback port")
}

/// Accept one redirect on `listener`, answer it with a "you can close this tab"
/// page, and return its decoded query params. Errors unless `state` matches
/// `expected_state`.
pub fn receive_callback(
    listener: TcpListener,
    expected_state: &str,
) -> Result<HashMap<String, String>> {
    listener.set_nonblocking(false)?;
    let (mut stream, _) = listener.accept().context("failed to accept callback")?;

    let mut buf = [0u8; 8192];
    let n = stream.read(&mut buf).context("failed to read callback")?;
    let request = String::from_utf8_lossy(&buf[..n]);

    let body = b"<html><body><h2>Authorized!</h2><p>You can close this tab.</p></body></html>";
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    _ = stream.write_all(response.as_bytes());
    _ = stream.write_all(body);

    let target = request
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .unwrap_or("");
    let params = query_params(target);

    if params.get("state").map(String::as_str) != Some(expected_state) {
        bail!("state mismatch — possible CSRF; try again");
    }
    Ok(params)
}

/// Decoded value of query param `name` in `redirect_url`, for providers whose
/// redirect lands on a non-loopback page the user copies back.
pub fn extract_query_param(redirect_url: &str, name: &str) -> Option<String> {
    query_params(redirect_url).remove(name)
}

fn query_params(url: &str) -> HashMap<String, String> {
    let without_fragment = url.split_once('#').map_or(url, |(u, _)| u);
    let Some((_, query)) = without_fragment.split_once('?') else {
        return HashMap::new();
    };
    query
        .split('&')
        .filter(|p| !p.is_empty())
        .filter_map(|pair| {
            let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
            Some((form_decode(k)?, form_decode(v)?))
        })
        .collect()
}

fn form_decode(s: &str) -> Option<String> {
    utils::url::decode(&s.replace('+', " ")).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpStream;

    #[test]
    fn pkce_matches_rfc7636_appendix_b_vector() {
        let p = Pkce::from_verifier("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk".into());
        assert_eq!(p.challenge, "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
    }

    #[test]
    fn pkce_generate_is_32_bytes_url_safe_no_pad() {
        let p = Pkce::generate();
        assert_eq!(p.verifier.len(), 43);
        assert_eq!(p.challenge.len(), 43);
        assert!(
            p.verifier
                .chars()
                .chain(p.challenge.chars())
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        );
        assert_eq!(
            utils::encoding::base64url_decode(&p.verifier)
                .unwrap()
                .len(),
            32
        );
        assert_eq!(
            Pkce::from_verifier(p.verifier.clone()).challenge,
            p.challenge
        );
        assert_ne!(Pkce::generate().verifier, p.verifier);
    }

    #[test]
    fn extract_query_param_decodes_value() {
        let url =
            "https://www.amazon.com/ap/maplanding?openid.oa2.authorization_code=AB%2Fc+d&x=1#frag";
        assert_eq!(
            extract_query_param(url, "openid.oa2.authorization_code").as_deref(),
            Some("AB/c d")
        );
        assert_eq!(extract_query_param(url, "x").as_deref(), Some("1"));
    }

    #[test]
    fn extract_query_param_missing_is_none() {
        assert_eq!(extract_query_param("https://h/p?a=1", "b"), None);
        assert_eq!(extract_query_param("https://h/p", "a"), None);
        assert_eq!(extract_query_param("https://h/p#a=1", "a"), None);
    }

    fn spawn_callback_client(port: u16, request: &'static str) -> std::thread::JoinHandle<()> {
        std::thread::spawn(move || {
            let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect");
            stream.write_all(request.as_bytes()).expect("write");
            let mut sink = Vec::new();
            _ = stream.read_to_end(&mut sink);
        })
    }

    #[test]
    fn receive_callback_returns_params_on_state_match() {
        let listener = bind_loopback().unwrap();
        let port = listener.local_addr().unwrap().port();
        let client = spawn_callback_client(
            port,
            "GET /callback?state=st8&code=the-code HTTP/1.1\r\nHost: localhost\r\n\r\n",
        );
        let params = receive_callback(listener, "st8").unwrap();
        assert_eq!(params.get("code").map(String::as_str), Some("the-code"));
        client.join().unwrap();
    }

    #[test]
    fn receive_callback_rejects_state_mismatch() {
        let listener = bind_loopback().unwrap();
        let port = listener.local_addr().unwrap().port();
        let client =
            spawn_callback_client(port, "GET /callback?code=x&state=wrong HTTP/1.1\r\n\r\n");
        let err = receive_callback(listener, "expected").unwrap_err();
        assert!(err.to_string().contains("state mismatch"));
        client.join().unwrap();
    }

    #[test]
    fn receive_callback_rejects_missing_state() {
        let listener = bind_loopback().unwrap();
        let port = listener.local_addr().unwrap().port();
        let client = spawn_callback_client(port, "GET /callback?code=x HTTP/1.1\r\n\r\n");
        assert!(receive_callback(listener, "expected").is_err());
        client.join().unwrap();
    }
}
