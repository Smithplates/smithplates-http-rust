use super::{Payload, Prepared, Rust, UNIT, identifier, target};
use crate::{View, name};
use askama::Template;
use smithplates_http_core::{
    external::Programs,
    http_validate::{self as http, Binding as Place},
};
use std::collections::HashSet;

#[derive(Template)]
#[template(path = "reqwest/client.rs.askama", escape = "none")]
pub(super) struct Client<'a> {
    rust: Rust,
    service: &'a str,
    version: &'a str,
    operations: Vec<Operation<'a>>,
    bindings: Option<&'a str>,
}

impl Client<'_> {
    pub(super) fn uses_auth(&self) -> bool {
        self.operations.iter().any(|op| !op.auth.is_empty())
    }
}

struct Operation<'a> {
    id: &'a str,
    method: String,
    error: String,
    verb: &'a str,
    path: &'a str,
    input: Option<String>,
    request: Request<'a>,
    auth: Vec<Scheme<'a>>,
    requires_auth: bool,
    success: Response<'a>,
    errors: Vec<Response<'a>>,
    payload: Option<&'a Payload>,
}

#[derive(Default)]
struct Request<'a> {
    bindings: Vec<Binding<'a>>,
    static_headers: Vec<(&'a str, &'a str)>,
    document: bool,
    nested: Option<Nested<'a>>,
}

struct Nested<'a> {
    key: &'a str,
    required: bool,
}

struct Binding<'a> {
    kind: &'a str,
    key: &'a str,
    name: &'a str,
}

struct Scheme<'a> {
    id: &'a str,
    location: &'a str,
    name: &'a str,
    prefix: Option<&'a str>,
}

struct Response<'a> {
    status: u64,
    model: String,
    headers: Vec<Binding<'a>>,
    static_headers: Vec<(&'a str, &'a str)>,
    allow_empty: bool,
}

