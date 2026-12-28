//! JSON over HTTPS. Redirects are refused so that tokens go only where they are sent.

use indexer_core::net::{HttpError, form};
use serde_json::Value;
use std::{io::Read, sync::Arc, time::Duration};

const LIMIT: u64 = 48 * 1024 * 1024;

#[derive(Clone)]
pub struct Https(ureq::Agent);

impl Default for Https {
    fn default() -> Self {
        Self::new()
    }
}

impl Https {
    pub fn new() -> Self {
        let mut agent = ureq::AgentBuilder::new()
            .redirects(0)
            .timeout(Duration::from_secs(60));
        // Without a connector every request fails, which is reported as unreachable.
        if let Ok(tls) = native_tls::TlsConnector::new() {
            agent = agent.tls_connector(Arc::new(tls));
        }
        Self(agent.build())
    }

    pub fn get(&self, url: &str, token: &str) -> Result<Value, HttpError> {
        self.get_with(url, token, &[])
    }

    pub fn get_with(
        &self,
        url: &str,
        token: &str,
        headers: &[(&str, &str)],
    ) -> Result<Value, HttpError> {
        let mut request = self
            .0
            .get(url)
            .set("Authorization", &format!("Bearer {token}"));
        for (name, value) in headers {
            request = request.set(name, value);
        }
        read(provider(url), request.call())
    }

    pub fn post_form(&self, url: &str, fields: &[(&str, &str)]) -> Result<Value, HttpError> {
        read(
            provider(url),
            self.0
                .post(url)
                .set("Content-Type", "application/x-www-form-urlencoded")
                .send_string(&form(fields)),
        )
    }
}

/// Whose server an address belongs to, for error messages.
fn provider(url: &str) -> &'static str {
    if url.starts_with("https://slack.com/") {
        "Slack"
    } else if url.contains("googleapis.com/") {
        "Google"
    } else {
        "Microsoft"
    }
}

fn failure(provider: &str, status: u16, retry_after: Option<u32>) -> HttpError {
    let reason = match status {
        400 | 401 => "rejected the sign-in. Connect the account again.",
        403 if provider == "Google" => {
            "denied access. Check that the Gmail API is enabled for your app."
        }
        403 => "denied access. Your organization may need to approve the app.",
        429 => "asked for a pause. Indexer will retry during the next sync.",
        _ => "could not complete the request.",
    };
    HttpError(
        u32::from(status),
        format!("{provider} {reason} (HTTP {status})"),
        retry_after,
    )
}

fn invalid(reason: &str) -> HttpError {
    HttpError(0, reason.to_owned(), None)
}

fn read(provider: &str, result: Result<ureq::Response, ureq::Error>) -> Result<Value, HttpError> {
    let response = match result {
        Ok(response) if (200..300).contains(&response.status()) => response,
        Ok(response) => return Err(failure(provider, response.status(), None)),
        Err(ureq::Error::Status(status, response)) => {
            let retry = response
                .header("Retry-After")
                .and_then(|value| value.parse().ok());
            return Err(failure(provider, status, retry));
        }
        Err(ureq::Error::Transport(error)) => {
            return Err(invalid(&format!(
                "Could not reach {provider} ({}).",
                error.kind()
            )));
        }
    };
    let mut body = Vec::new();
    response
        .into_reader()
        .take(LIMIT + 1)
        .read_to_end(&mut body)
        .map_err(|_| invalid("The connection was interrupted."))?;
    if body.len() as u64 > LIMIT {
        return Err(invalid("The server returned an oversized response."));
    }
    serde_json::from_slice(&body).map_err(|_| invalid("The server returned an invalid response."))
}
