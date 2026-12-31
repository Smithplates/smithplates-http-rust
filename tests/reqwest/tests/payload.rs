use smithplates_rust_client_tests::files::{
    client::{Client, DescribeFileError, DownloadFileError, TransportError},
    models::FileInput,
};
#[path = "../../wire/mod.rs"]
mod wire;
use wire::{BLOB, JSON, check, input, server};

#[test]
fn validate_payload_bases_before_url_normalization() {
    use smithplates_rust_client_tests::generated::client::Client as Catalog;
    for base in [
        "http://host/api/../v2",
        "http://host/api/./v2",
        "http://host/%2e%2e/v2",
    ] {
        assert!(matches!(
            Client::new(base),
            Err(TransportError::InvalidBaseUrl)
        ));
        assert!(Catalog::new(base).is_ok());
    }
}

#[tokio::test]
async fn undeclared_status_precedes_body_checks() {
    for (url, capture) in wire::undeclared_status() {
        let client = Client::new(&url).unwrap();
        assert!(matches!(
            client.describe_file(&input(false), None).await,
            Err(DescribeFileError::Client(TransportError::UnexpectedStatus(
                404
            )))
        ));
        check(capture, false);
    }
}

#[tokio::test]
async fn payload_and_ordinary_operations_share_typed_service_errors() {
    use smithplates_rust_client_tests::inventory::client::{
        Client, RefreshError, SnapshotError, TransportError,
    };
    let body = br#"{"reason":"secret"}"#;
    let (url, capture) = server(503, body, None);
    let client = Client::new(&url).unwrap();
    let error = client.snapshot(None).await.err().unwrap();
    assert!(!format!("{error:?} {error}").contains("secret"));
    assert!(matches!(error, SnapshotError::Unavailable(e) if e.reason == "secret"));
    assert!(capture.join().unwrap().starts_with("GET /api/snapshot "));

    let (url, capture) = server(503, body, None);
    let mut client = Client::new(&url).unwrap();
    client.runtime.max_response_bytes = body.len() - 1;
    assert!(matches!(
        client.snapshot(None).await,
        Err(SnapshotError::Client(TransportError::ResponseTooLarge))
    ));
    capture.join().unwrap();

    let (url, capture) = server(503, body, None);
    let client = Client::new(&url).unwrap();
    assert!(
        matches!(client.refresh(None).await, Err(RefreshError::Unavailable(e)) if e.reason == "secret")
    );
    assert!(capture.join().unwrap().starts_with("POST /api/refresh "));
}

#[tokio::test]
async fn exact_limits_and_wire_requests() {
    let (url, capture) = server(200, JSON, Some(JSON.len()));
    let mut client = Client::new(&url).unwrap();
    client.runtime.max_response_bytes = JSON.len();
    let description = client.describe_file(&input(false), None).await.unwrap();
    assert_eq!(description.data["name"], "item");
    check(capture, false);

    let (url, capture) = server(206, BLOB, None);
    let mut client = Client::new(&url).unwrap();
    client.runtime.max_response_bytes = BLOB.len();
    let contents = client.download_file(&input(true), None).await.unwrap();
    assert_eq!(contents.bytes, BLOB);
    check(capture, true);
}

#[tokio::test]
async fn rejects_compressed_responses_before_decoding() {
    let (url, capture) = wire::compressed(false);
    let client = Client::new(&url).unwrap();
    assert!(matches!(
        client.describe_file(&input(false), None).await,
        Err(DescribeFileError::Client(TransportError::Transport))
    ));
    check(capture, false);
    let (url, capture) = wire::compressed(true);
    let client = Client::new(&url).unwrap();
    assert!(matches!(
        client.download_file(&input(true), None).await,
        Err(DownloadFileError::Client(TransportError::Transport))
    ));
    check(capture, true);
}

#[tokio::test]
async fn bounded_documents_and_blobs() {
    for length in [Some(BLOB.len()), None] {
        let (url, capture) = server(206, BLOB, length);
        let mut client = Client::new(&url).unwrap();
        client.runtime.max_response_bytes = BLOB.len() - 1;
        assert!(matches!(
            client.download_file(&input(true), None).await,
            Err(DownloadFileError::Client(TransportError::ResponseTooLarge))
        ));
        check(capture, true);
    }
    let (url, capture) = server(200, JSON, None);
    let mut client = Client::new(&url).unwrap();
    client.runtime.max_response_bytes = JSON.len() - 1;
    assert!(matches!(
        client.describe_file(&input(false), None).await,
        Err(DescribeFileError::Client(TransportError::ResponseTooLarge))
    ));
    check(capture, false);
}

#[tokio::test]
async fn typed_status_decode_and_read_failures() {
    for (status, length, expected) in [
        (302, None, TransportError::UnexpectedStatus(302)),
        (404, None, TransportError::UnexpectedStatus(404)),
        (200, None, TransportError::InvalidJson),
        (200, Some(99), TransportError::Transport),
    ] {
        let (url, capture) = server(status, b"secret", length);
        let client = Client::new(&url).unwrap();
        let err = client
            .describe_file(&input(false), None)
            .await
            .err()
            .unwrap();
        assert!(!format!("{err:?} {err}").contains("secret"));
        assert!(matches!(err, DescribeFileError::Client(e) if e == expected));
        check(capture, false);
    }
}
