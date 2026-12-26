use serde_json::Value;
use std::{cell::RefCell, ffi::c_void, ptr};
use windows::{
    Win32::Networking::WinHttp::*,
    core::{PCWSTR, w},
};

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

pub(crate) fn unescape_bytes(value: &str) -> Option<Vec<u8>> {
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

pub(crate) fn form(values: &[(&str, &str)]) -> String {
    values
        .iter()
        .map(|(key, value)| format!("{key}={}", escape(value)))
        .collect::<Vec<_>>()
        .join("&")
}

struct Handle(*mut c_void);

impl Handle {
    fn new(raw: *mut c_void) -> std::result::Result<Self, HttpError> {
        if raw.is_null() {
            Err(windows::core::Error::from_thread().into())
        } else {
            Ok(Self(raw))
        }
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            let _ = WinHttpCloseHandle(self.0);
        }
    }
}

#[derive(Debug)]
pub struct HttpError(pub u32, String, pub Option<u32>);

impl std::fmt::Display for HttpError {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.write_str(&self.1)
    }
}

impl From<windows::core::Error> for HttpError {
    fn from(error: windows::core::Error) -> Self {
        Self(0, format!("Could not reach the service. {error}"), None)
    }
}

impl HttpError {
    #[cfg(test)]
    pub(crate) fn status(status: u32) -> Self {
        Self(status, format!("HTTP {status}"), None)
    }
}

/// A bearer token that is replaced when the service says it expired, so that a sync
/// can outlast the token's lifetime.
pub(crate) struct AccessToken {
    current: RefCell<String>,
    renew: Option<Box<dyn Fn() -> Result<String, String>>>,
}

fn header_safe(token: &str) -> bool {
    !token.is_empty() && token.bytes().all(|byte| byte.is_ascii_graphic())
}

impl AccessToken {
    /// `None` if the token cannot be sent in a header.
    pub(crate) fn new(token: String) -> Option<Self> {
        header_safe(&token).then(|| Self {
            current: RefCell::new(token),
            renew: None,
        })
    }

    pub(crate) fn renewable(
        mut self,
        renew: impl Fn() -> Result<String, String> + 'static,
    ) -> Self {
        self.renew = Some(Box::new(renew));
        self
    }

    /// Sends a request, renewing the token and sending it once more after a 401.
    pub(crate) fn send<T>(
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

pub(crate) struct Connection {
    server: Handle,
    _session: Handle,
}

impl Connection {
    pub(crate) fn new(host: PCWSTR) -> std::result::Result<Self, HttpError> {
        unsafe {
            let session = Handle::new(WinHttpOpen(
                w!("Indexer"),
                WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
                PCWSTR::null(),
                PCWSTR::null(),
                0,
            ))?;
            WinHttpSetTimeouts(session.0, 8000, 8000, 8000, 12000)?;
            let server = Handle::new(WinHttpConnect(session.0, host, 443, 0))?;
            Ok(Self {
                server,
                _session: session,
            })
        }
    }

    pub(crate) fn request(
        &self,
        path: &str,
        access: Option<&str>,
        body: Option<&str>,
    ) -> std::result::Result<Value, HttpError> {
        self.request_with_headers(path, access, body, "")
    }

    pub(crate) fn request_with_headers(
        &self,
        path: &str,
        access: Option<&str>,
        body: Option<&str>,
        extra: &str,
    ) -> std::result::Result<Value, HttpError> {
        let path: Vec<u16> = path.encode_utf16().chain([0]).collect();
        let headers: String = match access {
            Some(access) => format!("Authorization: Bearer {access}\r\n"),
            None => "Content-Type: application/x-www-form-urlencoded\r\n".into(),
        };
        let headers: Vec<u16> = headers.encode_utf16().chain(extra.encode_utf16()).collect();
        let mut response = Vec::new();
        let (status, retry_after) = unsafe {
            let request = Handle::new(WinHttpOpenRequest(
                self.server.0,
                if body.is_some() {
                    w!("POST")
                } else {
                    w!("GET")
                },
                PCWSTR(path.as_ptr()),
                PCWSTR::null(),
                PCWSTR::null(),
                ptr::null(),
                WINHTTP_FLAG_SECURE,
            ))?;
            WinHttpSetOption(
                Some(request.0),
                WINHTTP_OPTION_REDIRECT_POLICY,
                Some(&WINHTTP_OPTION_REDIRECT_POLICY_NEVER.to_ne_bytes()),
            )?;
            let length = body.map_or(0, |body| body.len() as u32);
            WinHttpSendRequest(
                request.0,
                Some(&headers),
                body.map(|body| body.as_ptr().cast()),
                length,
                length,
                0,
            )?;
            WinHttpReceiveResponse(request.0, ptr::null_mut())?;
            let mut status = 0u32;
            let mut size = 4;
            WinHttpQueryHeaders(
                request.0,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                PCWSTR::null(),
                Some((&mut status as *mut u32).cast()),
                &mut size,
                ptr::null_mut(),
            )?;
            let retry_after = if status == 429 {
                let mut seconds = 0u32;
                let mut size = 4;
                WinHttpQueryHeaders(
                    request.0,
                    WINHTTP_QUERY_RETRY_AFTER | WINHTTP_QUERY_FLAG_NUMBER,
                    PCWSTR::null(),
                    Some((&mut seconds as *mut u32).cast()),
                    &mut size,
                    ptr::null_mut(),
                )
                .is_ok()
                .then_some(seconds)
            } else {
                None
            };
            let mut buffer = [0u8; 16384];
            loop {
                let mut count = 0;
                WinHttpReadData(
                    request.0,
                    buffer.as_mut_ptr().cast(),
                    buffer.len() as u32,
                    &mut count,
                )?;
                if count == 0 {
                    break;
                }
                if response.len() + count as usize > 48 * 1024 * 1024 {
                    return Err(HttpError(
                        0,
                        "The service returned an oversized response.".into(),
                        None,
                    ));
                }
                response.extend_from_slice(&buffer[..count as usize]);
            }
            (status, retry_after)
        };
        if !(200..300).contains(&status) {
            let reason = match status {
                400 | 401 if body.is_some() => {
                    "The email service rejected sign-in. Check the app registration or reconnect your account."
                }
                403 => {
                    "The email service denied access. Check the app's mail permissions and account authorization."
                }
                429 => {
                    "The email service requested a pause. Indexer will retry during the next sync."
                }
                _ => "The email service could not complete the request.",
            };
            return Err(HttpError(
                status,
                format!("{reason} (HTTP {status})"),
                retry_after,
            ));
        }
        serde_json::from_slice(&response)
            .map_err(|_| HttpError(0, "The service returned an invalid response.".into(), None))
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
