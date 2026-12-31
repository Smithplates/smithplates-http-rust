#!/usr/bin/env bash
# Compile the freshly generated modules with the dependencies of each consumer.
set -euo pipefail
cd "$(dirname "$0")/.."
export CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0
export CARGO_TARGET_DIR="$PWD/target"
cargo +1.101.0 build --locked -j 2 --bin smithplates-http-rust
generate() {
    target/debug/smithplates-http-rust --settings "tests/fixtures/$1.json" \
        --output "target/clients/$2" < "tests/fixtures/$3.json"
}
rm -rf target/clients
generate reqwest catalog catalog
generate async async files
generate async mixed mixed
generate sync sync files
generate bindings bindings files
cmp target/clients/{bindings,sync}/src/files/bindings.rs
(cd target/clients/catalog/src/generated/example && sha256sum --check -) < tests/fixtures/catalog.sha256

deps=$(cargo +1.101.0 tree --locked --manifest-path tests/sync/Cargo.toml --prefix none --edges normal,build)
if grep -E '^(reqwest|tokio) ' <<< "$deps"; then
    echo "Unexpected async dependency in sync client" >&2
    exit 1
fi
for client in reqwest sync; do
    manifest="tests/$client/Cargo.toml"
    cargo +1.101.0 clippy --manifest-path "$manifest" --all-targets --locked -j 2 -- -D warnings
    # Limit contention during the catalog suite's short cancellation deadline.
    cargo +1.101.0 test --manifest-path "$manifest" --locked -j 2 -- --test-threads=2
done
