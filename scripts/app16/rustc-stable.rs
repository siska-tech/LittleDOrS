// SPDX-License-Identifier: Apache-2.0
// Runs rustc for cargo (RUSTC_WRAPPER) with crate identities that do not
// depend on the folder of the clone. Cargo hashes the absolute path of a crate
// outside the workspace into `-C metadata`; the compiler orders functions by
// it, so the same source gave another XAP in another folder.
use std::{env, process::Command};

fn main() {
    let mut args = env::args_os().skip(1);
    let rustc = args.next().expect("cargo gives the compiler");
    let args: Vec<_> = args.collect();
    let after = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)?.to_str());
    // A name occurs once per version, target and kind in a build.
    let identity = after("--crate-name").map(|name| {
        let version = env::var("CARGO_PKG_VERSION").unwrap_or_default();
        format!("metadata={name}-{version}-{}-{}", after("--target").unwrap_or("host"), after("--crate-type").unwrap_or(""))
    });
    let args = args.iter().map(|a| match (&identity, a.to_str()) {
        (Some(identity), Some(a)) if a.starts_with("metadata=") => identity.into(),
        _ => a.clone(),
    });
    let status = Command::new(rustc).args(args).status().expect("the compiler runs");
    std::process::exit(status.code().unwrap_or(1));
}
