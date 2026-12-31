fn main() -> std::process::ExitCode {
    smithplates_http_core::cli::run(smithplates_http_rust::BACKEND, env!("CARGO_PKG_VERSION"))
}
