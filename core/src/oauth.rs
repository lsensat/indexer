//! The browser sign-in pieces that need no operating system.

use crate::net::unescape_bytes;
use serde_json::Value;
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    time::{Duration, Instant},
};

pub const GMAIL_SCOPE: &str = "https://www.googleapis.com/auth/gmail.readonly";

pub fn required<'a>(value: &'a Value, key: &str) -> Result<&'a str, String> {
    value[key]
        .as_str()
        .filter(|value| !value.is_empty())
        .ok_or_else(|| format!("Google’s response is missing {key}."))
}

/// Waits for the browser to return to the loopback address with the matching state.
pub fn callback(listener: TcpListener, state: &str) -> Result<String, String> {
    let until = Instant::now() + Duration::from_secs(180);
    while Instant::now() < until {
        let (mut stream, _) = match listener.accept() {
            Ok(connection) => connection,
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(100));
                continue;
            }
            Err(error) => return Err(error.to_string()),
        };
        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
        let mut request = String::new();
        if BufReader::new(&mut stream)
            .take(8192)
            .read_line(&mut request)
            .is_err()
        {
            continue;
        }
        let target = request
            .strip_prefix("GET ")
            .and_then(|line| line.split_whitespace().next());
        let Some(query) = target.and_then(|target| target.strip_prefix("/oauth?")) else {
            continue;
        };
        let values: std::collections::HashMap<_, _> = query
            .split('&')
            .filter_map(|part| part.split_once('='))
            .filter_map(|(name, value)| unescape(value).map(|value| (name, value)))
            .collect();
        if values.get("state").is_none_or(|value| value != state) {
            continue;
        }
        let code = values.get("code").filter(|code| !code.is_empty());
        let message = if code.is_some() {
            "Authorization received. You can close this tab and return to Indexer."
        } else {
            "Authorization was cancelled. You can close this tab and return to Indexer."
        };
        let _ = write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Type: text/plain; charset=utf-8\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{message}",
            message.len()
        );
        return code
            .cloned()
            .ok_or_else(|| "Mail sign-in was cancelled.".into());
    }
    Err("Mail sign-in timed out. Try signing in again.".into())
}

fn unescape(value: &str) -> Option<String> {
    String::from_utf8(unescape_bytes(value)?).ok()
}

const BASE64: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

pub fn base64_url(bytes: &[u8]) -> String {
    let mut output = String::new();
    for group in bytes.chunks(3) {
        let first = group[0];
        let second = group.get(1).copied().unwrap_or_default();
        let third = group.get(2).copied().unwrap_or_default();
        output.push(BASE64[(first >> 2) as usize] as char);
        output.push(BASE64[((first & 3) * 16 + (second >> 4)) as usize] as char);
        if group.len() > 1 {
            output.push(BASE64[((second & 15) * 4 + (third >> 6)) as usize] as char);
        }
        if group.len() > 2 {
            output.push(BASE64[(third & 63) as usize] as char);
        }
    }
    output
}

pub fn decode_base64(value: &str) -> Option<Vec<u8>> {
    let mut decoded = Vec::with_capacity(value.len() * 3 / 4);
    let mut bits = 0;
    let mut carry = 0u16;
    for byte in value.trim_end_matches('=').bytes() {
        let digit = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'-' | b'+' => 62,
            b'_' | b'/' => 63,
            _ => return None,
        };
        carry = (carry << 6) | u16::from(digit);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            decoded.push((carry >> bits) as u8);
            carry &= (1 << bits) - 1;
        }
    }
    (bits != 6 && carry == 0).then_some(decoded)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn base64_preserves_oauth_and_message_bytes() {
        for input in [b"".as_slice(), b"f", b"fo", b"foo", &[0xff, 0x80, 0, 0x22]] {
            let encoded = base64_url(input);
            assert_eq!(decode_base64(&encoded).as_deref(), Some(input));
        }
        assert_eq!(
            decode_base64("SsO2aG4=").as_deref(),
            Some("Jöhn".as_bytes())
        );
        assert!(decode_base64("!invalid!").is_none());
    }
}
