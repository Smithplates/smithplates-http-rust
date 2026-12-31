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

fn reserved_method() -> Value {
    serde_json::from_str(
        &fixture("mixed")
            .to_string()
            .replace("example#Refresh", "example#New"),
    )
    .unwrap()
}

#[test]
fn replaced_client_does_not_reserve_reqwest_method_names() {
    let root = scratch();
    let mut model = reserved_method();
    let mut settings = fixture("async");
    settings["rust"]["http"]["outputs"][0]["targets"] = json!(["client"]);
    let error = generate(&model, &settings, root.path()).unwrap_err();
    assert!(
        error.message.contains("reserved operation name 'new'"),
        "{error}"
    );

    settings["rust"]["enableExternalTemplates"] = true.into();
    settings["rust"]["http"]["client"]["additionalTemplatesDirectory"] = ".".into();
    let path = "src/files/custom.rs";
    let mut output = json!({
        "id":"custom", "artifactKind":"src", "overrides":"rust.http.client",
        "template":"custom.txt", "outputPath":"{{rootNamespaceDir}}/custom.rs",
        "binding":{"type":"service"}
    });
    fs::write(root.path().join("custom.txt"), "// custom").unwrap();
    let write = |output: &Value| {
        fs::write(
            root.path().join("outputs.json"),
            json!({"shared":[output]}).to_string(),
        )
        .unwrap();
    };
    write(&output);
    let run = || generate(&model, &settings, root.path());
    assert_eq!(run().unwrap().artifacts[Path::new(path)], b"// custom");
    let info =
        smithplates_http_core::inspect(BACKEND, &model, &settings, root.path(), path).unwrap();
    assert_eq!(info[0]["values"]["id"], "custom");
    output["template"] = "custom.rs".into();
    fs::write(root.path().join("custom.rs"), "// verbatim").unwrap();
    write(&output);
    assert_eq!(run().unwrap().artifacts[Path::new(path)], b"// verbatim");

    let mut with_runtime = settings.clone();
    with_runtime["rust"]["http"]["outputs"][0]["targets"] = json!(["client", "runtime"]);
    let error = generate(&model, &with_runtime, root.path()).unwrap_err();
    assert!(
        error.message.contains("reserved operation name 'new'"),
        "{error}"
    );

    // The service contract still applies when the client page is replaced.
    settings["rust"]["http"]["outputs"][0]["tags"] = json!(["snapshot"]);
    model["shapes"]["example#New"]["traits"]["smithy.api#tags"] = json!([]);
    let error = generate(&model, &settings, root.path()).unwrap_err();
    assert!(error.message.contains("@tags"), "{error}");
}

#[test]
fn operation_groups_share_checked_get_models_but_emit_only_their_own_methods() {
    let mut custom = BACKEND;
    custom.asset = |key| match key {
        "by-operation/outputs.json" => Some(
            br#"{"variants":{"reqwest":[{
            "id":"group.client","overrides":"rust.http.client",
            "artifactKind":"src","template":"client.ssp",
            "outputPath":"{{rootNamespaceDir}}/{{tagName}}.rs",
            "binding":{"type":"operation","groupBy":"tag"}
        }]}}"#,
        ),
        _ => (BACKEND.asset)(key),
    };
    let root = Path::new(".");
    for (fixture_name, tags) in [
        ("files", ["metadata", "content"]),
        ("files", ["index", "content"]),
        ("mixed", ["snapshot", "refresh"]),
    ] {
        let model = fixture(fixture_name);
        let mut settings = fixture("async");
        settings["rust"]["http"]["client"]["additionalTemplatesDirectory"] =
            "classpath:by-operation".into();
        settings["rust"]["http"]["outputs"][0]["targets"] = json!(["client"]);
        settings["rust"]["http"]["outputs"][0]["tags"] = json!(tags);
        for tag in tags {
            let path = format!("src/files/{tag}.rs");
            let info =
                smithplates_http_core::inspect(custom, &model, &settings, root, &path).unwrap();
            assert_eq!(info[0]["values"]["operations"].as_array().unwrap().len(), 1);
        }
        let files = smithplates_http_core::generate(custom, &model, &settings, root).unwrap();
        assert_eq!(files.artifacts.len(), 2);
        for tag in tags {
            let mut single = fixture("async");
            single["rust"]["http"]["outputs"][0]["tags"] = json!([tag]);
            single["rust"]["http"]["outputs"][0]["targets"] = json!(["client"]);
            let expected = generate(&model, &single, root).unwrap();
            assert_eq!(
                files.artifacts[Path::new(&format!("src/files/{tag}.rs"))],
                expected.artifacts[Path::new("src/files/client.rs")]
            );
        }
    }
}

