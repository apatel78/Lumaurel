//! The one place that talks to the network, so providers can be tested with a fake.

use std::time::Duration;

use super::{ErrorKind, ProviderError};

#[derive(Clone, Debug)]
pub struct Response {
    pub status: u16,
    pub body: String,
}

#[async_trait::async_trait]
pub trait Http: Send + Sync {
    async fn call(
        &self,
        method: &str,
        url: &str,
        headers: Vec<(String, String)>,
        body: Option<String>,
        timeout: Duration,
    ) -> Result<Response, ProviderError>;

    /// A made-up bank (demo mode): nothing real to protect, so syncs aren't rationed.
    fn pretend(&self) -> bool {
        false
    }
}

/// Largest provider response accepted (a year of transactions is far smaller).
const MAX_BODY: usize = 25 * 1024 * 1024;

pub struct RealHttp {
    client: reqwest::Client,
}

impl RealHttp {
    pub fn new() -> Self {
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(15))
            .user_agent("lumaurel-app")
            // Providers never need redirects; following them would let a bad URL bounce
            // the server to internal addresses.
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .expect("HTTP client");
        RealHttp { client }
    }
}

impl Default for RealHttp {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait::async_trait]
impl Http for RealHttp {
    async fn call(
        &self,
        method: &str,
        url: &str,
        headers: Vec<(String, String)>,
        body: Option<String>,
        timeout: Duration,
    ) -> Result<Response, ProviderError> {
        let mut req = if method == "POST" { self.client.post(url) } else { self.client.get(url) };
        req = req.timeout(timeout);
        for (k, v) in headers {
            req = req.header(k, v);
        }
        if let Some(b) = body {
            req = req.body(b);
        }
        let res = req.send().await.map_err(|e| ProviderError::new(clean(&e), ErrorKind::Network))?;
        let status = res.status().as_u16();
        // Read at most MAX_BODY bytes so a hostile or broken server can't exhaust memory.
        if res.content_length().is_some_and(|n| n > MAX_BODY as u64) {
            return Err(ProviderError::new("response too large", ErrorKind::InvalidResponse));
        }
        let mut res = res;
        let mut buf: Vec<u8> = Vec::new();
        while let Some(chunk) = res.chunk().await.map_err(|e| ProviderError::new(clean(&e), ErrorKind::Network))? {
            if buf.len() + chunk.len() > MAX_BODY {
                return Err(ProviderError::new("response too large", ErrorKind::InvalidResponse));
            }
            buf.extend_from_slice(&chunk);
        }
        let body = String::from_utf8_lossy(&buf).into_owned();
        Ok(Response { status, body })
    }
}

/// Connected, but nothing came back in time.
const NO_ANSWER: &str = "timed out";

/// "SimpleFIN didn't answer", for a request that got nowhere.
pub fn unreached(who: &str, e: &ProviderError) -> String {
    format!("{who} {}", if e.message == NO_ANSWER { "didn't answer" } else { "couldn't be reached" })
}

/// reqwest errors can include the URL, which for SimpleFIN would carry credentials,
/// so only the kind of failure is reported.
fn clean(e: &reqwest::Error) -> String {
    if e.is_connect() {
        "could not connect".into()
    } else if e.is_timeout() {
        NO_ANSWER.into()
    } else {
        "request failed".into()
    }
}
