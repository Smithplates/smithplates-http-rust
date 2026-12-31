//! Smithy HTTP bindings for Rust, with async reqwest and synchronous ureq clients.
use serde_json::Value;
use smithplates_http_core::{self as core_http, Backend, Renderer, View, external::Programs};
use smithplates_http_rust_reqwest as reqwest;
use std::path::Path;

mod bindings;
mod resources {
    include!(concat!(env!("OUT_DIR"), "/assets.rs"));
}

/// Resources and renderer for the in-process HTTP planner.
pub const BACKEND: Backend = Backend {
    language: "rust",
    asset: |key| match key {
        "rust/src/http/client/ureq/runtime.rs" => {
            Some(smithplates_http_rust_ureq::RUNTIME.as_bytes())
        }
        _ => resources::asset(key),
    },
    http_page: resources::http_page,
    renderer: |_| Box::new(Rust),
};

/// Generate a complete in-memory tree from the projected Smithy JSON AST and
/// `{"rust":{"http": ...}}` settings. `root` resolves enabled template directories.
pub fn generate(
    model: &Value,
    settings: &Value,
    root: &Path,
) -> Result<core_http::Generation, core_http::Diagnostic> {
    core_http::generate(BACKEND, model, settings, root)
}

struct Rust;

impl Renderer for Rust {
    fn uses_model_group(&self, template: &str) -> bool {
        template == "models/models.ssp"
    }

    fn client_variant(&self, template: &str, variant: &str) -> Option<&'static str> {
        match (template, variant) {
            ("bindings.ssp" | "ureq/client.ssp", "ureq.sync") => Some("ureq.sync"),
            ("bindings.ssp" | "ureq/client.ssp", "bindings") => Some("bindings"),
            _ => None,
        }
    }

    fn validate(&self, v: &View<'_>, programs: &Programs<'_>) -> Result<(), String> {
        let get_only = matches!(v.variant, "bindings" | "ureq.sync");
        bindings::validate(v, programs, !get_only).map_err(|e| {
            // Preserve the diagnostic of the first bundled page that checks this service.
            let targets = core_http::model::selector(v.output, "targets");
            let artifact = if get_only {
                "rust.http.bindings"
            } else if targets.contains("models") && !targets.contains("client") {
                "rust.http.models"
            } else {
                "rust.http.client"
            };
            format!("{artifact} ({}): bundled Rust client: {e}", v.service)
        })
    }

    fn render(&mut self, v: &View<'_>, programs: &mut Programs<'_>) -> Result<String, String> {
        match (v.template, v.variant) {
            // A shared models page can inherit the host's SQL dialect as its variant.
            ("models/models.ssp", _) if !programs.operations.contains_key(v.service) => {
                reqwest::render(v, programs, &reqwest::Prepared::default())
            }
            ("models/models.ssp", _) | (_, "reqwest") => bindings::prepare(v, programs)
                .and_then(|prepared| reqwest::render(v, programs, &prepared)),
            (_, "bindings" | "ureq.sync") => bindings::render(v, programs),
            (_, other) => Err(format!("unsupported Rust client variant '{other}'")),
        }
        .map_err(|e| format!("bundled Rust client: {e}"))
    }
}