#[test]
fn model_names_are_local_to_the_selected_namespaces() {
    let root = scratch();
    fs::write(root.path().join("outputs.json"), "{}").unwrap();
    let mut model = fixture("mixed");
    let shapes = &mut model["shapes"];
    shapes["example#Refresh"]["input"] = json!({"target":"incoming#Task_Record"});
    shapes["example#Refresh"]["output"] = json!({"target":"outgoing#TaskRecord"});
    shapes["example#Refresh"]["traits"]["smithy.api#http"]["code"] = 200.into();
    shapes["incoming#Task_Record"] =
        json!({"type":"structure","members":{"request":{"target":"smithy.api#String"}}});
    shapes["outgoing#TaskRecord"] =
        json!({"type":"structure","members":{"response":{"target":"smithy.api#String"}}});
    let mut settings = fixture("async");
    settings["rust"]["enableExternalTemplates"] = true.into();
    settings["rust"]["http"]["client"] = json!({
        "httpLibrary":"reqwest","mode":"async","templateDirectory":".",
        "additionalTemplatesDirectory":"classpath:rust/src/http/models"
    });
    settings["rust"]["http"]["outputs"][0]["targets"] = json!(["models"]);
    let path = "src/files/models.rs";
    let error = generate(&model, &settings, root.path()).unwrap_err();
    assert!(
        error.message.contains("duplicate flat model name"),
        "{error}"
    );
    let inspect = smithplates_http_core::inspect(BACKEND, &model, &settings, root.path(), path);
    assert_eq!(inspect.unwrap_err().message, error.message);
    settings["rust"]["http"]["outputs"][0]["namespaces"] = json!(["outgoing"]);
    let files = generate(&model, &settings, root.path()).unwrap().artifacts;
    let text = std::str::from_utf8(&files[Path::new(path)]).unwrap();
    assert_eq!(text.matches("pub struct TaskRecord").count(), 1);
    assert!(text.contains("pub response:") && !text.contains("pub request:"));
    let info =
        smithplates_http_core::inspect(BACKEND, &model, &settings, root.path(), path).unwrap();
    assert_eq!(info[0]["values"]["id"], "rust.http.models");

    let mut custom = BACKEND;
    custom.asset = |key| match key {
        "per-model/outputs.json" => Some(
            br#"{"shared":[{
            "id":"group.models","artifactKind":"src","template":"models/models.ssp",
            "outputPath":"{{rootNamespaceDir}}/models.rs",
            "binding":{"type":"model","groupBy":"all"}
        },{
            "id":"group.helper","artifactKind":"src","template":"helper.rs",
            "outputPath":"{{rootNamespaceDir}}/helper.rs",
            "binding":{"type":"model"}
        }]}"#,
        ),
        "per-model/helper.rs" => Some(b"// helper"),
        _ => (BACKEND.asset)(key),
    };
    settings["rust"]["http"]["client"]["additionalTemplatesDirectory"] =
        "classpath:per-model".into();
    let with_helper =
        smithplates_http_core::generate(custom, &model, &settings, root.path()).unwrap();
    assert_eq!(
        with_helper.artifacts[Path::new(path)],
        files[Path::new(path)]
    );
    assert_eq!(
        with_helper.artifacts[Path::new("src/files/helper.rs")],
        b"// helper"
    );
    let info =
        smithplates_http_core::inspect(custom, &model, &settings, root.path(), path).unwrap();
    assert_eq!(info[0]["values"]["id"], "group.models");

    // Neither role should restore full client validation when only the
    // other role contributes models.
    for (server, client) in [("models", "client"), ("client", "models")] {
        settings["rust"]["http"]["server"] = json!({
            "templateDirectory":".","webFramework":"reqwest",
            "additionalTemplatesDirectory":format!("classpath:rust/src/http/{server}")
        });
        settings["rust"]["http"]["client"]["additionalTemplatesDirectory"] =
            format!("classpath:rust/src/http/{client}").into();
        let selected = generate(&model, &settings, root.path()).unwrap().artifacts;
        assert_eq!(selected, files);
        let info =
            smithplates_http_core::inspect(BACKEND, &model, &settings, root.path(), path).unwrap();
        assert_eq!(info[0]["values"]["id"], "rust.http.models");
    }
}

