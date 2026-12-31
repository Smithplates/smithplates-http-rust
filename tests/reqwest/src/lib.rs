// Boxing the large NotFound model would change the generated error variants.
#[cfg_attr(target_pointer_width = "64", expect(clippy::result_large_err))]
#[path = "../../../target/clients/catalog/src/generated/example/mod.rs"]
pub mod generated;

#[path = "../../../target/clients/async/src/files/mod.rs"]
pub mod files;

#[path = "../../../target/clients/mixed/src/files/mod.rs"]
pub mod inventory;
