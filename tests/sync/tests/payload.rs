use smithplates_sync_client_tests::files::{
    bindings::FileInput,
    client::{Client, TransportError},
};
#[path = "../../wire/mod.rs"]
mod wire;
use wire::{BLOB, JSON, check, input, server};

#[test]
fn invalid_base_paths_fail_at_construction() {
    for base in wire::invalid_bases() {
        assert_eq!(
            Client::new(base).unwrap_err(),
            TransportError::InvalidBaseUrl
        );
    }
}

#[test]
fn undeclared_status_precedes_body_checks() {
    for (url, capture) in wire::undeclared_status() {
        let client = Client::new(&url).unwrap();
        assert_eq!(
            client.describe_file(&input(false)),
            Err(TransportError::UnexpectedStatus(404))
        );
        check(capture, false);
    }
}

#[test]
fn exact_limits_and_wire_requests() {
    let (url, capture) = server(200, JSON, Some(JSON.len()));
    let mut client = Client::new(&url).unwrap();
    client.max_response_bytes = JSON.len();
    assert_eq!(client.describe_file(&input(false)).unwrap()["name"], "item");
    check(capture, false);

    let (url, capture) = server(206, BLOB, None);
    let mut client = Client::new(&url).unwrap();
    client.max_response_bytes = BLOB.len();
    assert_eq!(client.download_file(&input(true)).unwrap(), BLOB);
    check(capture, true);
}

#[test]
fn rejects_compressed_responses_before_decoding() {
    let (url, capture) = wire::compressed(false);
    let client = Client::new(&url).unwrap();
    assert_eq!(
        client.describe_file(&input(false)),
        Err(TransportError::Transport)
    );
    check(capture, false);
    let (url, capture) = wire::compressed(true);
    let client = Client::new(&url).unwrap();
    assert_eq!(
        client.download_file(&input(true)),
        Err(TransportError::Transport)
    );
    check(capture, true);
}

#[test]
fn bounded_documents_and_blobs() {
    for length in [Some(BLOB.len()), None] {
        let (url, capture) = server(206, BLOB, length);
        let mut client = Client::new(&url).unwrap();
        client.max_response_bytes = BLOB.len() - 1;
        assert_eq!(
            client.download_file(&input(true)),
            Err(TransportError::ResponseTooLarge)
        );
        check(capture, true);
    }
    let (url, capture) = server(200, JSON, None);
    let mut client = Client::new(&url).unwrap();
    client.max_response_bytes = JSON.len() - 1;
    assert_eq!(
        client.describe_file(&input(false)),
        Err(TransportError::ResponseTooLarge)
    );
    check(capture, false);
}

#[test]
fn status_decode_read_and_connection_failures_are_sanitized() {
    for (status, length, expected) in [
        (302, None, TransportError::UnexpectedStatus(302)),
        (404, None, TransportError::UnexpectedStatus(404)),
        (200, None, TransportError::InvalidJson),
        (200, Some(99), TransportError::Transport),
    ] {
        let (url, capture) = server(status, b"secret", length);
        let client = Client::new(&url).unwrap();
        let err = client.describe_file(&input(false)).unwrap_err();
        assert!(!format!("{err:?} {err}").contains("secret"));
        assert_eq!(err, expected);
        check(capture, false);
    }
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/secret", listener.local_addr().unwrap());
    drop(listener);
    let err = Client::new(&url)
        .unwrap()
        .describe_file(&input(false))
        .unwrap_err();
    assert_eq!(err, TransportError::Transport);
    assert!(!format!("{err:?} {err}").contains("secret"));
}