#[test]
fn classpath_groups_cannot_emit_a_model_twice_or_hide_client_types() {
    let mut custom = BACKEND;
    custom.asset = |key| match key {
        "groups/outputs.json" => Some(
            br#"{"variants":{"reqwest":[{
            "id":"groups.models","overrides":"rust.http.models",
            "artifactKind":"src","template":"models/models.ssp",
            "outputPath":"{{rootNamespaceDir}}/models.rs",
            "binding":{"type":"model","groupBy":"tag"}
        },{
            "id":"groups.client","overrides":"rust.http.client",
            "artifactKind":"src","template":"client.ssp",
            "outputPath":"{{rootNamespaceDir}}/client.rs",
            "binding":{"type":"model","groupBy":"all","filters":["untagged"]}
        }]}}"#,
        ),
        _ => (BACKEND.asset)(key),
    };
    let root = Path::new(".");
    let mut settings = fixture("async");
    settings["rust"]["http"]["client"]["additionalTemplatesDirectory"] = "classpath:groups".into();
    let mut tagged = fixture("mixed");
    tagged["shapes"]["example#SnapshotOutput"]["traits"]["smithy.api#tags"] =
        json!(["snapshot", "snapshot"]);
    let mut files = fixture("files");
    files["shapes"]["example#IndexInput"]["traits"]["smithy.api#tags"] = json!(["other"]);
    let invalid = serde_json::from_str(
        &files
            .to_string()
            .replace("example#IndexInput", "example#_200Input"),
    )
    .unwrap();
    for (targets, model, message) in [
        (
            json!(["models"]),
            &tagged,
            "duplicate flat model name 'SnapshotOutput'",
        ),
        (
            json!(["models", "runtime"]),
            &tagged,
            "duplicate flat model name 'SnapshotOutput'",
        ),
        (
            json!(["client"]),
            &invalid,
            "invalid or reserved Rust input name '200Input'",
        ),
    ] {
        let target = targets[0].as_str().unwrap();
        let path = format!("src/files/{target}.rs");
        settings["rust"]["http"]["outputs"][0]["targets"] = targets;
        let error = smithplates_http_core::generate(custom, model, &settings, root).unwrap_err();
        assert!(error.message.contains(message), "{error}");
        let info = smithplates_http_core::inspect(custom, model, &settings, root, &path);
        assert_eq!(info.unwrap_err().message, error.message);
    }
    settings["rust"]["http"]["outputs"][0]["targets"] = json!(["client"]);
    let expected = generate(&files, &fixture("async"), root).unwrap().artifacts;
    let result = smithplates_http_core::generate(custom, &files, &settings, root).unwrap();
    let path = Path::new("src/files/client.rs");
    assert_eq!(result.artifacts[path], expected[path]);
}

