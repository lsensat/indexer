//! Text encoding and error handling shared by every HTTP client.

use std::cell::RefCell;

pub fn escape(value: &str) -> String {
    let mut encoded = String::new();
    use std::fmt::Write as _;
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.~".contains(&byte) {
            encoded.push(byte as char);
        } else {
            let _ = write!(encoded, "%{byte:02X}");
        }
    }
    encoded
}

pub fn unescape_bytes(value: &str) -> Option<Vec<u8>> {
    let mut bytes = value.bytes();
    let mut result = Vec::new();
    while let Some(byte) = bytes.next() {
        result.push(match byte {
            b'%' => {
                ((bytes.next()? as char).to_digit(16)? * 16
                    + (bytes.next()? as char).to_digit(16)?) as u8
            }
            b'+' => b' ',
            byte => byte,
        });
    }
    Some(result)
}

pub fn form(values: &[(&str, &str)]) -> String {
    values
        .iter()
        .map(|(key, value)| format!("{key}={}", escape(value)))
        .collect::<Vec<_>>()
        .join("&")
}

#[derive(Debug)]
pub struct HttpError(pub u32, pub String, pub Option<u32>);

impl std::fmt::Display for HttpError {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.write_str(&self.1)
    }
}

#[cfg(windows)]
impl From<windows::core::Error> for HttpError {
    fn from(error: windows::core::Error) -> Self {
        Self(0, format!("Could not reach the service. {error}"), None)
    }
}

impl HttpError {
    /// A failure with only a status, for stand-ins in tests.
    pub fn status(status: u32) -> Self {
        Self(status, format!("HTTP {status}"), None)
    }
}

/// A bearer token that is replaced when the service says it expired, so that a sync
/// can outlast the token's lifetime.
pub struct AccessToken {
    current: RefCell<String>,
    renew: Option<Box<dyn Fn() -> Result<String, String>>>,
}

fn header_safe(token: &str) -> bool {
    !token.is_empty() && token.bytes().all(|byte| byte.is_ascii_graphic())
}

impl AccessToken {
    /// `None` if the token cannot be sent in a header.
    pub fn new(token: String) -> Option<Self> {
        header_safe(&token).then(|| Self {
            current: RefCell::new(token),
            renew: None,
        })
    }

    pub fn renewable(mut self, renew: impl Fn() -> Result<String, String> + 'static) -> Self {
        self.renew = Some(Box::new(renew));
        self
    }

    /// Sends a request, renewing the token and sending it once more after a 401.
    pub fn send<T>(
        &self,
        request: impl Fn(&str) -> std::result::Result<T, HttpError>,
    ) -> std::result::Result<T, HttpError> {
        let result = request(&self.current.borrow());
        let (Err(error), Some(renew)) = (&result, &self.renew) else {
            return result;
        };
        if error.0 != 401 {
            return result;
        }
        let Some(token) = renew().ok().filter(|token| header_safe(token)) else {
            return result;
        };
        self.current.replace(token);
        request(&self.current.borrow())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn form_values_are_escaped_and_decoded() {
        let encoded = form(&[("a", "x y&z"), ("b", "ñ")]);
        assert_eq!(encoded, "a=x%20y%26z&b=%C3%B1");
        assert_eq!(unescape_bytes("x%20y+z").unwrap(), b"x y z");
        assert!(unescape_bytes("%2").is_none());
    }

    #[test]
    fn an_expired_token_is_renewed_once() {
        let token = AccessToken::new("old".into())
            .unwrap()
            .renewable(|| Ok("new".into()));
        let calls = Cell::new(0);
        let used = token.send(|token| {
            calls.set(calls.get() + 1);
            if token == "old" {
                Err(HttpError::status(401))
            } else {
                Ok(token.to_owned())
            }
        });
        assert_eq!(used.unwrap(), "new");
        assert_eq!(calls.get(), 2);
    }

    #[test]
    fn other_failures_and_repeated_rejection_are_returned() {
        for status in [401, 500] {
            let token = AccessToken::new("old".into())
                .unwrap()
                .renewable(|| Ok("new".into()));
            let calls = Cell::new(0);
            let result: std::result::Result<(), _> = token.send(|_| {
                calls.set(calls.get() + 1);
                Err(HttpError::status(status))
            });
            assert_eq!(result.unwrap_err().0, status);
            assert_eq!(calls.get(), if status == 401 { 2 } else { 1 });
        }
    }

    #[test]
    fn tokens_that_could_split_a_header_are_rejected() {
        assert!(AccessToken::new("a\r\nX: y".into()).is_none());
        assert!(AccessToken::new(String::new()).is_none());
    }
}
