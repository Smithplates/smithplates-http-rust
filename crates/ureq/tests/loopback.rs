use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

// Only the fields the transport consumes from generated bindings.
mod bindings {
    pub struct Request {
        pub method: &'static str,
        pub url: String,
        pub headers: Vec<(&'static str, String)>,
        pub status: u16,
    }
}

#[path = "../src/runtime.rs"]
pub mod runtime;

use bindings::Request;
use runtime::{Client, TransportError, execute};

const TIMEOUT: Duration = Duration::from_secs(5);

fn server(response: &[u8]) -> (Client, mpsc::Receiver<Vec<String>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    let response = response.to_vec();
    let (send, received) = mpsc::channel();
    thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        drop(listener);
        stream.set_read_timeout(Some(TIMEOUT)).unwrap();
        let request = BufReader::new(&stream)
            .lines()
            .map(Result::unwrap)
            .take_while(|line| !line.is_empty())
            .collect();
        stream.write_all(&response).unwrap();
        send.send(request).unwrap();
    });
    (Client::new(&url).unwrap(), received)
}

fn request(client: &Client) -> Request {
    Request {
        method: "GET",
        url: format!("{}/items/a%2Fb%20%2B%C3%A9/part%23one", client.base_url),
        headers: vec![
            ("Accept", "application/json".into()),
            ("Authorization", "Bearer header-secret".into()),
        ],
        status: 200,
    }
}

fn get(response: &[u8], limit: usize) -> Result<Vec<u8>, TransportError> {
    let (mut client, received) = server(response);
    client.max_response_bytes = limit;
    let result = execute(&client, request(&client));
    received.recv_timeout(TIMEOUT).unwrap();
    result
}

fn assert_sanitized(error: TransportError, expected: TransportError) {
    assert_eq!(error, expected);
    for text in [format!("{error:?}"), error.to_string()] {
        assert!(!text.contains("secret"));
        assert!(!text.contains("127.0.0.1"));
    }
    assert!(std::error::Error::source(&error).is_none());
}

#[test]
fn preserves_bound_path_headers_and_json_bytes() {
    let (client, received) = server(
        b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 11\r\n\r\n{\"id\":\"42\"}",
    );
    assert_eq!(client.max_response_bytes, 1024 * 1024);
    let bytes = execute(&client, request(&client)).unwrap();
    assert_eq!(bytes, br#"{"id":"42"}"#);
    let lines = received.recv_timeout(TIMEOUT).unwrap();
    assert_eq!(
        lines[0],
        "GET /v1/items/a%2Fb%20%2B%C3%A9/part%23one HTTP/1.1"
    );
    let values = |name: &str| {
        lines[1..]
            .iter()
            .filter_map(|line| line.split_once(':'))
            .filter(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.trim())
            .collect::<Vec<_>>()
    };
    assert_eq!(values("Accept"), ["application/json"]);
    assert_eq!(values("Authorization"), ["Bearer header-secret"]);
}

#[test]
fn honors_the_modeled_success_status_and_preserves_binary_bytes() {
    let (mut client, received) = server(
        b"HTTP/1.1 206 Partial Content\r\nContent-Type: application/octet-stream\r\nContent-Length: 4\r\n\r\n\x00\xff\x80\n",
    );
    client.max_response_bytes = 4;
    let mut request = request(&client);
    request.status = 206;
    request.headers = vec![("Accept", "application/octet-stream".into())];
    assert_eq!(execute(&client, request).unwrap(), b"\x00\xff\x80\n");
    let lines = received.recv_timeout(TIMEOUT).unwrap();
    assert!(
        lines
            .iter()
            .any(|line| line.eq_ignore_ascii_case("accept: application/octet-stream"))
    );
}

#[test]
fn rejects_oversized_lengths_before_reading_and_allows_zero_bytes() {
    let empty = b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n";
    assert_eq!(get(empty, 0).unwrap(), b"");
    let too_long = b"HTTP/1.1 200 OK\r\nContent-Length: 1048577\r\n\r\n";
    assert_eq!(
        get(too_long, 1024 * 1024),
        Err(TransportError::ResponseTooLarge)
    );
}

#[test]
fn bounds_streams_without_content_length_inclusively() {
    let chunked =
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nab\r\n2\r\ncd\r\n0\r\n\r\n";
    let closed = b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\nabcd";
    for response in [chunked.as_slice(), closed] {
        assert_eq!(get(response, 4).unwrap(), b"abcd");
        assert_eq!(get(response, usize::MAX).unwrap(), b"abcd");
        for limit in [0, 3] {
            assert_eq!(get(response, limit), Err(TransportError::ResponseTooLarge));
        }
    }
}

#[test]
fn incomplete_fixed_or_chunked_bodies_are_transport_failures() {
    let fixed = b"HTTP/1.1 200 OK\r\nContent-Length: 7\r\n\r\nsecret";
    let chunked = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n6\r\nsecret\r\n";
    assert_sanitized(get(fixed, 7).unwrap_err(), TransportError::Transport);
    assert_sanitized(get(chunked, 6).unwrap_err(), TransportError::Transport);
}

#[test]
fn reports_the_original_status_without_following_redirects_or_reading_error_bodies() {
    for code in [201, 302, 307, 404, 503] {
        let response = format!(
            "HTTP/1.1 {code} secret\r\nLocation: /redirect-secret\r\nContent-Length: 6\r\n\r\nsecret"
        );
        assert_sanitized(
            get(response.as_bytes(), 0).unwrap_err(),
            TransportError::UnexpectedStatus(code),
        );
    }
}

#[test]
fn rejects_invalid_endpoints_and_redacts_client_details() {
    for url in [
        "not a URL",
        "/secret",
        "ftp://example.com/secret",
        "http://user:secret@example.com",
        "http://:80/secret",
        "https://example.com:65536/secret",
        "https://example.com/?secret",
        "https://example.com/#secret",
    ] {
        assert_sanitized(
            Client::new(url).unwrap_err(),
            TransportError::InvalidBaseUrl,
        );
    }
    let client = Client::new("https://[::1]:8443/secret/").unwrap();
    assert!(!format!("{client:?}").contains("secret"));
}

#[test]
fn malformed_bindings_and_failed_connections_keep_secrets_out_of_errors() {
    let address = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let client = Client::new(&format!("http://{address}/secret")).unwrap();
    let mut invalid = request(&client);
    invalid
        .headers
        .push(("X-Id", "bad\r\nX-Extra: secret".into()));
    assert_sanitized(
        execute(&client, invalid).unwrap_err(),
        TransportError::InvalidBinding,
    );
    assert_sanitized(
        execute(&client, request(&client)).unwrap_err(),
        TransportError::Transport,
    );
}