#[test]
fn filtered_models_check_names_in_field_types() {
    let mut model = fixture("mixed");
    let shapes = &mut model["shapes"];
    shapes["example#Refresh"]["output"] = json!({"target":"outgoing#TaskRecord"});
    shapes["example#Refresh"]["traits"]["smithy.api#http"]["code"] = 200.into();
    shapes["outgoing#TaskRecord"] = json!({"type":"structure","members":{}});
    shapes["incoming#Task_Record"] = json!({"type":"structure","members":{}});
    shapes["incoming#Records"] = json!({"type":"list","member":{"target":"incoming#Task_Record"}});
    shapes["incoming#ById"] = json!({"type":"map","key":{"target":"smithy.api#String"},
        "value":{"target":"incoming#Records"}});
    shapes["scalar#Task_Record"] = json!({"type":"string"});
    let mut settings = fixture("async");
    settings["rust"]["http"]["outputs"][0]["targets"] = json!(["models"]);
    settings["rust"]["http"]["outputs"][0]["namespaces"] = json!(["outgoing"]);
    let root = Path::new(".");
    let path = "src/files/models.rs";
    for id in ["incoming#Task_Record", "incoming#ById"] {
        model["shapes"]["outgoing#TaskRecord"]["members"]["request"] = json!({"target":id});
        let error = generate(&model, &settings, root).unwrap_err();
        assert!(
            error
                .message
                .contains("duplicate flat model name 'TaskRecord'"),
            "{error}"
        );
        let info = smithplates_http_core::inspect(BACKEND, &model, &settings, root, path);
        assert_eq!(info.unwrap_err().message, error.message);
    }
    // Scalar aliases resolve to primitives and do not introduce a Rust model name.
    model["shapes"]["outgoing#TaskRecord"]["members"]["request"]["target"] =
        "scalar#Task_Record".into();
    let files = generate(&model, &settings, root).unwrap().artifacts;
    assert!(
        std::str::from_utf8(&files[Path::new(path)])
            .unwrap()
            .contains("Option<String>")
    );
}

#[test]
fn alias_copies_do_not_promote_header_defaults_to_json_roots() {
    let mut custom = BACKEND;
    custom.asset = |key| match key {
        "aliases/outputs.json" => Some(
            br#"{"shared":[{
            "id":"group.models","overrides":"rust.http.models",
            "artifactKind":"src","template":"models/models.ssp",
            "outputPath":"{{rootNamespaceDir}}/models.rs",
            "binding":{"type":"model","groupBy":"all"}
        },{
            "id":"aliases.helper","artifactKind":"src","template":"helper.rs",
            "outputPath":"{{rootNamespaceDir}}/helper.rs",
            "binding":{"type":"model","filters":[{"kind":"alias"}]}
        }]}"#,
        ),
        "aliases/helper.rs" => Some(b"// helper"),
        _ => (BACKEND.asset)(key),
    };
    let model = fixture("files");
    let mut settings = fixture("async");
    let path = "src/files/models.rs";
    let root = Path::new(".");
    settings["rust"]["http"]["client"]["additionalTemplatesDirectory"] = "classpath:aliases".into();
    for targets in [json!(["models", "runtime"]), json!(["models"])] {
        settings["rust"]["http"]["outputs"][0]["targets"] = targets;
        let files = smithplates_http_core::generate(custom, &model, &settings, root).unwrap();
        assert_eq!(
            files.artifacts[Path::new("src/files/helper.rs")],
            b"// helper"
        );
        let info = smithplates_http_core::inspect(custom, &model, &settings, root, path).unwrap();
        assert_eq!(info[0]["values"]["id"], "group.models");
    }
}

