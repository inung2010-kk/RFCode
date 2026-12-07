//! The one HTTPS client the engine uses for ChatGPT sign-in (ADR-0003 §3.4, §3.5; C1).
//!
//! - One origin, `https://auth.openai.com`: the token, revoke and JWKS endpoints all live there
//!   (ADR-0003 37행, 68행, 70행; the issuer's discovery document names the same origin for
//!   `jwks_uri`). A caller passes a path only, never a URL.
//! - https only, redirects never followed (a 3xx is an error), no proxy, HTTP/1.1, no cookies, no
//!   decompression, a size cap on every body, 10 s to connect and 30 s in all.
//! - TLS: rustls with the `ring` provider, chain checked by the macOS trust store (Security
//!   framework, via rustls-platform-verifier), so a company root the user or MDM installed works.
//! - Errors are codes. No body, header or URL is ever put into an error or a `Debug`.

use crate::auth::chatgpt::encode;
use rustls_platform_verifier::BuilderVerifierExt;
use std::sync::Arc;
use std::time::Duration;

pub const ORIGIN: &str = "https://auth.openai.com";
/// Token and JWKS replies are a few KiB; anything near this is not one of them.
pub const MAX_BODY: usize = 256 * 1024;
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
pub const TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HttpError {
    /// The TLS setup or the client could not be made.
    Build,
    /// Not a plain absolute path on our origin.
    Path,
    Connect,
    Timeout,
    /// The server tried to send us elsewhere. Only the status is kept.
    Redirect(u16),
    TooLarge,
    /// The connection broke or the reply was not HTTP.
    Transfer,
}

/// Any status but 3xx. The caller reads `body` (e.g. an OAuth `error` code); it is never logged.
pub struct Response {
    pub status: u16,
    pub body: Vec<u8>,
}

impl std::fmt::Debug for Response {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Response").field("status", &self.status).field("body_len", &self.body.len()).finish()
    }
}

#[derive(Debug)]
pub struct Https {
    client: reqwest::Client,
    origin: &'static str,
}

impl Https {
    pub fn new() -> Result<Self, HttpError> {
        Self::build(ORIGIN, true)
    }

