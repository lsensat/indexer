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
        read(
            self.0
                .get(url)
                .set("Authorization", &format!("Bearer {token}"))
                .call(),
        )
    }

    pub fn post_form(&self, url: &str, fields: &[(&str, &str)]) -> Result<Value, HttpError> {
        read(
            self.0
                .post(url)
                .set("Content-Type", "application/x-www-form-urlencoded")
                .send_string(&form(fields)),
        )
    }
}

fn failure(status: u16, retry_after: Option<u32>) -> HttpError {
    let reason = match status {
        400 | 401 => "Google rejected the sign-in. Connect the account again.",
        403 => "Google denied access. Check that the Gmail API is enabled for your app.",
        429 => "Google asked for a pause. Indexer will retry during the next sync.",
        _ => "Google could not complete the request.",
    };
    HttpError(
        u32::from(status),
        format!("{reason} (HTTP {status})"),
        retry_after,
    )
}

fn invalid(reason: &str) -> HttpError {
    HttpError(0, reason.to_owned(), None)
}

fn read(result: Result<ureq::Response, ureq::Error>) -> Result<Value, HttpError> {
    let response = match result {
        Ok(response) if (200..300).contains(&response.status()) => response,
        Ok(response) => return Err(failure(response.status(), None)),
        Err(ureq::Error::Status(status, response)) => {
            let retry = response
                .header("Retry-After")
                .and_then(|value| value.parse().ok());
            return Err(failure(status, retry));
        }
        Err(ureq::Error::Transport(error)) => {
            return Err(invalid(&format!(
                "Could not reach Google ({}).",
                error.kind()
            )));
        }
    };
    let mut body = Vec::new();
    response
        .into_reader()
        .take(LIMIT + 1)
        .read_to_end(&mut body)
        .map_err(|_| invalid("The connection to Google was interrupted."))?;
    if body.len() as u64 > LIMIT {
        return Err(invalid("Google returned an oversized response."));
    }
    serde_json::from_slice(&body).map_err(|_| invalid("Google returned an invalid response."))
}