#[test]
fn reqwest_get_inputs_use_the_selected_model_namespaces() {
    let mut model = serde_json::from_str(
        &fixture("files")
            .to_string()
            .replace("example#FileInput", "incoming#Task_Record")
            .replace("example#IndexInput", "outgoing#TaskRecord"),
    )
    .unwrap();
    for mode in ["async", "sync", "bindings"] {
        preflight_rejected(&model, mode, "duplicate Rust input name 'TaskRecord'");
    }
    let mut settings = fixture("async");
    settings["rust"]["http"]["outputs"][0]["targets"] = json!(["models"]);
    settings["rust"]["http"]["outputs"][0]["namespaces"] = json!(["outgoing"]);
    let path = "src/files/models.rs";
    let root = Path::new(".");
    let files = generate(&model, &settings, root).unwrap().artifacts;
    let text = std::str::from_utf8(&files[Path::new(path)]).unwrap();
    assert_eq!(text.matches("pub struct TaskRecord").count(), 1);
    assert!(text.contains("pub fallback:") && !text.contains("pub folder:"));
    let info = smithplates_http_core::inspect(BACKEND, &model, &settings, root, path).unwrap();
    assert_eq!(info[0]["values"]["id"], "rust.http.models");

    model["shapes"]["outgoing#TaskRecord"]["traits"]["smithy.api#tags"] = json!(["task", "task"]);
    let mut custom = BACKEND;
    custom.asset = |key| match key {
        "group/outputs.json" => Some(
            br#"{"shared":[{
            "id":"group.models","overrides":"rust.http.models",
            "artifactKind":"src","template":"models/models.ssp",
            "outputPath":"{{rootNamespaceDir}}/models.rs",
            "binding":{"type":"model","groupBy":"all"}
        },{
            "id":"group.helper","artifactKind":"src","template":"helper.rs",
            "outputPath":"{{rootNamespaceDir}}/helper.rs",
            "binding":{"type":"model","groupBy":"tag"}
        }]}"#,
        ),
        "group/helper.rs" => Some(b"// helper"),
        _ => (BACKEND.asset)(key),
    };
    settings["rust"]["http"]["client"]["additionalTemplatesDirectory"] = "classpath:group".into();
    let result = smithplates_http_core::generate(custom, &model, &settings, root).unwrap();
    assert_eq!(result.artifacts[Path::new(path)], files[Path::new(path)]);
    assert_eq!(
        result.artifacts[Path::new("src/files/helper.rs")],
        b"// helper"
    );
    let info = smithplates_http_core::inspect(custom, &model, &settings, root, path).unwrap();
    assert_eq!(info[0]["values"]["id"], "group.models");
}

#[test]
fn empty_model_selection_does_not_reinstate_replaced_clients() {
    let root = scratch();
    let model = reserved_method();
    let mut settings = fixture("async");
    settings["rust"]["enableExternalTemplates"] = true.into();
    settings["rust"]["http"]["client"] = json!({
        "httpLibrary":"reqwest","templateDirectory":".",
        "additionalTemplatesDirectory":"classpath:rust/src/http/client"
    });
    settings["rust"]["http"]["outputs"] = json!([
        {"sourceOutputDir":"src","targets":["client","runtime"]},
        {"sourceOutputDir":"src","targets":["models"]}
    ]);
    let outputs = ["mod", "runtime", "client"].map(|name| json!({
        "id":format!("custom.{name}"), "artifactKind":"src","template":"custom.txt",
        "overrides":format!("rust.http.{name}"), "outputPath":format!("{{{{rootNamespaceDir}}}}/{name}.rs"),
        "binding":{"type":"service"}
    }));
    fs::write(root.path().join("custom.txt"), "// custom").unwrap();
    fs::write(
        root.path().join("outputs.json"),
        json!({"shared":outputs}).to_string(),
    )
    .unwrap();
    let files = generate(&model, &settings, root.path()).unwrap().artifacts;
    assert_eq!(files.len(), 3);
    let info = smithplates_http_core::inspect(
        BACKEND,
        &model,
        &settings,
        root.path(),
        "src/files/client.rs",
    )
    .unwrap();
    assert_eq!(info[0]["values"]["id"], "custom.client");
}

#[test]
fn only_bundled_reqwest_outputs_require_its_response_bindings() {
    let root = scratch();
    let mut model = fixture("mixed");
    model["shapes"]["example#Snapshot"]["traits"]["smithy.api#http"]["method"] = "POST".into();
    let mut settings = fixture("async");
    settings["rust"]["enableExternalTemplates"] = true.into();
    settings["rust"]["http"]["client"]["additionalTemplatesDirectory"] = ".".into();
    fs::write(root.path().join("custom.txt"), "// custom").unwrap();
    fs::write(
        root.path().join("outputs.json"),
        r#"{"shared":[{
        "id":"custom","overrides":"rust.http.client","artifactKind":"src","template":"custom.txt",
        "outputPath":"{{rootNamespaceDir}}/client.rs","binding":{"type":"service"}
    }]}"#,
    )
    .unwrap();
    let path = "src/files/client.rs";
    let mut status = model.clone();
    status["shapes"]["example#SnapshotOutput"]["members"] = json!({
        "status":{"target":"smithy.api#Integer","traits":{"smithy.api#httpResponseCode":{}}}
    });
    for (model, reason) in [
        (model, "unauthenticated HTTP GET"),
        (status, "unsupported @smithy.api#httpResponseCode"),
    ] {
        settings["rust"]["http"]["outputs"][0]["targets"] = json!(["client"]);
        let files = generate(&model, &settings, root.path()).unwrap().artifacts;
        assert_eq!(files[Path::new(path)], b"// custom");
        let info =
            smithplates_http_core::inspect(BACKEND, &model, &settings, root.path(), path).unwrap();
        assert_eq!(info[0]["values"]["id"], "custom");
        for target in ["models", "runtime"] {
            settings["rust"]["http"]["outputs"][0]["targets"] = json!(["client", target]);
            let error = generate(&model, &settings, root.path()).unwrap_err();
            assert!(error.message.contains(reason), "{error}");
            let inspect =
                smithplates_http_core::inspect(BACKEND, &model, &settings, root.path(), path);
            assert_eq!(inspect.unwrap_err().message, error.message);
        }
    }
}