    fn build(origin: &'static str, https_only: bool) -> Result<Self, HttpError> {
        // rustls 0.23.48 marks this deprecated only because `ring` has no post-quantum key exchange
        // (X25519MLKEM768 is aws-lc-rs only). The plan (chatgpt-plan-gaps §4-1) chose `ring`; the
        // trade-off is written up in the C1 PR for GUARD3/ATLAS.
        #[allow(deprecated)]
        let provider = rustls::crypto::ring::default_provider();
        let tls = rustls::ClientConfig::builder_with_provider(Arc::new(provider))
            .with_safe_default_protocol_versions()
            .map_err(|_| HttpError::Build)?
            .with_platform_verifier()
            .map_err(|_| HttpError::Build)?
            .with_no_client_auth();
        let client = reqwest::Client::builder()
            .tls_backend_preconfigured(tls)
            .https_only(https_only)
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .http1_only()
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(TIMEOUT)
            .user_agent(concat!("rf-engine/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|_| HttpError::Build)?;
        Ok(Self { client, origin })
    }

    pub async fn get(&self, path: &str) -> Result<Response, HttpError> {
        self.send(self.client.get(self.url(path)?)).await
    }

    /// `application/x-www-form-urlencoded` POST (the token and revoke endpoints).
    pub async fn post_form(&self, path: &str, form: &[(&str, &str)]) -> Result<Response, HttpError> {
        let body: Vec<String> = form.iter().map(|(k, v)| format!("{}={}", encode(k), encode(v))).collect();
        let req = self
            .client
            .post(self.url(path)?)
            .header(reqwest::header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(body.join("&"));
        self.send(req).await
    }

    /// `origin + path`, and the parsed result must still be on `origin` with no query or user part.
    fn url(&self, path: &str) -> Result<reqwest::Url, HttpError> {
        let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '/' | '.' | '-' | '_');
        if !path.starts_with('/') || path.starts_with("//") || !path.chars().all(plain) {
            return Err(HttpError::Path);
        }
        let url = reqwest::Url::parse(&format!("{}{path}", self.origin)).map_err(|_| HttpError::Path)?;
        if url.origin().ascii_serialization() != self.origin || url.path() != path {
            return Err(HttpError::Path);
        }
        Ok(url)
    }

    async fn send(&self, req: reqwest::RequestBuilder) -> Result<Response, HttpError> {
        let mut resp = req.send().await.map_err(kind)?;
        let status = resp.status().as_u16();
        if (300..400).contains(&status) {
            return Err(HttpError::Redirect(status));
        }
        if resp.content_length().is_some_and(|n| n > MAX_BODY as u64) {
            return Err(HttpError::TooLarge);
        }
        let mut body = Vec::new();
        while let Some(chunk) = resp.chunk().await.map_err(kind)? {
            if body.len() + chunk.len() > MAX_BODY {
                return Err(HttpError::TooLarge);
            }
            body.extend_from_slice(&chunk);
        }
        Ok(Response { status, body })
    }
}

/// reqwest's error carries the URL and its own text; only the kind survives.
fn kind(e: reqwest::Error) -> HttpError {
    if e.is_timeout() {
        HttpError::Timeout
    } else if e.is_connect() {
        HttpError::Connect
    } else if e.is_builder() || e.is_redirect() {
        HttpError::Path
    } else {
        HttpError::Transfer
    }
}

#[cfg(test)]
mod tests {
    //! A plain-HTTP fake on 127.0.0.1 stands in for the server (`build(.., false)`); the real
    //! constructor is checked for https-only and the TLS setup without any network.
    use super::*;
    use std::io::{Read, Write};
    use std::net::{Ipv4Addr, TcpListener};
    use std::sync::mpsc;

    const SECRET: &str = "sk-SECRETBODY-9f8e7d";

    /// Serves `reply` to each of `n` connections and hands back what was asked.
    fn fake(n: usize, reply: Vec<u8>) -> (&'static str, mpsc::Receiver<String>) {
        let l = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let origin: &'static str = Box::leak(format!("http://127.0.0.1:{}", l.local_addr().unwrap().port()).into());
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            for s in l.incoming().take(n) {
                let mut s = s.unwrap();
                let mut buf = vec![0; 16 * 1024];
                let got = s.read(&mut buf).unwrap();
                tx.send(String::from_utf8_lossy(&buf[..got]).into_owned()).unwrap();
                let _ = s.write_all(&reply);
            }
        });
        (origin, rx)
    }

    fn http(head: &str, body: &str) -> Vec<u8> {
        format!("HTTP/1.1 {head}\r\nX-Leak: {SECRET}\r\nConnection: close\r\n\r\n{body}").into_bytes()
    }

    #[tokio::test]
    async fn the_real_client_builds_and_will_not_speak_plain_http() {
        let h = Https::new().unwrap();
        assert_eq!(h.url("/.well-known/jwks.json").unwrap().as_str(), "https://auth.openai.com/.well-known/jwks.json");
        let (origin, rx) = fake(1, http("200 OK", "{}"));
        let plain = Https { client: h.client.clone(), origin };
        assert_eq!(plain.get("/x").await.map(|_| ()), Err(HttpError::Path));
        assert!(rx.recv_timeout(Duration::from_millis(300)).is_err(), "nothing may reach the server");
    }

    #[test]
    fn non_ascii_hosts_are_refused_and_the_origin_still_parses() {
        // `idna_adapter = 1.0.0` (Cargo.toml) turns IDNA off; this pins that choice.
        for u in ["https://bücher.example/", "https://xn--bcher-kva.example\u{2024}/", "https://аuth.openai.com/"] {
            assert!(reqwest::Url::parse(u).is_err(), "{u:?}");
        }
        let o = reqwest::Url::parse(ORIGIN).unwrap();
        assert_eq!(
            (o.scheme(), o.host_str(), o.origin().ascii_serialization().as_str()),
            ("https", Some("auth.openai.com"), ORIGIN)
        );
        assert_eq!(Https::new().unwrap().url("/ü").map(|_| ()), Err(HttpError::Path));
    }

