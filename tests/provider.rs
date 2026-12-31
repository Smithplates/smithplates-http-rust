use serde_json::{Value, json};
use smithplates_http_rust::{BACKEND, generate};
use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use tempfile::TempDir;

const BINDINGS: &str = "src/files/bindings.rs";

fn fixture(name: &str) -> Value {
    let bytes = fs::read(format!("tests/fixtures/{name}.json")).unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

fn scratch() -> TempDir {
    fs::create_dir_all("target").unwrap();
    tempfile::tempdir_in("target").unwrap()
}

fn cli(root: &Path, model: &Value, settings: &Value, args: &[&str]) -> Output {
    fs::write(root.join("settings.json"), settings.to_string()).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_smithplates-http-rust"))
        .current_dir(root)
        .args(["--settings", "settings.json"])
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(model.to_string().as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

fn tree(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut files = BTreeMap::new();
    let mut dirs = vec![root.to_owned()];
    while let Some(dir) = dirs.pop() {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                dirs.push(path);
            } else {
                files.insert(
                    path.strip_prefix(root).unwrap().into(),
                    fs::read(path).unwrap(),
                );
            }
        }
    }
    files
}

fn checked(mut settings: Value) -> Value {
    settings["rust"]["enableExternalTemplates"] = true.into();
    settings["rust"]["templateSourcesDirectory"] = "templates".into();
    settings
}

#[test]
fn binary_library_and_checked_pages_match_including_warnings() {
    for (model, mode, count) in [
        ("catalog", "reqwest", 5),
        ("files", "async", 5),
        ("files", "bindings", 1),
        ("files", "sync", 4),
    ] {
        let (model, settings) = (fixture(model), fixture(mode));
        let root = scratch();
        let expected = generate(&model, &settings, root.path()).unwrap();
        assert_eq!(expected.artifacts.len(), count, "{mode}");
        assert_eq!(expected.warnings.len(), 1, "{mode}");
        let result = cli(root.path(), &model, &settings, &["--output", "out"]);
        let stderr = String::from_utf8(result.stderr).unwrap();
        assert!(result.status.success(), "{mode}: {stderr}");
        assert!(result.stdout.is_empty());
        assert_eq!(
            stderr,
            format!("smithplates: warning: {}\n", expected.warnings[0])
        );
        assert_eq!(tree(&root.path().join("out")), expected.artifacts);
        let from_disk = generate(&model, &checked(settings), Path::new(".")).unwrap();
        assert_eq!(expected, from_disk, "{mode}");
    }
}

#[test]
fn defaults_and_shared_sources() {
    let model = fixture("files");
    let run = |settings: &Value| {
        generate(&model, settings, Path::new("."))
            .unwrap()
            .artifacts
    };
    let mut settings = fixture("async");
    let default = run(&settings);
    for client in [
        json!({"bindingsOnly":false}),
        json!({"mode":"async"}),
        json!({"httpLibrary":"reqwest"}),
        json!({"httpLibrary":"reqwest","mode":"async"}),
    ] {
        settings["rust"]["http"]["client"] = client;
        assert_eq!(run(&settings), default);
    }
    let bindings = fixture("bindings");
    let requests = run(&bindings);
    let normalized = smithplates_http_core::settings::normalize(&bindings).unwrap();
    assert_eq!(run(&normalized), requests);
    let sync = run(&fixture("sync"));
    assert_eq!(requests[Path::new(BINDINGS)], sync[Path::new(BINDINGS)]);
    assert_eq!(
        sync[Path::new("src/files/runtime.rs")],
        smithplates_http_rust_ureq::RUNTIME.as_bytes()
    );
    let text = std::str::from_utf8(&requests[Path::new(BINDINGS)]).unwrap();
    assert_eq!(text.matches("pub struct FileInput ").count(), 1);
    let root = scratch();
    let info = cli(
        root.path(),
        &model,
        &fixture("bindings"),
        &["--inspect", BINDINGS],
    );
    assert!(info.status.success());
    let context: Value = serde_json::from_slice(&info.stdout).unwrap();
    assert_eq!(context[0]["values"]["id"], "rust.http.bindings");
    assert_eq!(
        context[0]["values"]["operations"].as_array().unwrap().len(),
        3
    );
}

fn rejected(model: &Value, settings: &Value, stage: &str) -> String {
    let root = scratch();
    let error = generate(model, settings, root.path()).unwrap_err();
    assert_eq!(error.stage, stage, "{error}");
    let result = cli(root.path(), model, settings, &["--output", "out"]);
    let stderr = String::from_utf8(result.stderr).unwrap();
    assert!(!result.status.success());
    assert!(stderr.contains(&error.message), "{stderr} vs {error}");
    assert!(!root.path().join("out").exists());
    error.message
}

fn preflight_rejected(model: &Value, mode: &str, expected: &str) {
    let root = scratch();
    let run = |settings: &Value, args: &[&str]| cli(root.path(), model, settings, args);
    let mut settings = fixture(mode);
    let path = match mode {
        "bindings" => BINDINGS,
        "reqwest" => "src/generated/example/client.rs",
        _ => "src/files/client.rs",
    };
    let output = run(&settings, &["--output", "out"]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "{mode}: {stderr}");
    assert!(stderr.trim_end().ends_with(expected), "{mode}: {stderr}");
    assert!(output.stdout.is_empty());
    assert_eq!(run(&settings, &["--inspect", path]), output);
    if mode != "bindings" {
        settings["rust"]["http"]["outputs"][0]["targets"] = json!(["runtime"]);
        let runtime = path.replace("client.rs", "runtime.rs");
        assert_eq!(run(&settings, &["--output", "out"]), output);
        assert_eq!(run(&settings, &["--inspect", &runtime]), output);
    }
    assert!(!root.path().join("out").exists());
}

#[test]
fn runtime_and_inspection_check_bindings_and_reqwest_models() {
    let mut files = fixture("files");
    files["shapes"]["example#FileInput"]["members"]["folder"]["traits"]["smithy.api#length"] =
        json!({"min":1});
    for mode in ["bindings", "sync", "async"] {
        preflight_rejected(
            &files,
            mode,
            "example#DescribeFile: unsupported @smithy.api#length in request bindings",
        );
    }

    let mut catalog = fixture("catalog");
    catalog["shapes"]["example#Name"]["traits"]["smithy.api#length"] = json!({"min":1});
    preflight_rejected(
        &catalog,
        "reqwest",
        "example#Name: unsupported @smithy.api#length; remove it or use another target",
    );
    let mut settings = fixture("reqwest");
    settings["rust"]["http"]["outputs"][0]["targets"] = json!(["models"]);
    let error = rejected(&catalog, &settings, "generation");
    assert!(
        error.contains("rust.http.models (example#Catalog): bundled Rust client:"),
        "{error}"
    );
}

#[test]
fn reqwest_requires_a_nonempty_string_in_the_first_tag_slot() {
    let mut model = fixture("mixed");
    for tags in [json!([]), json!(["", "refresh"]), json!([null, "refresh"])] {
        model["shapes"]["example#Refresh"]["traits"]["smithy.api#tags"] = tags;
        preflight_rejected(
            &model,
            "async",
            "example#Refresh: operation must declare at least one @tags value for route grouping",
        );
    }
}

#[test]
fn reqwest_rejects_unsupported_wire_locations() {
    let mut model = fixture("catalog");
    model["shapes"]["example#Parameters"] = json!({
        "type":"map", "key":{"target":"smithy.api#String"}, "value":{"target":"smithy.api#String"}
    });
    model["shapes"]["example#GetItemInput"]["members"]["filters"] = json!({
        "target":"example#Parameters", "traits":{"smithy.api#httpQueryParams":{}}
    });
    let error = rejected(&model, &fixture("reqwest"), "generation");
    assert!(
        error.contains("example#GetItemInput$filters: unsupported @smithy.api#httpQueryParams"),
        "{error}"
    );
}

#[test]
fn runtime_and_inspection_do_not_load_checked_pages() {
    let root = scratch();
    let model = fixture("files");
    for mode in ["sync", "async"] {
        let mut settings = checked(fixture(mode));
        let result = cli(
            root.path(),
            &model,
            &settings,
            &["--inspect", "src/files/client.rs"],
        );
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        settings["rust"]["http"]["outputs"][0]["targets"] = json!(["runtime"]);
        let runtime = generate(&model, &settings, root.path()).unwrap();
        assert!(
            runtime
                .artifacts
                .contains_key(Path::new("src/files/runtime.rs"))
        );
    }
}

#[test]
fn reqwest_rejects_invalid_generated_type_names() {
    let files = fixture("files").to_string();
    for (id, renamed, diagnostic) in [
        (
            "example#Contents",
            "example#_200Response",
            "invalid Rust model name '200Response'",
        ),
        (
            "example#DownloadFile",
            "example#_200Download",
            "invalid Rust operation error name '200DownloadError'",
        ),
    ] {
        let model = serde_json::from_str(&files.replace(id, renamed)).unwrap();
        preflight_rejected(&model, "async", &format!("{renamed}: {diagnostic}"));
        // These targets emit neither response models nor per-operation error types.
        for mode in ["bindings", "sync"] {
            generate(&model, &fixture(mode), Path::new(".")).unwrap();
        }
    }
    let model =
        serde_json::from_str(&files.replace("example#IndexInput", "example#_200Input")).unwrap();
    for mode in ["bindings", "sync", "async"] {
        preflight_rejected(
            &model,
            mode,
            "invalid or reserved Rust input name '200Input'",
        );
    }
}

#[test]
fn reqwest_checks_generated_method_member_and_variant_names() {
    let mixed = fixture("mixed").to_string();
    let model = serde_json::from_str(&mixed.replace("example#Refresh", "example#_")).unwrap();
    preflight_rejected(
        &model,
        "async",
        "example#_: invalid Rust operation name '_'",
    );

    for (shape, key, expected) in [
        ("example#Item", "_", "invalid Rust member name '_'"),
        (
            "example#Choice",
            "_200Ok",
            "invalid Rust variant name '200Ok'",
        ),
    ] {
        let mut model = fixture("catalog");
        model["shapes"][shape]["members"][key] = json!({"target":"smithy.api#String"});
        let error = rejected(&model, &fixture("reqwest"), "generation");
        assert!(error.ends_with(expected), "{error}");
    }
}

#[test]
fn invalid_selectors_never_publish_output() {
    let model = fixture("files");
    for client in [
        json!({"mode":"sync"}),
        json!({"mode":"both"}),
        json!({"mode":"Async"}),
        json!({"httpLibrary":"reqwest","mode":"sync"}),
        json!({"httpLibrary":"reqwest","mode":"both"}),
        json!({"httpLibrary":"ureq"}),
        json!({"httpLibrary":"ureq","mode":"async"}),
        json!({"httpLibrary":"ureq","mode":"both"}),
        json!({"httpLibrary":"ureq.sync"}),
        json!({"httpLibrary":"bindings"}),
        json!({"bindingsOnly":true,"mode":"async"}),
        json!({"bindingsOnly":true,"httpLibrary":"reqwest"}),
        json!({"bindingsOnly":true,"httpLibrary":"ureq","mode":"sync"}),
        json!({"bindingsOnly":"true"}),
        json!({"bindingsOnly":null}),
        json!({"BindingsOnly":true}),
    ] {
        let mut settings = fixture("async");
        settings["rust"]["http"]["client"] = client;
        let error = rejected(&model, &settings, "settings");
        assert!(error.contains("rust.http.client"), "{error}");
    }
}

#[test]
fn unsupported_get_bindings_fail_before_publication() {
    let cases = [
        ("/example#Files/traits/smithy.api#httpBearerAuth", json!({})),
        (
            "/example#DescribeFile/traits/smithy.api#http/method",
            json!("POST"),
        ),
        (
            "/example#DescribeFile/traits/smithy.api#http/uri",
            json!("/files/{fileKey+}/{folder}?page=1"),
        ),
        (
            "/example#DescribeFile/traits/smithy.api#http/uri",
            json!("/files/{missing}/{folder}"),
        ),
        (
            "/example#DescribeFile/traits/smithy.api#http/code",
            json!(204),
        ),
        (
            "/example#FileInput/members/requestId/traits",
            json!({"smithy.api#httpQuery":"id"}),
        ),
        (
            "/example#FileInput/members/folder/traits",
            json!({"smithy.api#httpLabel":{}}),
        ),
        (
            "/example#FileInput/members/folder/target",
            json!("smithy.api#Long"),
        ),
        (
            "/example#FileInput/members/accept/traits/smithy.api#default",
            json!(5),
        ),
        (
            "/example#FileInput/members/accept/traits/smithy.api#required",
            json!({}),
        ),
        (
            "/example#FileInput/members/accept/traits/smithy.api#default",
            json!("a\r\nb"),
        ),
        (
            "/example#FileInput/members/requestId/traits/smithy.api#httpHeader",
            json!("aCcEpT"),
        ),
        (
            "/example#FileInput/members/requestId/traits/smithy.api#httpHeader",
            json!("X-Bad Header"),
        ),
        (
            "/example#FileInput/members/requestId/traits/smithy.api#httpHeader",
            json!("Host"),
        ),
        (
            "/example#FileInput/members/requestId/traits/smithy.api#httpHeader",
            json!("x-protocol"),
        ),
        (
            "/example#Description/members/data/target",
            json!("smithy.api#String"),
        ),
        (
            "/example#Description/members/marker",
            json!({"target":"smithy.api#String","traits":{"smithy.api#httpHeader":"X-Marker"}}),
        ),
        (
            "/example#Contents/members/bytes/traits",
            json!({"smithy.api#httpPayload":{}}),
        ),
        (
            "/example#Contents/members/bytes/traits",
            json!({"smithy.api#httpPayload":{},"smithy.api#required":{},"smithy.api#streaming":{}}),
        ),
    ];
    for (path, value) in cases {
        let mut model = fixture("files");
        let (parent, field) = path.rsplit_once('/').unwrap();
        model["shapes"].pointer_mut(parent).unwrap()[field] = value;
        for mode in ["bindings", "sync", "async"] {
            let error = rejected(&model, &fixture(mode), "generation");
            assert!(error.contains("example#"), "{mode} {path}: {error}");
        }
    }
}

#[test]
fn modeled_errors_require_reqwest_even_for_bodyless_gets() {
    let model = fixture("mixed");
    for mode in ["sync", "bindings"] {
        let mut settings = fixture(mode);
        settings["rust"]["http"]["outputs"][0]["tags"] = json!(["snapshot"]);
        let message = rejected(&model, &settings, "generation");
        assert!(message.contains("modeled errors"), "{message}");
    }
    let result = generate(&model, &fixture("async"), Path::new(".")).unwrap();
    let from_disk = generate(&model, &checked(fixture("async")), Path::new(".")).unwrap();
    assert_eq!(result, from_disk);
}

#[test]
fn selection_checks_capabilities_per_output_and_rejects_collisions() {
    let mut model = fixture("files");
    model["shapes"]["example#DownloadFile"]["traits"]["smithy.api#http"]["method"] = "POST".into();
    let mut settings = fixture("bindings");
    settings["rust"]["http"]["outputs"][0]["tags"] = json!(["metadata"]);
    let files = generate(&model, &settings, Path::new("."))
        .unwrap()
        .artifacts;
    let module = std::str::from_utf8(&files[Path::new(BINDINGS)]).unwrap();
    assert!(module.contains("pub fn describe_file("));
    assert!(!module.contains("download_file"));
    model["shapes"]["example#FileInput"]["members"]["request_id"] =
        json!({"target":"smithy.api#String","traits":{"smithy.api#httpHeader":"X-Duplicate"}});
    let error = rejected(&model, &settings, "generation");
    assert!(error.contains("duplicate Rust member"), "{error}");
}

#[test]
fn checked_edits_recover_and_protected_includes_are_checked() {
    let root = scratch();
    for (path, bytes) in tree(Path::new("templates")) {
        assert_eq!(
            (BACKEND.http_page)(&path.to_str().unwrap().replace('\\', "/")),
            Some(bytes.as_slice())
        );
        let path = root.path().join("templates").join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }
    let model = fixture("files");
    let source = root.path().join("templates/bindings/requests.rs.askama");
    let original = fs::read_to_string(&source).unwrap();
    fs::write(&source, "{% if false %}{{ missing }}{% endif %}").unwrap();
    let err = generate(&model, &checked(fixture("bindings")), root.path()).unwrap_err();
    assert!(err.message.contains("missing"), "{err}");
    fs::write(&source, format!("// custom\n{original}")).unwrap();
    for (mode, path) in [
        ("bindings", BINDINGS),
        ("sync", BINDINGS),
        ("async", "src/files/client.rs"),
    ] {
        let result = generate(&model, &checked(fixture(mode)), root.path()).unwrap();
        assert!(
            std::str::from_utf8(&result.artifacts[Path::new(path)])
                .unwrap()
                .contains("// custom\n")
        );
    }
    let path = root.path().join("templates/reqwest/headers.rs.askama");
    let headers = fs::read_to_string(&path).unwrap();
    fs::write(&path, format!("{headers} ")).unwrap();
    let err = generate(
        &fixture("catalog"),
        &checked(fixture("reqwest")),
        root.path(),
    )
    .unwrap_err();
    assert!(err.message.contains("reqwest/headers.rs.askama"), "{err}");
    assert!(err.message.contains("unmodified"), "{err}");
}

#[test]
fn shared_models_without_a_client_plan_escalate_cached_page_protection() {
    use smithplates_http_core::{Strategy, View, external::Programs, model};
    let root = scratch();
    let pages = root.path().join("templates/reqwest");
    fs::create_dir_all(&pages).unwrap();
    for name in ["client", "decode", "headers", "models"] {
        let file = format!("{name}.rs.askama");
        fs::copy(Path::new("templates/reqwest").join(&file), pages.join(file)).unwrap();
    }
    let catalog = fixture("catalog");
    let settings = fixture("reqwest");
    let expected = generate(&catalog, &settings, root.path()).unwrap();
    assert_eq!(
        expected,
        generate(&catalog, &checked(settings), root.path()).unwrap()
    );
    let secured = model::normalize(&catalog).unwrap();
    let mut public = secured.clone();
    for operation in &model::services(&secured, model::HTTP).unwrap()[0].operations {
        public["shapes"][operation]["traits"]["smithy.api#auth"] = json!([]);
    }

    let render = |model: &Value, variant: &str, programs: &mut Programs<'_>| {
        let services = model::services(model, model::HTTP).unwrap();
        let service = &services[0];
        let view = View {
            model,
            language: "rust",
            settings: &json!({"enableExternalTemplates":true, "templateSourcesDirectory":"templates"}),
            output: &json!({}),
            service: &service.id,
            operations: &service.operations,
            models: &model::reachable(model, &services).unwrap(),
            subject: None,
            tag: None,
            role: "sql",
            variant,
            template: "models/models.ssp",
            id: "rust.http.models",
            package: "example",
            strategy: &Strategy::new("rust").unwrap(),
            root: root.path(),
        };
        (BACKEND.renderer)(model).render(&view, programs)
    };
    let mut programs = Programs::default();
    programs.http_page = BACKEND.http_page;
    for variant in ["", "postgres"] {
        assert_eq!(
            render(&secured, variant, &mut programs).unwrap().as_bytes(),
            expected.artifacts[Path::new("src/generated/example/models.rs")]
        );
    }
    fs::write(pages.join("models.rs.askama"), "// edited").unwrap();
    let mut programs = Programs::default();
    programs.http_page = BACKEND.http_page;
    assert_eq!(render(&public, "", &mut programs).unwrap(), "// edited");
    let error = render(&secured, "postgres", &mut programs).unwrap_err();
    assert!(error.contains("unmodified bundled HTTP"), "{error}");
}

#[test]
fn compile_and_run_requests_without_any_dependencies() {
    let root = scratch();
    let result = generate(&fixture("files"), &fixture("bindings"), root.path()).unwrap();
    fs::write(
        root.path().join("bindings.rs"),
        &result.artifacts[Path::new(BINDINGS)],
    )
    .unwrap();
    fs::copy(
        "tests/bindings/consumer.rs",
        root.path().join("consumer.rs"),
    )
    .unwrap();
    let binary = format!("consumer{}", std::env::consts::EXE_SUFFIX);
    assert!(
        Command::new("rustc")
            .current_dir(root.path())
            .args([
                "--edition=2024",
                "-Dwarnings",
                "--test",
                "consumer.rs",
                "-o",
                &binary
            ])
            .status()
            .unwrap()
            .success()
    );
    assert!(
        Command::new(root.path().join(binary))
            .status()
            .unwrap()
            .success()
    );
}