#[test]
fn classpath_client_adds_shared_runtime_to_a_custom_variant() {
    let root = scratch();
    let model = fixture("mixed");
    let mut settings = fixture("async");
    let original = generate(&model, &settings, root.path()).unwrap();
    settings["rust"]["enableExternalTemplates"] = true.into();
    settings["rust"]["http"]["client"] = json!({
        "templateDirectory":".",
        "additionalTemplatesDirectory":"classpath:rust/src/http/client/"
    });
    let page = json!({
        "id":"custom", "artifactKind":"src", "template":"custom.rs",
        "outputPath":"{{rootNamespaceDir}}/client.rs", "binding":{"type":"service"}
    });
    fs::write(root.path().join("custom.rs"), "// custom").unwrap();
    for key in ["custom", "bindings", "ureq.sync"] {
        let deck = json!({"variants":{(key):[page]}});
        fs::write(root.path().join("outputs.json"), deck.to_string()).unwrap();
        let files = generate(&model, &settings, root.path()).unwrap().artifacts;
        assert_eq!(files.len(), 3);
        for name in ["mod.rs", "runtime.rs"] {
            let path = Path::new("src/files").join(name);
            assert_eq!(files[&path], original.artifacts[&path]);
        }
        assert_eq!(files[Path::new("src/files/client.rs")], b"// custom");
        assert_eq!(
            generate(&reserved_method(), &settings, root.path())
                .unwrap()
                .artifacts,
            files
        );
    }
}

