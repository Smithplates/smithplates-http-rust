//! Blocking HTTP transport for generated Rust clients.
//!
//! The generated runtime uses ureq 3.5.1 with only the `rustls` feature.
//! It sends bodyless GET requests from `bindings.rs` and returns bounded
//! bytes for the operation wrapper to decode as a JSON document or blob.

/// Verbatim source for the generated `runtime.rs` module.
pub const RUNTIME: &str = include_str!("runtime.rs");
