use std::{io, path::Path, process::{Command, Output}};

/// Construction-only informational queries. No source, output path, or arbitrary
/// compiler arguments can cross this boundary.
pub enum NativeQuery {
    Identity,
    HostCfg,
    WasmCfg,
}

pub fn query(helper: &Path, query: NativeQuery) -> io::Result<Output> {
    let mut command = Command::new(helper);
    match query {
        NativeQuery::Identity => { command.arg("--lustr-runtime-identity"); }
        NativeQuery::HostCfg => { command.arg("--lustr-print-cfg"); }
        NativeQuery::WasmCfg => { command.args(["--lustr-print-cfg", "--target", "wasm32-unknown-unknown"]); }
    }
    // Cargo's admission wrapper belongs to SDK compilation, not these native
    // informational requests. Leave the parent environment and every actual
    // compiler invocation unchanged. Product helpers still reject delegation.
    command.env_remove("RUSTC_WRAPPER").env_remove("RUSTC_WORKSPACE_WRAPPER").output()
}