#[test]
fn custom_variant_named_bindings_can_import_the_reqwest_models() {
    let root = scratch();
    let model = fixture("mixed");
    let mut settings = fixture("async");
    settings["rust"]["http"]["outputs"][0]["targets"] = json!(["models"]);
    let expected = generate(&model, &settings, root.path()).unwrap().artifacts;
    fs::write(
        root.path().join("outputs.json"),
        r#"{"variants":{"bindings":[]}}"#,
    )
    .unwrap();
    settings["rust"]["enableExternalTemplates"] = true.into();
    settings["rust"]["http"]["client"] = json!({
        "templateDirectory":".",
        "additionalTemplatesDirectory":"classpath:rust/src/http/models"
    });
    assert_eq!(
        generate(&model, &settings, root.path()).unwrap().artifacts,
        expected
    );
    let info = smithplates_http_core::inspect(
        BACKEND,
        &model,
        &settings,
        root.path(),
        "src/files/models.rs",
    )
    .unwrap();
    assert_eq!(info[0]["values"]["id"], "rust.http.models");

    let mut custom = BACKEND;
    custom.asset = |key| match key {
        "alternate/outputs.json" => Some(br#"{"variants":{"bindings":[]}}"#),
        _ => (BACKEND.asset)(key),
    };
    settings["rust"]["http"]["client"] = json!({"templateDirectory":"classpath:alternate"});
    let implicit = smithplates_http_core::generate(custom, &model, &settings, root.path()).unwrap();
    assert_eq!(implicit.artifacts, expected);
}

#[test]
fn shared_model_runtime_does_not_require_a_reqwest_client() {
    let root = scratch();
    let model = fixture("files");
    let mut settings = fixture("sync");
    let mut expected = generate(&model, &settings, root.path()).unwrap().artifacts;
    let problem = PathBuf::from("src/files/http_problem.rs");
    let ordinary = generate(&model, &fixture("async"), root.path()).unwrap();
    expected.insert(problem.clone(), ordinary.artifacts[&problem].clone());
    for (primary, extra) in [("client", "models"), ("models", "client")] {
        let client = &mut settings["rust"]["http"]["client"];
        client["templateDirectory"] = format!("classpath:rust/src/http/{primary}").into();
        client["additionalTemplatesDirectory"] = format!("classpath:rust/src/http/{extra}").into();
        for targets in [vec!["client"], vec!["runtime"], vec!["client", "runtime"]] {
            settings["rust"]["http"]["outputs"][0]["targets"] = json!(targets);
            let files = generate(&model, &settings, root.path()).unwrap().artifacts;
            let mut selected = expected.clone();
            selected.retain(|path, _| {
                let client = path.ends_with("client.rs") || path.ends_with("bindings.rs");
                targets.contains(&if client { "client" } else { "runtime" })
            });
            assert_eq!(files, selected);
        }
    }
    settings["rust"]["http"]["outputs"][0]["targets"] = json!(["runtime"]);
    settings["rust"]["http"]["client"]
        .as_object_mut()
        .unwrap()
        .remove("additionalTemplatesDirectory");
    let copy = generate(&model, &settings, root.path()).unwrap().artifacts;
    assert_eq!(copy.len(), 1);
    assert_eq!(copy[&problem], expected[&problem]);
    fs::write(root.path().join("outputs.json"), "{}").unwrap();
    settings["rust"]["enableExternalTemplates"] = true.into();
    let client = &mut settings["rust"]["http"]["client"];
    client["templateDirectory"] = ".".into();
    client["additionalTemplatesDirectory"] = "classpath:rust/src/http/models".into();
    assert_eq!(
        generate(&model, &settings, root.path()).unwrap().artifacts,
        copy
    );
}

#[test]
fn classpath_overrides_reuse_the_get_renderer_in_either_directory() {
    let root = scratch();
    let model = fixture("files");
    let mut settings = fixture("sync");
    let expected = generate(&model, &settings, root.path()).unwrap().artifacts;
    let mut custom = BACKEND;
    custom.asset = |key| match key {
        "alternate/outputs.json" => Some(
            br#"{"variants":{"ureq.sync":[{
            "id":"alternate.bindings","artifactKind":"src",
            "overrides":"rust.http.bindings","template":"bindings.ssp",
            "outputPath":"{{rootNamespaceDir}}/bindings.rs","binding":{"type":"service"}
        }]}}"#,
        ),
        "copy/outputs.json" => Some(
            br#"{"variants":{"ureq.sync":[{
            "id":"alternate.mod","artifactKind":"src",
            "overrides":"rust.http.mod","template":"mod.rs",
            "outputPath":"{{rootNamespaceDir}}/mod.rs","binding":{"type":"once"}
        }]}}"#,
        ),
        "copy/mod.rs" => (BACKEND.asset)("rust/src/http/client/ureq/mod.rs"),
        _ => (BACKEND.asset)(key),
    };
    let client = "classpath:rust/src/http/client";
    for (other, bindings) in [
        ("classpath:alternate", "alternate.bindings"),
        ("classpath:copy", "rust.http.bindings"),
    ] {
        for (primary, extra) in [(client, other), (other, client)] {
            let cfg = &mut settings["rust"]["http"]["client"];
            cfg["templateDirectory"] = primary.into();
            cfg["additionalTemplatesDirectory"] = extra.into();
            let files =
                smithplates_http_core::generate(custom, &model, &settings, root.path()).unwrap();
            assert_eq!(files.artifacts, expected);
            let info =
                smithplates_http_core::inspect(custom, &model, &settings, root.path(), BINDINGS)
                    .unwrap();
            assert_eq!(info[0]["values"]["id"], bindings);
        }
    }
}

