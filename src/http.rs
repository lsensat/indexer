pub(crate) use indexer_core::net::{AccessToken, HttpError, escape, form, unescape_bytes};
use serde_json::Value;
use std::{ffi::c_void, ptr};
use windows::{
    Win32::Networking::WinHttp::*,
    core::{PCWSTR, w},
};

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
