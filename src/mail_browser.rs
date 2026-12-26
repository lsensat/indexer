use crate::{apps, outlook::Preview};
use std::{
    fmt::Write as _,
    io::{Read, Write},
    net::TcpListener,
    time::{Duration, Instant},
};
use windows::Win32::{
    Foundation::HWND,
    Security::Cryptography::{BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom},
};

pub unsafe fn show(owner: HWND, preview: &Preview) -> bool {
    let mut random = [0u8; 24];
    if BCryptGenRandom(None, &mut random, BCRYPT_USE_SYSTEM_PREFERRED_RNG).is_err() {
        return false;
    }
    let mut path = String::from("/message/");
    for byte in random {
        let _ = write!(path, "{byte:02x}");
    }
    let Ok(listener) = TcpListener::bind(("127.0.0.1", 0)) else {
        return false;
    };
    let Ok(address) = listener.local_addr() else {
        return false;
    };
    if listener.set_nonblocking(true).is_err()
        || !apps::shell_open(owner, &format!("http://{address}{path}"))
    {
        return false;
    }
    let html = render(preview);
    std::thread::spawn(move || serve_once(listener, &path, &html));
    true
}

fn serve_once(listener: TcpListener, path: &str, html: &str) {
    // Serve one user-requested message, then drop the socket and the in-memory copy.
    let deadline = Instant::now() + Duration::from_secs(12);
    let host = listener
        .local_addr()
        .ok()
        .map(|address| address.to_string());
    while Instant::now() < deadline {
        let (mut stream, _) = match listener.accept() {
            Ok(connection) => connection,
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(40));
                continue;
            }
            Err(_) => break,
        };
        let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
        if !host
            .as_deref()
            .is_some_and(|host| requested_message(&mut stream, path, host))
        {
            let _ = stream.write_all(
                b"HTTP/1.1 404 Not Found\r\nConnection: close\r\nContent-Length: 0\r\n\r\n",
            );
            continue;
        }
        let headers = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n\
             Content-Security-Policy: default-src 'none'; style-src 'unsafe-inline'; frame-ancestors 'none'\r\n\
             Cache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n",
            html.len(),
        );
        let _ = stream
            .write_all(headers.as_bytes())
            .and_then(|_| stream.write_all(html.as_bytes()));
        break;
    }
}

fn requested_message(stream: &mut std::net::TcpStream, path: &str, host: &str) -> bool {
    let deadline = Instant::now() + Duration::from_millis(400);
    let mut request = Vec::new();
    let mut buffer = [0; 1024];
    while Instant::now() < deadline && request.len() < 8192 {
        let wait = deadline
            .saturating_duration_since(Instant::now())
            .max(Duration::from_millis(1));
        if stream.set_read_timeout(Some(wait)).is_err() {
            return false;
        }
        let Ok(count) = stream.read(&mut buffer) else {
            return false;
        };
        if count == 0 {
            return false;
        }
        request.extend_from_slice(&buffer[..count]);
        if let Some(end) = request.windows(4).position(|bytes| bytes == b"\r\n\r\n") {
            let Ok(headers) = std::str::from_utf8(&request[..end]) else {
                return false;
            };
            let mut lines = headers.lines();
            return lines
                .next()
                .is_some_and(|line| line.split_ascii_whitespace().take(2).eq(["GET", path]))
                && lines
                    .filter_map(|line| line.split_once(':'))
                    .any(|(name, value)| {
                        name.eq_ignore_ascii_case("host") && value.trim() == host
                    });
        }
    }
    false
}

fn render(preview: &Preview) -> String {
    use crate::outlook::PreviewContact;
    let contact = |value: &PreviewContact| match &value.address {
        Some(address) if value.name != *address => format!("{} <{}>", value.name, address),
        _ => value.name.clone(),
    };
    let list = |recipients: &[PreviewContact]| {
        recipients
            .iter()
            .map(contact)
            .collect::<Vec<_>>()
            .join(", ")
    };
    let mut html = String::from(
        r#"<!doctype html><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1"><title>Email preview</title>
<style>"#,
    );
    html.push_str(include_str!("mail_browser.css"));
    html.push_str("</style><main><h1>");
    escape(&mut html, &preview.subject);
    html.push_str("</h1><dl>");
    for (label, text) in [
        ("From", contact(&preview.sender)),
        ("To", list(&preview.recipients)),
        ("Cc", list(&preview.cc)),
    ] {
        if text.is_empty() {
            continue;
        }
        let _ = write!(html, "<dt>{label}</dt><dd>");
        escape(&mut html, &text);
        html.push_str("</dd>");
    }
    html.push_str("</dl><article>");
    escape(&mut html, &preview.body);
    html.push_str("</article></main>");
    html
}

fn escape(output: &mut String, text: &str) {
    for character in text.chars() {
        match character {
            '&' => output.push_str("&amp;"),
            '<' => output.push_str("&lt;"),
            '>' => output.push_str("&gt;"),
            _ => output.push(character),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::outlook::PreviewContact;

    #[test]
    fn web_fallback_serves_all_recipient_rows_and_the_embedded_stylesheet() {
        let recipients = |name| -> Vec<_> {
            (1..=12)
                .map(|id| PreviewContact {
                    name: format!("{name} {id} & Co"),
                    address: Some(format!("recipient{id}@example.org")),
                })
                .collect()
        };
        let html = render(&Preview {
            sender: PreviewContact {
                name: "Sender".into(),
                address: None,
            },
            recipients: recipients("To recipient"),
            cc: recipients("Cc recipient"),
            subject: "Recipient fixture".into(),
            body: "First line\nSecond line".into(),
        });
        assert!(html.contains(include_str!("mail_browser.css")));
        assert!(html.contains("<dt>From</dt><dd>Sender</dd><dt>To</dt><dd>"));
        assert!(html.contains(
            "To recipient 12 &amp; Co &lt;recipient12@example.org&gt;</dd><dt>Cc</dt><dd>"
        ));
        assert!(
            html.contains("Cc recipient 12 &amp; Co &lt;recipient12@example.org&gt;</dd></dl>")
        );

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        std::thread::scope(|scope| {
            scope.spawn(|| serve_once(listener, "/message/test", &html));
            let mut client = std::net::TcpStream::connect(address).unwrap();
            client
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            write!(
                client,
                "GET /message/test HTTP/1.1\r\nHost: {address}\r\n\r\n"
            )
            .unwrap();
            let mut response = String::new();
            client.read_to_string(&mut response).unwrap();
            let (headers, page) = response.split_once("\r\n\r\n").unwrap();
            assert!(headers.starts_with("HTTP/1.1 200 OK\r\n"));
            assert!(headers.contains(&format!("Content-Length: {}", page.len())));
            assert!(headers.contains("Content-Security-Policy: default-src 'none'"));
            assert!(headers.contains("Cache-Control: no-store"));
            assert_eq!(page, html);
        });
    }

    #[test]
    fn web_fallback_renders_mail_as_plain_text() {
        let preview = Preview {
            sender: PreviewContact {
                name: "Sender & Co".into(),
                address: Some("sender@example.org".into()),
            },
            recipients: Vec::new(),
            cc: Vec::new(),
            subject: "<subject>".into(),
            body: "<img src=https://example.org/pixel>\nExample".into(),
        };
        let html = render(&preview);
        assert!(html.contains("&lt;subject&gt;"));
        assert!(html.contains("Sender &amp; Co &lt;sender@example.org&gt;"));
        assert!(html.contains("&lt;img src=https://example.org/pixel&gt;"));
        assert!(!html.contains("<img") && !html.contains("<dt>Cc"));
    }
}