#[test]
fn bindings_variant_can_append_the_ureq_client_page() {
    let model = serde_json::from_str(
        &fixture("files")
            .to_string()
            .replace("example#Contents", "example#_200Response"),
    )
    .unwrap();
    let root = Path::new(".");
    let mut settings = fixture("bindings");
    settings["rust"]["http"]["client"]["additionalTemplatesDirectory"] =
        "classpath:alternate".into();
    let mut custom = BACKEND;
    custom.asset = |key| match key {
        "alternate/outputs.json" => Some(
            br#"{"variants":{"bindings":[{
            "id":"alternate.client","artifactKind":"src","template":"ureq/client.ssp",
            "outputPath":"{{rootNamespaceDir}}/client.rs","binding":{"type":"service"}
        }]}}"#,
        ),
        _ => (BACKEND.asset)(key),
    };
    let files = smithplates_http_core::generate(custom, &model, &settings, root)
        .unwrap()
        .artifacts;
    let expected = generate(&model, &fixture("sync"), root).unwrap().artifacts;
    let path = "src/files/client.rs";
    assert_eq!(files.len(), 2);
    for name in [BINDINGS, path] {
        assert_eq!(files[Path::new(name)], expected[Path::new(name)]);
    }
    let info = smithplates_http_core::inspect(custom, &model, &settings, root, path).unwrap();
    assert_eq!(info[0]["values"]["id"], "alternate.client");
}

#[test]
fn classpath_additions_select_the_transport_and_validate_before_inspection() {
    let root = scratch();
    fs::write(root.path().join("outputs.json"), "{}").unwrap();
    let mut settings = fixture("sync");
    let model = fixture("files");
    let sync = generate(&model, &settings, root.path()).unwrap();
    settings["rust"]["enableExternalTemplates"] = true.into();
    let client = &mut settings["rust"]["http"]["client"];
    client["templateDirectory"] = ".".into();
    client["additionalTemplatesDirectory"] = "classpath:rust/src/http/client".into();
    assert_eq!(
        generate(&model, &settings, root.path()).unwrap().artifacts,
        sync.artifacts
    );
    let mut post = model.clone();
    post["shapes"]["example#DescribeFile"]["traits"]["smithy.api#http"]["method"] = "POST".into();
    let error = generate(&post, &settings, root.path()).expect_err("POST must not become GET");
    assert!(
        error.message.contains("unauthenticated HTTP GET"),
        "{error}"
    );
    let mut status = model.clone();
    status["shapes"]["example#Description"]["members"]["status"] =
        json!({"target":"smithy.api#Integer","traits":{"smithy.api#httpResponseCode":{}}});
    let error = generate(&status, &settings, root.path()).unwrap_err();
    assert!(
        error.message.contains("required document or blob"),
        "{error}"
    );

    let mut inferred = settings.clone();
    inferred["rust"]["http"]["client"]
        .as_object_mut()
        .unwrap()
        .remove("httpLibrary");
    fs::write(
        root.path().join("outputs.json"),
        r#"{"defaultVariant":"ureq","variants":{"ureq":[],"ureq.sync":[]}}"#,
    )
    .unwrap();
    assert_eq!(
        generate(&model, &inferred, root.path()).unwrap().artifacts,
        sync.artifacts
    );
    assert!(
        generate(&post, &inferred, root.path())
            .unwrap_err()
            .message
            .contains("unauthenticated HTTP GET")
    );
    fs::write(root.path().join("outputs.json"), "{}").unwrap();

    let client = &mut settings["rust"]["http"]["client"];
    client["mode"] = "async".into();
    client["httpLibrary"] = "reqwest".into();
    let model = reserved_method();
    for name in ["client", "runtime"] {
        settings["rust"]["http"]["outputs"][0]["targets"] = json!([name]);
        let error = generate(&model, &settings, root.path()).unwrap_err();
        assert!(
            error.message.contains("reserved operation name 'new'"),
            "{error}"
        );
        let path = format!("src/files/{name}.rs");
        let inspect =
            smithplates_http_core::inspect(BACKEND, &model, &settings, root.path(), &path)
                .unwrap_err();
        assert_eq!(inspect.message, error.message);
    }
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