crate::expose!(Client<'_> { rust, service, version, operations, bindings });
crate::expose!(Operation<'_> {
    id, method, error, verb, path, input, request, auth, requires_auth, success, errors, payload
});
crate::expose!(Request<'_> { bindings, static_headers, document, nested });
crate::expose!(Nested<'_> { key, required });
crate::expose!(Binding<'_> { kind, key, name });
crate::expose!(Scheme<'_> { id, location, name, prefix });
crate::expose!(Response<'_> { status, model, headers, static_headers, allow_empty });

pub(super) fn build<'a>(
    v: &'a View<'_>,
    programs: &Programs<'a>,
    prepared: &'a Prepared,
) -> Result<Client<'a>, String> {
    let service = v.shape(v.service);
    let version = service["version"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or("missing HTTP service version")?;
    let mut methods = HashSet::new();
    let mut error_names = HashSet::new();
    let mut operations = Vec::new();
    for id in v.operations {
        let payload = prepared.payloads.get(id);
        let method = v.strategy.function(name(id));
        let class = v.strategy.class(name(id));
        let error = if class == "Transport" {
            "TransportOperationError".into()
        } else {
            format!("{class}Error")
        };
        if !identifier(&error) {
            return Err(format!("{id}: invalid Rust operation error name '{error}'"));
        }
        if !error_names.insert(error.clone()) {
            return Err(format!(
                "duplicate operation error name '{error}'; rename the operations"
            ));
        }
        if !identifier(&method) {
            return Err(format!("{id}: invalid Rust operation name '{method}'"));
        }
        if !methods.insert(method.clone()) {
            return Err(format!("duplicate operation method '{method}'"));
        }
        if matches!(method.as_str(), "new" | "execute") {
            return Err(format!("reserved operation name '{method}'"));
        }

        let op = programs
            .operation(v.service, id)
            .ok_or_else(|| format!("missing checked operation {id}"))?;
        if op.websocket
            || (payload.is_none() && op.uri.contains("+}"))
            || op.uri.contains(['?', '%'])
        {
            return Err(format!(
                "{id}: WebSockets, greedy labels, URI queries/percent escapes and non-JSON media types are unsupported"
            ));
        }
        if v.shape(id)["traits"]["smithy.api#tags"][0]
            .as_str()
            .is_none_or(str::is_empty)
        {
            return Err(format!(
                "{id}: operation must declare at least one @tags value for route grouping"
            ));
        }
        let input = op.request.id;
        let success = response(v, &op.response, true)?;
        let mut statuses = HashSet::from([op.status]);
        let mut variants = Vec::new();
        for error in op.errors() {
            let code = error.status;
            if !statuses.insert(code) {
                return Err(format!(
                    "{id}: response statuses must uniquely identify a response model (HTTP {code})"
                ));
            }
            variants.push(response(v, error, false)?);
        }
        operations.push(Operation {
            id,
            method,
            error,
            verb: op.method,
            path: op.uri,
            input: (input != UNIT).then(|| v.strategy.class(name(input))),
            request: if payload.is_some() {
                Request::default()
            } else {
                request(v, &op.request)?
            },
            requires_auth: op.auth.authenticated() && !op.auth.optional,
            auth: op
                .auth
                .active
                .iter()
                .map(|s| Scheme {
                    id: s.id,
                    location: s.location,
                    name: s.name,
                    prefix: s.prefix,
                })
                .collect(),
            success,
            errors: variants,
            payload,
        });
    }
    Ok(Client {
        rust: Rust,
        service: v.service,
        version,
        operations,
        bindings: prepared.bindings.as_deref(),
    })
}

fn scalar(kind: &str) -> bool {
    matches!(kind, "string" | "boolean" | "integer" | "long")
}

fn request<'a>(v: &View<'_>, input: &http::Request<'a>) -> Result<Request<'a>, String> {
    let id = input.id;
    let mut bindings = Vec::new();
    let mut document = false;
    let mut nested = None;
    for member in input.ordered() {
        let key = member.key;
        let kind = match member.binding {
            Place::Label { .. } => "Label",
            Place::Header => "Header",
            Place::Query => "Query",
            Place::Other(trait_name) => {
                return Err(format!("{id}${key}: unsupported @{trait_name} binding"));
            }
            Place::Document if !(member.nested && input.members.len() == 1) => {
                document = true;
                continue;
            }
            Place::Document | Place::Payload => {
                if member.kind != "structure" {
                    return Err(format!(
                        "{id}.{key}: expected one @nestedProperties JSON structure"
                    ));
                }
                nested = Some(Nested {
                    key: member.json_name,
                    required: member.binding != Place::Payload || member.required,
                });
                continue;
            }
        };
        let repeated = member.binding == Place::Query
            && member.kind == "list"
            && v.shape(target(&v.shape(member.target)["member"])?)["type"]
                .as_str()
                .is_some_and(scalar);
        if !scalar(member.kind) && !repeated {
            return Err(format!(
                "{id}.{key}: only scalar labels/headers and scalar or repeated scalar queries are supported"
            ));
        }
        bindings.push(Binding {
            kind,
            key: member.json_name,
            name: member.wire,
        });
    }
    Ok(Request {
        bindings,
        document,
        nested,
        static_headers: input.static_header.into_iter().collect(),
    })
}

fn response<'a>(
    v: &View<'_>,
    response: &http::Response<'a>,
    success: bool,
) -> Result<Response<'a>, String> {
    let id = response.id;
    let model = if id == UNIT {
        String::new()
    } else {
        v.strategy.class(name(id))
    };
    if model == "Client" {
        return Err(format!(
            "{id}: error model conflicts with the reserved Client error variant"
        ));
    }
    let mut headers = Vec::new();
    for member in response.headers() {
        if !scalar(member.kind) {
            return Err(format!(
                "{id}.{}: response headers must be string, boolean, integer or long",
                member.key
            ));
        }
        headers.push(Binding {
            key: member.json_name,
            name: member.wire,
            kind: member.kind,
        });
    }
    let allow_empty = success && headers.len() == response.members.len();
    let mut static_headers: Vec<_> = response.static_header.into_iter().collect();
    if response.problem.is_some() && !static_headers.iter().any(|(k, _)| *k == "Content-Type") {
        static_headers.push(("Content-Type", "application/problem+json"));
        static_headers.sort_by_key(|(name, _)| *name);
    }
    Ok(Response {
        status: response.status.into(),
        model,
        headers,
        static_headers,
        allow_empty,
    })
}
