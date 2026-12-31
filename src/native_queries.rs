//! Read-only Rust-compatible discovery for the current native package.
//!
//! This is deliberately smaller than rustc's query surface. It reports native
//! host capabilities. Foreign information describes the declared Rust target
//! specification, independent of code generation or installed target libraries.
use std::{ffi::OsString, io::Read, path::{Path, PathBuf}, process::Command};

pub fn driver_disabled() -> bool {
    std::env::var_os("LUSTR_DENY_RUST_DRIVER").is_some_and(|value| value == "1")
}

pub fn host_proc_macro_compiler(bin: &Path, host: &str) -> Option<PathBuf> {
    if host != "x86_64-unknown-linux-gnu" {
        return None;
    }
    let compiler = bin.parent()?.join("libexec/lustr-host-proc-macro/bin/lustr-rustc-host-proc-macro");
    compiler.is_file().then_some(compiler)
}

fn information_query(args: &[OsString]) -> bool {
    args.iter().any(|arg| arg == "--print" || arg.to_str().is_some_and(|s| s.starts_with("--print=")))
}

const WASM: &str = "wasm32-unknown-unknown";
const TARGET_LIST: &str = include_str!("../upstream/rust-target-list.txt");

fn native_print(kind: &str) -> bool {
    matches!(kind, "file-names" | "sysroot" | "split-debuginfo" | "crate-name" | "cfg" | "target-list")
}

pub fn needs_rust_query(args: &[OsString], host: &str) -> bool {
    if !information_query(args) {
        return false;
    }
    args.iter().enumerate().any(|(i, arg)| {
        let Some(flag) = arg.to_str().and_then(|s| s.strip_prefix("-Z")) else { return false };
        let option = if flag.is_empty() { args.get(i + 1).and_then(|s| s.to_str()) } else { Some(flag) };
        option != Some("checksum-hash-algorithm=blake3") || std::env::var_os("RUSTC_BOOTSTRAP").is_some_and(|v| v == "-1")
    }) || args.windows(2).any(|pair| {
        pair[0] == "--target" && pair[1] != host && pair[1] != WASM
            || pair[0] == "--print" && pair[1].to_str().is_none_or(|kind| !native_print(kind))
            || matches!(pair[0].to_str(), Some("-C" | "--codegen"))
                && pair[1].to_str().is_none_or(|option| discovery_codegen_option(option).is_err())
    }) || args.iter().filter_map(|arg| arg.to_str()).any(|arg| {
        arg.strip_prefix("--target=").is_some_and(|target| target != host && target != WASM)
            || arg.strip_prefix("--print=").is_some_and(|kind| !native_print(kind))
            || arg.strip_prefix("-C").filter(|option| !option.is_empty())
                .or_else(|| arg.strip_prefix("--codegen="))
                .is_some_and(|option| discovery_codegen_option(option).is_err())
    })
}

pub fn answer(args: &[OsString], bin: &Path, host: &str) -> Option<Result<(), String>> {
    if args == ["-vV"] || args == ["--version", "--verbose"] {
        println!("lustr {}", env!("CARGO_PKG_VERSION"));
        println!("binary: lustr\ncommit-hash: unknown\ncommit-date: unknown");
        println!("host: {host}\nrelease: {}", env!("LUSTR_DECLARED_RUST_RELEASE"));
        println!("lustr-native-build: {}", env!("LUST_BUILD_HASH"));
        println!("lustr-declared-rust-source: {}", env!("LUSTR_CORE_SOURCE"));
        println!("lustr-support: partial-native; Rust release names the declared semantics, not full coverage");
        return Some(Ok(()));
    }
    if !information_query(args) {
        return None;
    }
    Some(query(args, bin, host))
}

fn discovery_codegen_option(option: &str) -> Result<(), String> {
    // These options affect emission and linking. None of the queries below
    // computes an artifact, its linker arguments, or its relocation policy.
    // Rust's target cfg describes the target's default relocation model.
    match option.split_once('=') {
        Some(("target-feature" | "target_feature", _)) => Ok(()),
        Some(("link-arg" | "link_arg", _)) => Ok(()),
        Some(("relocation-model" | "relocation_model", "default" | "static" | "pic" | "pie"
            | "dynamic-no-pic" | "ropi" | "rwpi" | "ropi-rwpi")) => Ok(()),
        _ => Err(format!("the native information query does not represent codegen option {option:?}")),
    }
}

