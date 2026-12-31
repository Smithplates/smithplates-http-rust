pub mod bindings;
use bindings::{BindingError, FileInput, Payload, describe_file, download_file};

fn input() -> FileInput {
    FileInput {
        folder: "a/b +%".into(),
        file_key: "one/é+?#".into(),
        accept: None,
        request_id: None,
    }
}

#[test]
fn inspect_requests_and_choose_response_handling() {
    let mut input = input();
    let base = "https://example.test:8443/api/";
    let doc = describe_file(base, &input).unwrap();
    assert_eq!(doc.method, "GET");
    assert_eq!(
        doc.path(),
        "/api/folders/a%2Fb%20%2B%25/files/one/%C3%A9%2B%3F%23"
    );
    assert_eq!(doc.url, format!("https://example.test:8443{}", doc.path()));
    assert_eq!(
        doc.headers,
        [
            ("Accept", "application/json".into()),
            ("X-Protocol", "v1".into())
        ]
    );
    assert_eq!((doc.status, doc.payload), (200, Payload::Document));

    input.accept = Some("application/octet-stream".into());
    input.request_id = Some("secret".into());
    let blob = download_file("http://[::1]:8080", &input).unwrap();
    assert_eq!(blob.path(), "/content/one%2F%C3%A9%2B%3F%23/a%2Fb%20%2B%25");
    assert_eq!(
        blob.headers,
        [
            ("Accept", "application/octet-stream".into()),
            ("X-Request-Id", "secret".into()),
            ("X-Protocol", "v1".into()),
        ]
    );
    assert_eq!((blob.status, blob.payload), (206, Payload::Blob));
    assert!(!format!("{blob:?}").contains("secret"));
    assert!(!format!("{blob:?}").contains(blob.path()));
}

#[test]
fn required_keyword_field_and_inherited_or_canceled_header_defaults() {
    let input = bindings::IndexInput {
        type_: "public".into(),
        accept: None,
        fallback: None,
    };
    let request = bindings::get_index("https://example.test", &input).unwrap();
    assert_eq!(
        request.headers,
        [
            ("X-Type", "public".into()),
            ("Accept", "application/json".into()),
        ]
    );
}

#[test]
fn percent_encoding_preserves_only_unreserved_bytes_and_greedy_slashes() {
    let mut input = input();
    input.folder = "AZaz09-._~".into();
    input.file_key = ":/[]@!$&'()*,;=/%2F/🦀".into();
    let request = describe_file("https://example.test", &input).unwrap();
    assert_eq!(
        request.path(),
        "/folders/AZaz09-._~/files/%3A/%5B%5D%40%21%24%26%27%28%29%2A%2C%3B%3D/%252F/%F0%9F%A6%80"
    );
}

#[test]
fn reject_malformed_urls_labels_and_headers_without_echoing_inputs() {
    let base = "http://127.0.0.1:8000";
    let mut input = input();
    for url in [
        "example.test",
        "file:///tmp",
        "http:///a",
        "http://u:secret@example.test",
        "https://example.test:65536",
        "http://[invalid]",
        "http://host:abc",
        "http://host/../a",
        "http://host/?secret",
        "http://host/#secret",
        "http://host/a b",
        "http://host\\secret",
    ] {
        assert_eq!(
            describe_file(url, &input),
            Err(BindingError::InvalidBaseUrl),
            "{url}"
        );
    }
    for bad in [
        "",
        ".",
        "..",
        "/file",
        "file/",
        "a//b",
        "a/./b",
        "../secret",
    ] {
        input.file_key = bad.into();
        assert_eq!(describe_file(base, &input), Err(BindingError::InvalidLabel));
    }
    input.file_key = "ok".into();
    for bad in ["secret\r\nX-Injected: value", "\0", "\u{7f}", "é"] {
        input.request_id = Some(bad.into());
        let error = download_file(base, &input).unwrap_err();
        assert_eq!(error, BindingError::InvalidHeader);
        assert!(!format!("{error:?} {error}").contains("secret"));
    }
}
