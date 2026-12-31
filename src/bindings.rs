//! Lower each checked GET separately. A shared input has one Rust definition,
//! but its labels can have different positions and greediness on each route.
use crate::reqwest::{self, Payload, Prepared, Rust, identifier};
use askama::Template;
use serde_json::Value;
use smithplates_http_core::{
    View, expose,
    external::Programs,
    http_validate::{Binding, Member, Operation},
    name,
};
use std::collections::{HashMap, HashSet};

#[derive(Template)]
#[template(path = "bindings/requests.rs.askama", escape = "none")]
struct Requests<'a> {
    rust: Rust,
    inputs: Vec<Input>,
    operations: Vec<Get<'a>>,
    models: bool,
    labels: bool,
    headers: bool,
}

struct Input {
    name: String,
    fields: Vec<Field>,
}

struct Field {
    name: String,
    required: bool,
}

struct Get<'a> {
    id: &'a str,
    method: String,
    input: Option<String>,
    empty: bool,
    segments: Vec<Segment<'a>>,
    headers: Vec<Header<'a>>,
    status: u64,
    output: String,
    blob: bool,
}

struct Segment<'a> {
    literal: Option<&'a str>,
    field: String,
    greedy: bool,
}

struct Header<'a> {
    name: &'a str,
    field: Option<String>,
    required: bool,
    default: Option<&'a str>,
}

#[derive(Template)]
#[template(path = "ureq/client.rs.askama", escape = "none")]
struct SyncClient<'a> {
    rust: Rust,
    service: &'a str,
    version: &'a str,
    operations: Vec<Get<'a>>,
}

