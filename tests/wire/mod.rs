//! Run both generated clients against the same fixtures and wire assertions.
use crate::FileInput;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::thread::{self, JoinHandle};
use std::time::Duration;

pub const JSON: &[u8] = br#"{"name":"item"}"#;
pub const BLOB: &[u8] = b"\0\xff\x80\xfe";
pub const DOT_SEGMENTS: [&str; 3] = [
    "http://host/api/../v2",
    "http://host/api/./v2",
    "http://host/%2e%2e/v2",
];

pub fn invalid_bases() -> impl Iterator<Item = &'static str> {
    DOT_SEGMENTS.into_iter().chain([
        "http://host/path%20fragment",
        "http://host/api/[value]",
        "http://bad_host/",
        "http://-host/",
        "https://[invalid]/",
        "http://host:+80/",
        "http://[::1]extra:80/",
        "HTTPS://host/api",
    ])
}

pub fn input(binary: bool) -> FileInput {
    FileInput {
        folder: "a/b +%".into(),
        file_key: "one/é+?#".into(),
        accept: binary.then(|| "application/octet-stream".into()),
        request_id: binary.then(|| "ab12".into()),
    }
}

pub fn server(
    status: u16,
    body: &'static [u8],
    length: Option<usize>,
) -> (String, JoinHandle<String>) {
    respond(status, body, length, "")
}

/// The same document and blob, returned compressed despite the identity request.
pub fn compressed(binary: bool) -> (String, JoinHandle<String>) {
    let (status, body): (u16, &[u8]) = if binary {
        (206, b"\x1f\x8b\x08\x00\x00\x00\x00\x00\x02\xff\x63\xf8\xdf\xf0\x0f\x00\xa1\xac\x5a\xfe\x04\x00\x00\x00")
    } else {
        (200, b"\x1f\x8b\x08\x00\x00\x00\x00\x00\x02\xff\xab\x56\xca\x4b\xcc\x4d\x55\xb2\x52\xca\x2c\x49\xcd\x55\xaa\x05\x00\x19\xe0\x6d\xce\x0f\x00\x00\x00")
    };
    respond(status, body, Some(body.len()), "Content-Encoding: gzip\r\n")
}

pub fn undeclared_status() -> impl Iterator<Item = (String, JoinHandle<String>)> {
    [
        (Some(2_000_000), ""),
        (None, "Content-Encoding: gzip\r\n"),
        (Some(10), ""),
    ]
    .into_iter()
    .map(|(length, encoding)| respond(404, b"", length, encoding))
}

fn respond(
    status: u16,
    body: &'static [u8],
    length: Option<usize>,
    encoding: &'static str,
) -> (String, JoinHandle<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let capture = thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut request = Vec::new();
        while !request.ends_with(b"\r\n\r\n") {
            let mut buf = [0; 1024];
            let n = socket.read(&mut buf).unwrap();
            assert_ne!(n, 0);
            request.extend_from_slice(&buf[..n]);
            assert!(request.len() < 16384);
        }
        let size = length.map_or_else(String::new, |n| format!("Content-Length: {n}\r\n"));
        let mut reply = format!(
            "HTTP/1.1 {status} Result\r\n{size}{encoding}Location: http://{address}/redirect\r\nConnection: close\r\n\r\n"
        ).into_bytes();
        reply.extend_from_slice(body);
        socket.write_all(&reply).unwrap();
        String::from_utf8(request).unwrap()
    });
    (format!("http://{address}/api/"), capture)
}

pub fn check(capture: JoinHandle<String>, binary: bool) {
    let request = capture.join().unwrap();
    let path = if binary {
        "/api/content/one%2F%C3%A9%2B%3F%23/a%2Fb%20%2B%25"
    } else {
        "/api/folders/a%2Fb%20%2B%25/files/one/%C3%A9%2B%3F%23"
    };
    assert_eq!(
        request.lines().next().unwrap(),
        format!("GET {path} HTTP/1.1")
    );
    let values = |name: &str| {
        request
            .lines()
            .filter_map(|s| s.split_once(':'))
            .filter(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.trim())
            .collect::<Vec<_>>()
    };
    assert_eq!(values("X-Protocol"), ["v1"]);
    assert_eq!(values("Accept-Encoding"), ["identity"]);
    if binary {
        assert_eq!(values("Accept"), ["application/octet-stream"]);
        assert_eq!(values("X-Request-Id"), ["ab12"]);
    } else {
        assert_eq!(values("Accept"), ["application/json"]);
        assert!(values("X-Request-Id").is_empty());
    }
}