    #[test]
    fn only_plain_paths_on_the_origin() {
        let h = Https::new().unwrap();
        for p in [
            "",
            "x",
            "//evil.test/a",
            "/a?b=c",
            "/a#b",
            "/a@b",
            "/a/../b",
            "/%2e%2e/b",
            "/a b",
            "/a\\b",
            ":443/a",
            "/.",
            "/a/./b",
            "/a/..",
        ] {
            assert_eq!(h.url(p).map(|_| ()), Err(HttpError::Path), "{p:?}");
        }
        assert!(h.url("/api/accounts/oauth/token").is_ok());
    }

    #[tokio::test]
    async fn a_redirect_is_an_error_and_is_not_followed() {
        let (origin, rx) = fake(2, http(&format!("302 Found\r\nLocation: /next?t={SECRET}"), ""));
        let h = Https::build(origin, false).unwrap();
        let e = h.get("/a").await.unwrap_err();
        assert_eq!(e, HttpError::Redirect(302));
        assert!(!format!("{e:?}").contains(SECRET));
        rx.recv().unwrap();
        assert!(rx.recv_timeout(Duration::from_millis(300)).is_err(), "followed the redirect");
    }

    #[tokio::test]
    async fn bodies_over_the_cap_are_refused_with_or_without_a_length() {
        let big = "a".repeat(MAX_BODY + 1);
        let (origin, _rx) = fake(1, http(&format!("200 OK\r\nContent-Length: {}", big.len()), &big));
        assert_eq!(Https::build(origin, false).unwrap().get("/a").await.map(|_| ()), Err(HttpError::TooLarge));
        let (origin, _rx) = fake(1, http("200 OK", &big));
        assert_eq!(Https::build(origin, false).unwrap().get("/a").await.map(|_| ()), Err(HttpError::TooLarge));
        // A huge declared length is refused at once, before any of the body is read.
        let (origin, _rx) = fake(1, http("200 OK\r\nContent-Length: 1000000000", "abc"));
        assert_eq!(Https::build(origin, false).unwrap().get("/a").await.map(|_| ()), Err(HttpError::TooLarge));
        let fits = "a".repeat(MAX_BODY);
        let (origin, _rx) = fake(1, http("200 OK", &fits));
        assert_eq!(Https::build(origin, false).unwrap().get("/a").await.unwrap().body.len(), MAX_BODY);
    }

    #[tokio::test]
    async fn form_post_is_encoded_and_an_error_status_comes_back_without_showing_its_body() {
        let (origin, rx) = fake(1, http("400 Bad Request", &format!(r#"{{"error":"invalid_grant","d":"{SECRET}"}}"#)));
        let h = Https::build(origin, false).unwrap();
        let r = h
            .post_form("/api/accounts/oauth/token", &[("grant_type", "authorization_code"), ("code", "a b&c=d")])
            .await
            .unwrap();
        assert_eq!(r.status, 400);
        assert!(String::from_utf8_lossy(&r.body).contains("invalid_grant"));
        assert!(!format!("{r:?}").contains(SECRET) && !format!("{r:?}").contains("invalid_grant"));
        let sent = rx.recv().unwrap();
        assert!(sent.starts_with("POST /api/accounts/oauth/token HTTP/1.1\r\n"), "{sent}");
        assert!(sent.contains("content-type: application/x-www-form-urlencoded"), "{sent}");
        assert!(sent.ends_with("grant_type=authorization_code&code=a%20b%26c%3Dd"), "{sent}");
        assert!(!sent.to_ascii_lowercase().contains("cookie") && !sent.contains("referer"), "{sent}");
    }

    #[tokio::test]
    async fn transport_errors_are_codes_only() {
        let l = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let origin: &'static str = Box::leak(format!("http://127.0.0.1:{}", l.local_addr().unwrap().port()).into());
        drop(l);
        let e = Https::build(origin, false).unwrap().get(&format!("/{}", "x")).await.unwrap_err();
        assert_eq!(e, HttpError::Connect);
        let (origin, _rx) = fake(1, format!("garbage {SECRET}\r\n\r\n").into_bytes());
        let e = Https::build(origin, false).unwrap().get("/a").await.unwrap_err();
        assert_eq!(e, HttpError::Transfer);
        assert!(!format!("{e:?}").contains(SECRET) && !format!("{e:?}").contains("127.0.0.1"));
    }
}