expose!(Requests<'_> { rust, inputs, operations, models, labels, headers });
expose!(Input { name, fields });
expose!(Field { name, required });
expose!(Get<'_> { id, method, input, empty, segments, headers, status, output, blob });
expose!(Segment<'_> { literal, field, greedy });
expose!(Header<'_> { name, field, required, default });
expose!(SyncClient<'_> { rust, service, version, operations });

pub(crate) fn validate(v: &View<'_>, programs: &Programs<'_>, models: bool) -> Result<(), String> {
    let requests = build(v, programs, models)?;
    if models {
        reqwest::validate(v, programs, &requests.into_prepared(None))?;
    }
    Ok(())
}

pub(crate) fn render(v: &View<'_>, programs: &mut Programs<'_>) -> Result<String, String> {
    let requests = build(v, programs, false)?;
    match v.template {
        "bindings.ssp" => programs.page(v, "bindings/requests.rs.askama", &requests),
        "ureq/client.ssp" => programs.page(
            v,
            "ureq/client.rs.askama",
            &SyncClient {
                rust: Rust,
                service: v.service,
                version: v.shape(v.service)["version"]
                    .as_str()
                    .ok_or("missing service version")?,
                operations: requests.operations,
            },
        ),
        template => Err(format!("unsupported template '{template}'")),
    }
}

/// The async deck retains its flat serde models and embeds the constructors
/// only when a selected operation has a document or blob response payload.
pub(crate) fn prepare(v: &View<'_>, programs: &mut Programs<'_>) -> Result<Prepared, String> {
    let requests = build(v, programs, true)?;
    let bindings = if !requests.operations.is_empty() && v.template == "client.ssp" {
        Some(programs.page(v, "bindings/requests.rs.askama", &requests)?)
    } else {
        None
    };
    Ok(requests.into_prepared(bindings))
}

impl Requests<'_> {
    fn into_prepared(self, bindings: Option<String>) -> Prepared {
        let mut payloads = HashMap::new();
        for op in self.operations {
            payloads.insert(
                op.id.into(),
                Payload {
                    field: op.output,
                    blob: op.blob,
                },
            );
        }
        Prepared { bindings, payloads }
    }
}

fn build<'a>(v: &View<'_>, programs: &Programs<'a>, models: bool) -> Result<Requests<'a>, String> {
    let mut inputs = Vec::new();
    let mut classes = HashMap::new();
    let mut methods = HashSet::new();
    let mut operations = Vec::new();
    let mut labels = false;
    let mut headers = false;
    // Reqwest references the selected serde models. Standalone constructors
    // define all their input types in the bindings module.
    let selected = models.then(|| v.models.iter().map(String::as_str).collect::<HashSet<_>>());
    for id in v.operations {
        let op = programs
            .operation(v.service, id)
            .ok_or_else(|| format!("missing checked operation {id}"))?;
        if models && op.response.payload().is_none() {
            continue;
        }
        // A custom deck can either replace or append a bundled page.
        // Require the GET contract whenever we actually use its constructors.
        smithplates_http_core::http_validate::rust_get(op, models)?;
        let get = operation(v, op).map_err(|e| format!("{id}: {e}"))?;
        if !methods.insert(get.method.clone()) {
            return Err(format!("{id}: duplicate Rust operation '{}'", get.method));
        }
        labels |= get.segments.iter().any(|part| part.literal.is_none());
        headers |= !get.headers.is_empty();
        if let Some(class) = &get.input
            && selected
                .as_ref()
                .is_none_or(|ids| ids.contains(op.request.id))
        {
            match classes.insert(class.clone(), op.request.id) {
                Some(other) if other != op.request.id => {
                    return Err(format!("{id}: duplicate Rust input name '{class}'"));
                }
                Some(_) => {}
                None => inputs.push(input(v, op, class)?),
            }
        }
        operations.push(get);
    }
    Ok(Requests {
        rust: Rust,
        inputs,
        operations,
        models,
        labels,
        headers,
    })
}

fn input(v: &View<'_>, op: &Operation<'_>, class: &str) -> Result<Input, String> {
    if !identifier(class)
        || matches!(
            class,
            "Request"
                | "BindingError"
                | "Payload"
                | "Self_"
                | "String"
                | "Option"
                | "Result"
                | "Vec"
                | "Some"
                | "None"
                | "Ok"
                | "Err"
        )
    {
        return Err(format!(
            "{}: invalid or reserved Rust input name '{class}'",
            op.request.id
        ));
    }
    let mut names = HashSet::new();
    let mut fields = Vec::new();
    for member in &op.request.members {
        let name = v.strategy.member(member.key);
        if !identifier(&name) || !names.insert(name.clone()) {
            return Err(format!(
                "{}: invalid or duplicate Rust member '{name}'",
                op.request.id
            ));
        }
        fields.push(Field {
            name,
            required: member.required,
        });
    }
    Ok(Input {
        name: class.to_owned(),
        fields,
    })
}

fn operation<'a>(v: &View<'_>, op: &Operation<'a>) -> Result<Get<'a>, String> {
    let body = op.response.payload().ok_or("expected a response payload")?;
    for id in [op.service, op.id, op.request.id, op.response.id] {
        check_traits(v.shape(id))?;
    }
    check_member(v, body)?;
    let method = v.strategy.function(name(op.id));
    if !identifier(&method) || matches!(method.as_str(), "new" | "execute") {
        return Err(format!("invalid or reserved Rust operation '{method}'"));
    }
    let mut headers = Vec::new();
    let mut labels = Vec::new();
    for member in op.request.ordered() {
        check_member(v, member)?;
        match member.binding {
            Binding::Label { greedy, .. } => {
                labels.push((v.strategy.member(member.key), greedy));
            }
            Binding::Header => {
                let default = member.default.and_then(Value::as_str);
                check_header(member.wire, default)?;
                headers.push(Header {
                    name: member.wire,
                    field: Some(v.strategy.member(member.key)),
                    required: member.required,
                    default,
                });
            }
            _ => {
                return Err(format!(
                    "'{}': expected a required string label or a string header",
                    member.key
                ));
            }
        }
    }
    if let Some((name, value)) = op.request.static_header {
        check_header(name, Some(value))?;
        headers.push(Header {
            name,
            field: None,
            required: false,
            default: Some(value),
        });
    }
    let mut segments = Vec::new();
    let mut labels = labels.into_iter();
    for part in op.uri[1..].split('/') {
        if part.starts_with('{') {
            let (field, greedy) = labels.next().ok_or("missing label binding")?;
            segments.push(Segment {
                literal: None,
                field,
                greedy,
            });
        } else {
            if matches!(part, "." | "..")
                || !part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-._~!$&'()*+,;=:@".contains(&b))
            {
                return Err("unsupported URI literal, query or percent escape".into());
            }
            segments.push(Segment {
                literal: Some(part),
                field: String::new(),
                greedy: false,
            });
        }
    }
    Ok(Get {
        id: op.id,
        method,
        input: (op.request.id != "smithy.api#Unit").then(|| v.strategy.class(name(op.request.id))),
        empty: op.request.members.is_empty(),
        segments,
        headers,
        status: op.status.into(),
        output: v.strategy.member(body.key),
        blob: op.response.blob(),
    })
}

fn check_header(name: &str, value: Option<&str>) -> Result<(), String> {
    if name.is_empty()
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
        || [
            "Host",
            "Content-Length",
            "Transfer-Encoding",
            "Connection",
            "Upgrade",
            "Trailer",
            "TE",
        ]
        .iter()
        .any(|key| name.eq_ignore_ascii_case(key))
    {
        return Err(format!("invalid or transport-controlled header '{name}'"));
    }
    if value.is_some_and(|s| !s.bytes().all(|b| (32..=126).contains(&b))) {
        return Err(format!("invalid value for header '{name}'"));
    }
    Ok(())
}

fn check_member(v: &View<'_>, member: &Member<'_>) -> Result<(), String> {
    check_traits(member.field)?;
    check_traits(v.shape(member.target))
}

fn check_traits(shape: &Value) -> Result<(), String> {
    for key in shape["traits"]
        .as_object()
        .into_iter()
        .flat_map(|t| t.keys())
    {
        if matches!(
            key.as_str(),
            "smithy.api#httpQueryParams"
                | "smithy.api#httpPrefixHeaders"
                | "smithy.api#httpResponseCode"
                | "smithy.api#httpChecksumRequired"
                | "smithy.api#streaming"
                | "smithy.api#mediaType"
                | "smithy.api#length"
                | "smithy.api#range"
                | "smithy.api#pattern"
                | "smithy.api#sparse"
                | "smithy.api#timestampFormat"
                | "smithy.api#uniqueItems"
                | "smithy.api#enum"
                | "smithplates.codegen.http#multipartFile"
                | "smithplates.codegen.http#jsonRoot"
        ) {
            return Err(format!("unsupported @{key} in request bindings"));
        }
    }
    Ok(())
}
