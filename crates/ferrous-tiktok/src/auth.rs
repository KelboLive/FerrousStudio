//! Browser login (OAuth authorization-code + PKCE with a localhost callback).
//!
//! The crate never opens a browser itself: `LoginFlow::url` is handed to the host,
//! which opens it however Ferrous prefers.

use std::time::Duration;

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};
use url::Url;

use crate::api::{DEFAULT_BASE, USER_AGENT};
use crate::error::{Error, Result};

/// Browser-based login flow: open `url`, then wait for the local callback.
pub struct LoginFlow {
    /// Open this in the user's browser.
    pub url: String,
    verifier: String,
    listener: TcpListener,
    base: String,
}

impl LoginFlow {
    pub async fn begin() -> Result<Self> {
        Self::begin_with_base(DEFAULT_BASE, "https://streamlabs.com").await
    }

    pub async fn begin_with_base(api_base: &str, web_base: &str) -> Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let port = listener.local_addr()?.port();

        let mut bytes = [0u8; 32];
        rand::fill(&mut bytes);
        let verifier = URL_SAFE_NO_PAD.encode(bytes);
        let challenge = pkce_challenge(&verifier);

        let mut url = Url::parse(&format!("{web_base}/slobs/login")).expect("static URL");
        url.query_pairs_mut()
            .append_pair("skip_splash", "true")
            .append_pair("external", "electron")
            .append_pair("tiktok", "")
            .append_pair("force_verify", "")
            .append_pair("origin", "slobs")
            .append_pair("port", &port.to_string())
            .append_pair("code_challenge", &challenge)
            .append_pair("code_flow", "true");

        Ok(Self {
            url: url.into(),
            verifier,
            listener,
            base: api_base.trim_end_matches('/').into(),
        })
    }

    /// Wait for the browser callback and exchange the code for a Streamlabs token.
    pub async fn complete(self, timeout: Duration) -> Result<String> {
        let code = tokio::time::timeout(timeout, self.wait_for_code())
            .await
            .map_err(|_| Error::LoginTimeout)??;
        self.exchange(&code).await
    }

    async fn wait_for_code(&self) -> Result<String> {
        loop {
            let (mut sock, _) = self.listener.accept().await?;
            let Some(target) = read_request_target(&mut sock).await else {
                continue;
            };

            // Ignore stray requests (favicon etc.) instead of treating them as the result.
            let Ok(parsed) = Url::parse(&format!("http://127.0.0.1{target}")) else {
                continue;
            };
            let q: std::collections::HashMap<_, _> = parsed.query_pairs().collect();

            if q.get("success").map(|v| v == "true").unwrap_or(false) {
                if let Some(code) = q.get("code") {
                    respond(
                        &mut sock,
                        200,
                        "Signed in. You can close this tab and return to Ferrous Studio.",
                    )
                    .await;
                    return Ok(code.to_string());
                }
            }
            if q.contains_key("success") {
                respond(
                    &mut sock,
                    400,
                    "Sign-in failed. Please try again from Ferrous Studio.",
                )
                .await;
                return Err(Error::Login("Streamlabs reported a failed sign-in".into()));
            }
            respond(&mut sock, 404, "Not found").await;
        }
    }

    async fn exchange(&self, code: &str) -> Result<String> {
        #[derive(Deserialize)]
        struct Resp {
            #[serde(default)]
            success: bool,
            data: Option<Data>,
        }
        #[derive(Deserialize)]
        struct Data {
            oauth_token: Option<String>,
        }

        let http = reqwest::Client::builder()
            .user_agent(USER_AGENT)
            .timeout(Duration::from_secs(30))
            .build()?;
        let resp = http
            .get(format!("{}/auth/data", self.base))
            .query(&[("code_verifier", self.verifier.as_str()), ("code", code)])
            .send()
            .await?;
        let status = resp.status();
        let body = resp.text().await?;
        if !status.is_success() {
            return Err(Error::Api {
                status: status.as_u16(),
                body,
            });
        }
        let parsed: Resp =
            serde_json::from_str(&body).map_err(|e| Error::Unexpected(format!("{e}: {body}")))?;
        match (parsed.success, parsed.data.and_then(|d| d.oauth_token)) {
            (true, Some(t)) if !t.is_empty() => Ok(t),
            _ => Err(Error::Login("Streamlabs did not return a token".into())),
        }
    }
}

/// `BASE64URL(SHA256(verifier))`, no padding (RFC 7636 S256).
pub(crate) fn pkce_challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

async fn read_request_target(sock: &mut TcpStream) -> Option<String> {
    let mut buf = vec![0u8; 8192];
    let n = tokio::time::timeout(Duration::from_secs(5), sock.read(&mut buf))
        .await
        .ok()?
        .ok()?;
    let line = std::str::from_utf8(&buf[..n]).ok()?.lines().next()?;
    let mut parts = line.split_whitespace();
    (parts.next()? == "GET").then(|| parts.next().map(str::to_owned))?
}

async fn respond(sock: &mut TcpStream, status: u16, msg: &str) {
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        _ => "Not Found",
    };
    let body = format!("<!doctype html><meta charset=utf-8><h2>{msg}</h2>");
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = sock.write_all(head.as_bytes()).await;
    let _ = sock.write_all(body.as_bytes()).await;
    let _ = sock.shutdown().await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pkce_matches_rfc7636_vector() {
        assert_eq!(
            pkce_challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }
}