fn query(args: &[OsString], bin: &Path, host: &str) -> Result<(), String> {
    let args = args.iter().map(|arg| arg.to_str().ok_or("query arguments must be UTF-8")).collect::<Result<Vec<_>, _>>()?;
    let mut prints = Vec::new();
    let mut crate_types = Vec::new();
    let mut name = None;
    let mut target = None;
    let mut stdin = false;
    let mut cfg_options = Vec::new();
    let mut features = Vec::new();
    let mut codegen = |option: &str| {
        discovery_codegen_option(option)?;
        if let Some(("target-feature" | "target_feature", spec)) = option.split_once('=') {
            features.push(spec.to_owned());
        }
        Ok::<(), String>(())
    };
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        let mut value = |flag: &str| args.next().ok_or_else(|| format!("missing value for {flag}"));
        match arg {
            "-" if !stdin => stdin = true,
            "--print" => prints.push(value(arg)?),
            "--crate-type" => crate_types.extend(value(arg)?.split(',')),
            "--crate-name" if name.is_none() => name = Some(value(arg)?),
            "--target" if target.is_none() => target = Some(value(arg)?),
            "--cfg" | "--check-cfg" => cfg_options.extend([arg, value(arg)?]),
            "-C" | "--codegen" => codegen(value(arg)?)?,
            // Checksum selection only affects emitted dep-info.
            "-Zchecksum-hash-algorithm=blake3" => {}
            "-Z" if value(arg)? == "checksum-hash-algorithm=blake3" => {}
            // Cargo's target discovery sets this diagnostic level.
            "-Wwarnings" => {}
            arg if arg.starts_with("--print=") => prints.push(&arg[8..]),
            arg if arg.starts_with("--crate-type=") => crate_types.extend(arg[13..].split(',')),
            arg if arg.starts_with("--crate-name=") && name.is_none() => name = Some(&arg[13..]),
            arg if arg.starts_with("--target=") && target.is_none() => target = Some(&arg[9..]),
            arg if arg.starts_with("--cfg=") => cfg_options.extend(["--cfg", &arg[6..]]),
            arg if arg.starts_with("--check-cfg=") => cfg_options.extend(["--check-cfg", &arg[12..]]),
            arg if arg.starts_with("-C") => codegen(&arg[2..])?,
            arg if arg.starts_with("--codegen=") => codegen(&arg[10..])?,
            _ => return Err(format!("the native information query does not represent argument {arg:?}")),
        }
    }
    if target.is_some_and(|target| target != host && target != WASM) {
        return Err("the requested target has no native information row".into());
    }
    let wasm = target == Some(WASM);
    if !features.is_empty() && (wasm || host != "x86_64-unknown-linux-gnu") {
        return Err("target features are not integrated for this target".into());
    }
    let features = lustr_compiler::host_target_features(features.iter().map(String::as_str))
        .ok_or("unsupported native target features")?;
    if name.is_none() && (prints.contains(&"file-names") || prints.contains(&"crate-name")) {
        return Err("source-dependent artifact/name discovery requires an explicit crate name".into());
    }
    if stdin {
        let mut byte = [0];
        if std::io::stdin().read(&mut byte).map_err(|error| format!("cannot inspect query input: {error}"))? != 0 {
            return Err("source-dependent information queries are not integrated; Cargo discovery requires empty input".into());
        }
    }
    let name = name.unwrap_or("rust_out");
    if name.is_empty() || !name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_') {
        return Err("the native information query needs an ordinary crate name".into());
    }
    if crate_types.is_empty() {
        crate_types.push("bin");
    }
    for kind in &crate_types {
        if !matches!(*kind, "bin" | "rlib" | "dylib" | "cdylib" | "staticlib" | "proc-macro" | "lib") {
            return Err(format!("unknown crate type {kind:?}"));
        }
    }
    for print in &prints {
        if !native_print(print) {
            return Err(format!("native information query {print:?} is not integrated"));
        }
    }
    // Resolve fallible inputs before output. The native compiler owns cfg;
    // the entry does not copy SDK target tables or execute an SDK compiler.
    let defaults = if wasm {
        include_str!(concat!(env!("OUT_DIR"), "/native-wasm-cfg.txt"))
    } else {
        include_str!(concat!(env!("OUT_DIR"), "/native-host-cfg.txt"))
    };
    let cfg = if cfg_options.is_empty() {
        std::borrow::Cow::Borrowed(defaults)
    } else {
        let output = Command::new(bin.join("lust-core"))
            .arg("--lustr-print-cfg")
            .args(if wasm { &["--target", WASM][..] } else { &[] })
            .args(cfg_options)
            .output()
            .map_err(|error| format!("cannot query native target facts: {error}"))?;
        if !output.status.success() {
            return Err(format!("native target query failed: {}", String::from_utf8_lossy(&output.stderr).trim_end()));
        }
        let facts = String::from_utf8(output.stdout).map_err(|_| "native target facts are not UTF-8")?;
        // Custom cfg adds facts to the sorted default set. A truncated answer
        // or a helper returning the host row for another target is unusable.
        let mut lines = facts.lines();
        if !facts.ends_with('\n') || !defaults.lines().all(|fact| lines.any(|line| line == fact)) {
            return Err("incomplete native target facts".into());
        }
        std::borrow::Cow::Owned(facts)
    };
    let cfg = if features.is_empty() {
        cfg
    } else {
        let mut facts = cfg.lines().map(str::to_owned).collect::<std::collections::BTreeSet<_>>();
        facts.extend(features.iter().map(|name| format!("target_feature={name:?}")));
        std::borrow::Cow::Owned(facts.into_iter().map(|line| line + "\n").collect())
    };
    // Cargo adds the reported target library directory to the loader search
    // path for its programs and tests. It must include the Rust component's
    // matching shared runtime when that component is installed.
    let rust_driver = host_proc_macro_compiler(bin, host).filter(|_| !driver_disabled());
    let sysroot = rust_driver.as_deref().and_then(Path::parent).and_then(Path::parent)
        .or_else(|| bin.parent()).and_then(Path::to_str).ok_or("compiler sysroot is not UTF-8")?;
    for print in prints {
        match print {
            "file-names" => {
                for kind in &crate_types {
                    if wasm {
                        match *kind {
                            "bin" | "cdylib" => println!("{name}.wasm"),
                            "rlib" | "lib" => println!("lib{name}.rlib"),
                            "staticlib" => println!("lib{name}.a"),
                            _ => eprintln!("warning: dropping unsupported crate type `{kind}` for target `{WASM}`"),
                        }
                    } else if *kind == "bin" {
                        println!("{name}");
                    } else if matches!(*kind,"lib"|"rlib") && lustr_compiler::public_library_host_supported()
                        && host == "x86_64-unknown-linux-gnu"
                        && bin.parent().is_some_and(|root|root.join("lib/lustr-metadata/sdk-receipt.json").is_file()) {
                        println!("lib{name}.rlib");
                    } else if matches!(*kind, "proc-macro" | "cdylib" | "dylib")
                        && rust_driver.is_some()
                    {
                        println!("lib{name}.so");
                    } else if *kind == "staticlib" && (rust_driver.is_some()
                        || (host == "x86_64-unknown-linux-gnu" && lustr_compiler::public_library_host_supported()
                            && bin.parent().is_some_and(|root| root.join("lib/lustr-metadata/sdk-receipt.json").is_file()))) {
                        println!("lib{name}.a");
                    } else {
                        // Cargo's pinned target_info parser skips a type with
                        // this warning without consuming a filename for it.
                        eprintln!("warning: unsupported crate type `{kind}` for the current native Lustr package");
                    }
                }
            }
            "sysroot" => println!("{sysroot}"),
            "target-list" => print!("{TARGET_LIST}"),
            "split-debuginfo" => println!("off"),
            "crate-name" => println!("{name}"),
            "cfg" => print!("{cfg}"),
            _ => unreachable!(),
        }
    }
    Ok(())
}
