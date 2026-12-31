//! Bundled async reqwest client and its flat serde models.
use askama::Template;
use serde_json::Value;
use smithplates_http_core::{View, expose, external::Programs, http_validate, model, name};
use std::collections::{HashMap, HashSet};

mod capabilities;
mod client;
#[cfg(test)]
mod tests;

const PROBLEM: &str = "smithplates.codegen.http#httpProblem";
const UNIT: &str = "smithy.api#Unit";

/// Check ASCII identifier syntax after the naming strategy remaps Rust keywords.
pub fn identifier(value: &str) -> bool {
    value != "_"
        && value.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// Operations using the shared request constructors, keyed by absolute ID.
#[derive(Default)]
pub struct Prepared {
    pub bindings: Option<String>,
    pub payloads: HashMap<String, Payload>,
}

/// Single required output field populated from the response body.
pub struct Payload {
    pub field: String,
    pub blob: bool,
}

expose!(Payload { field, blob });

/// Check the selected models and operations without loading any template pages.
pub fn validate(v: &View<'_>, programs: &Programs<'_>, prepared: &Prepared) -> Result<(), String> {
    checked_client(v, programs, prepared).map(drop)
}

/// Render the selected async client or its flat serde models.
pub fn render(
    v: &View<'_>,
    programs: &mut Programs<'_>,
    prepared: &Prepared,
) -> Result<String, String> {
    let client = checked_client(v, programs, prepared)?;
    if client.uses_auth() {
        programs.protect_http();
    }
    match v.template {
        "client.ssp" => programs.page(v, "reqwest/client.rs.askama", &client),
        "models/models.ssp" => programs.page(v, "reqwest/models.rs.askama", &models(v)?),
        template => Err(format!("unsupported template '{template}'")),
    }
}

fn checked_client<'a>(
    v: &'a View<'_>,
    programs: &Programs<'a>,
    prepared: &'a Prepared,
) -> Result<client::Client<'a>, String> {
    // Both decks must reject an unsupported service, regardless of planning order.
    capabilities::validate(v, programs, prepared)?;
    // A host can select the shared models deck without running the HTTP planner.
    // Resolve auth locally, but escalate protection on the host's page cache.
    let local;
    let checked =
        if v.template == "models/models.ssp" && !programs.operations.contains_key(v.service) {
            local = service_contract(v)?;
            &local
        } else {
            programs
        };
    client::build(v, checked, prepared)
}

// Resolve the wire contract independently of any HTTP output selectors.
fn service_contract<'a>(v: &View<'a>) -> Result<Programs<'a>, String> {
    let plan = http_validate::plan(
        v.model,
        v.service,
        v.operations,
        "rust",
        &Value::Null,
        v.root,
        |_| None,
    )?;
    let mut programs = Programs::new(plan.protected);
    programs.operations.insert(
        v.service,
        plan.operations.into_iter().map(|op| (op.id, op)).collect(),
    );
    Ok(programs)
}

fn members(shape: &Value) -> impl Iterator<Item = (&str, &Value)> {
    shape["members"]
        .as_object()
        .into_iter()
        .flatten()
        .map(|(k, m)| (k.as_str(), m))
}

fn has(shape: &Value, id: &str) -> bool {
    shape["traits"].get(id).is_some()
}

fn wire<'a>(key: &'a str, member: &'a Value) -> &'a str {
    member["traits"]["smithy.api#jsonName"]
        .as_str()
        .unwrap_or(key)
}

fn target(reference: &Value) -> Result<&str, String> {
    reference["target"]
        .as_str()
        .ok_or_else(|| "missing Smithy target".into())
}

fn errors(shape: &Value) -> impl Iterator<Item = &Value> {
    shape["errors"].as_array().into_iter().flatten()
}

/// Rust string literal formatter for typed and checked pages.
pub struct Rust;

crate::expose!(Rust {} methods { quote });

impl Rust {
    pub fn quote(&self, value: &str) -> String {
        let mut literal = String::from("\"");
        for c in value.chars() {
            match c {
                '"' => literal.push_str("\\\""),
                '\\' => literal.push_str("\\\\"),
                '\n' => literal.push_str("\\n"),
                '\r' => literal.push_str("\\r"),
                '\t' => literal.push_str("\\t"),
                c if c.is_control() => literal.extend(c.escape_unicode()),
                c => literal.push(c),
            }
        }
        literal.push('"');
        literal
    }
}

#[derive(Template)]
#[template(path = "reqwest/models.rs.askama", escape = "none")]
struct Models<'a> {
    rust: Rust,
    models: Vec<Model<'a>>,
}

struct Model<'a> {
    name: String,
    structure: bool,
    problem: bool,
    fields: Vec<Field<'a>>,
}

struct Field<'a> {
    name: String,
    wire: &'a str,
    optional: bool,
    ty: Option<String>,
}

crate::expose!(Models<'_> { rust, models });
crate::expose!(Model<'_> { name, structure, problem, fields });
crate::expose!(Field<'_> { name, wire, optional, ty });

fn models<'a>(v: &'a View<'_>) -> Result<Models<'a>, String> {
    let error_ids = std::iter::once(v.service)
        .chain(v.operations.iter().map(String::as_str))
        .flat_map(|id| errors(v.shape(id)))
        .map(target)
        .collect::<Result<HashSet<_>, _>>()?;
    let mut models = Vec::new();
    for id in v.models {
        let shape = v.shape(id);
        let structure = shape["type"] == "structure";
        let enumeration = shape["type"] == "enum";
        let mut entries: Vec<_> = members(shape).collect();
        if enumeration {
            entries.sort_by_key(|(key, _)| *key);
        }
        let mut fields = Vec::new();
        for (key, member) in entries {
            let optional = structure && !has(member, "smithy.api#required");
            let (wire, ty) = if enumeration {
                (
                    member["traits"]["smithy.api#enumValue"]
                        .as_str()
                        .unwrap_or(key),
                    None,
                )
            } else {
                let id = target(member)?;
                // The neutral type resolver treats Unit-valued data members as strings.
                let id = if id == UNIT { "smithy.api#String" } else { id };
                (
                    wire(key, member),
                    Some(v.strategy.render_type(v.model, id, optional)),
                )
            };
            fields.push(Field {
                name: if structure {
                    v.strategy.member(key)
                } else {
                    v.strategy.class(key)
                },
                wire,
                optional,
                ty,
            });
        }
        models.push(Model {
            name: v.strategy.class(name(id)),
            structure,
            problem: error_ids.contains(id.as_str()) && has(shape, PROBLEM),
            fields,
        });
    }
    Ok(Models { rust: Rust, models })
}
