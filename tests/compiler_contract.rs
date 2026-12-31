//! Current public compiler controls. Historical full-compiler fallback and
//! diagnostic-retry expectations remain only in their original Git history.
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

#[path = "../compiler/native/src/protocol.rs"]
#[allow(dead_code)]
mod transport_protocol;

#[cfg(unix)]
#[path = "support/opaque_temp_entry.rs"]
mod opaque_temp_entry;

struct Fixture {
    root: PathBuf,
    package: PathBuf,
}

#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn rustc_reads_line_based_argument_files_before_handling_requests() {
    let f = Fixture::new("rustc-argument-files");
    f.source("dir with spaces/main.rs", "fn main() { println!(\"{}\", 42); }\n");
    let request = |name: &str, output: &str| {
        f.source(name, &format!("--edition=2024\r\ndir with spaces/main.rs\r\n-o\r\n{output}\r\n"));
        format!("@{name}")
    };
    let native = request("native args", "dir with spaces/native");
    let original = request("original args", "dir with spaces/original");
    f.succeeds("native-build", f.command("rustc").arg(native));
    let oracle = std::env::var_os("LUSTR_TEST_ORACLE").expect("independent LUSTR_TEST_ORACLE");
    let original_command = || {
        let mut command = Command::new(&oracle);
        command.current_dir(&f.root).env_remove("LD_LIBRARY_PATH");
        command
    };
    f.succeeds("original-build", original_command().arg(original));
    for binary in ["native", "original"] {
        let out = f.succeeds(binary, &mut Command::new(f.root.join("dir with spaces").join(binary)));
        assert_eq!(out.stdout, b"42\n");
    }

    f.source("query", "-vV\n");
    let query = f.succeeds("query", f.command("rustc").arg("@query"));
    assert_eq!(query.stdout, f.succeeds("direct-query", f.command("rustc").arg("-vV")).stdout);
    std::fs::write(f.root.join("bad encoding"), [0xff]).unwrap();
    let failures = ["@not present", "@bad encoding"];
    for (label, mut command) in [("native-bad-argfiles", f.command("rustc")), ("original-bad-argfiles", original_command())] {
        let failure = f.invoke(label, command.args(failures));
        assert_eq!(failure.status.code(), Some(1));
        let message = String::from_utf8_lossy(&failure.stderr);
        assert!(message.contains("not present"));
        assert!(message.contains("UTF-8 error in bad encoding"));
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn rustc_preserves_an_explicit_host_target_and_uncolored_diagnostics() {
    let f = Fixture::new("rustc-host-options");
    let source = f.source("main.rs", "fn main() { println!(\"{}\", cfg!(target_arch = \"x86_64\") && cfg!(target_os = \"linux\")); }\n");
    let oracle = std::env::var_os("LUSTR_TEST_ORACLE").expect("independent LUSTR_TEST_ORACLE");
    let original = || {
        let mut command = Command::new(&oracle);
        command.current_dir(&f.root).env_remove("LD_LIBRARY_PATH");
        command
    };
    let options = ["--edition=2024", "--target", "x86_64-unknown-linux-gnu", "--color", "never"];
    for (name, mut command) in [("native", f.command("rustc")), ("original", original())] {
        let output = f.root.join(name);
        f.succeeds(&format!("{name}-build"), command.args(options).arg(&source).arg("-o").arg(&output));
        assert_eq!(f.succeeds(name, &mut Command::new(output)).stdout, b"true\n");
    }
    f.source("main.rs", "fn main() { let _value: u32 = \"invalid\"; }\n");
    for (name, mut command) in [("native", f.command("rustc")), ("original", original())] {
        let output = f.root.join(format!("{name}-invalid"));
        let response = f.invoke(&format!("{name}-invalid"), command.args(options).arg(&source).arg("-o").arg(&output));
        assert_eq!(response.status.code(), Some(1));
        assert!(!response.stderr.contains(&27), "unexpected escape sequence");
        assert!(!output.exists());
    }
}

#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn rustc_compiles_anonymous_stdin_with_its_original_source_behavior() {
    use std::process::Stdio;

    let f = Fixture::new("rustc-stdin");
    let text = f.source("present.txt", "actual input\n");
    f.source("side.rs", "pub fn number() -> u32 { 42 }\n");
    let source = f.source("stdin.txt", r#"
mod side;
fn main() {
    println!("{}:{}:{}", file!(), module_path!(), side::number());
    print!("{}", include_str!(env!("LUSTR_STDIN_TEST_INCLUDE")));
}
"#);
    let oracle = std::env::var_os("LUSTR_TEST_ORACLE").expect("independent LUSTR_TEST_ORACLE");
    let original = || {
        let mut command = Command::new(&oracle);
        command.current_dir(&f.root).env_remove("LD_LIBRARY_PATH");
        command
    };
    let input = |command: &mut Command, output: &Path| {
        command.args(["--edition=2024", "-"]).arg("-o").arg(output)
            .env("LUSTR_STDIN_TEST_INCLUDE", &text).stdin(Stdio::from(std::fs::File::open(&source).unwrap()));
    };
    for (name, mut command) in [("native", f.command("rustc")), ("original", original())] {
        let output = f.root.join(name);
        input(&mut command, &output);
        f.succeeds(&format!("{name}-build"), &mut command);
        assert_eq!(f.succeeds(name, &mut Command::new(output)).stdout, b"<anon>:rust_out:42\nactual input\n");
    }
    f.source("stdin.txt", "fn main() { println!(\"{}:{}\", file!(), module_path!()); }\n");
    for (name, mut command) in [("native", f.command("rustc")), ("original", original())] {
        let cwd = f.root.join(format!("{name}-default-output"));
        std::fs::create_dir(&cwd).unwrap();
        command.current_dir(&cwd).args(["--edition=2024", "-"])
            .stdin(Stdio::from(std::fs::File::open(&source).unwrap()));
        f.succeeds(&format!("{name}-default-build"), &mut command);
        assert_eq!(f.succeeds(&format!("{name}-default-run"), &mut Command::new(cwd.join("rust_out"))).stdout,
            b"<anon>:rust_out\n");
    }
    f.source("stdin.txt", "fn main() { println!(\"{}\", include_str!(\"present.txt\")); }\n");
    for (name, mut command) in [("native", f.command("rustc")), ("original", original())] {
        let output = f.root.join(format!("{name}-invalid"));
        input(&mut command, &output);
        let response = f.invoke(&format!("{name}-invalid"), &mut command);
        assert_eq!(response.status.code(), Some(1));
        assert!(String::from_utf8_lossy(&response.stderr).contains("non-file source `<anon>`"));
        assert!(!output.exists());
    }
    std::fs::write(&source, [0xff]).unwrap();
    let mut command = f.command("rustc");
    input(&mut command, &f.root.join("invalid-utf8"));
    let response = f.invoke("invalid-utf8", &mut command);
    assert_eq!(response.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&response.stderr).contains("did not contain valid UTF-8"));
    assert!(!f.root.join("invalid-utf8").exists());
    assert!(!f.root.join("<anon>").exists());
}

#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn rustc_preserves_doctest_stdin_paths_and_diagnostic_lines() {
    use std::process::Stdio;

    let f = Fixture::new("rustdoc-stdin-origin");
    let path = f.source("docs/source.rs", "// The generated input arrives on stdin.\n");
    f.source("docs/value.txt", "absolute document directory\n");
    let input = f.source("stdin.txt", r#"fn main() {
    println!("{}:{}", file!(), line!());
    print!("{}", include_str!("value.txt"));
}
"#);
    let oracle = std::env::var_os("LUSTR_TEST_ORACLE").expect("independent LUSTR_TEST_ORACLE");
    let commands = || [("native", f.command("rustc")), ("original", Command::new(&oracle))];
    let request = |command: &mut Command, output: &Path, offset: &str| {
        command.current_dir(&f.root).env_remove("LD_LIBRARY_PATH")
            .env("UNSTABLE_RUSTDOC_TEST_PATH", &path)
            .env("UNSTABLE_RUSTDOC_TEST_LINE", offset)
            .args(["--edition", "2024", "--crate-type", "bin", "-"]).arg("-o").arg(output)
            .stdin(Stdio::from(std::fs::File::open(&input).unwrap()));
    };
    for (name, mut command) in commands() {
        let output = f.root.join(name);
        request(&mut command, &output, "24");
        f.succeeds(&format!("{name}-build"), &mut command);
        let expected = format!("{}:2\nabsolute document directory\n", path.display());
        assert_eq!(f.succeeds(name, &mut Command::new(output)).stdout, expected.as_bytes());
    }
    f.source("stdin.txt", "fn main() {\n    let _: i32 = \"wrong\";\n}\n");
    for (offset, line) in [("24", 26), ("-1", 1)] {
        for (compiler, mut command) in commands() {
            let name = format!("{compiler}-invalid-offset{offset}");
            let output = f.root.join(&name);
            request(&mut command, &output, offset);
            let response = f.invoke(&name, &mut command);
            assert_eq!(response.status.code(), Some(1));
            let diagnostic = String::from_utf8_lossy(&response.stderr);
            assert!(diagnostic.contains(&format!("{}:{line}:", path.display())), "{diagnostic}");
            assert!(!output.exists());
        }
    }
}

impl Fixture {
    fn new(scope: &str) -> Self {
        let f = Self {
            package: PathBuf::from(std::env::var_os("LUSTR_TEST_PACKAGE").expect("LUSTR_TEST_PACKAGE")),
            root: PathBuf::from(std::env::var_os("LUSTR_TEST_OUTPUT").expect("LUSTR_TEST_OUTPUT")).join(scope),
        };
        std::fs::create_dir_all(f.root.parent().unwrap()).unwrap();
        std::fs::create_dir(&f.root).unwrap();
        f
    }
    fn command(&self, tool: &str) -> Command {
        let mut c = Command::new(self.package.join("bin").join(tool));
        let mut paths = vec![self.package.join("bin")];
        paths.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()));
        c.current_dir(&self.root)
            .env("PATH", std::env::join_paths(paths).unwrap())
            // Cargo injects the build SDK's rustc-dev libraries into test
            // processes. Exercise the runtime's own relocated loader paths.
            .env_remove("LD_LIBRARY_PATH")
            .env_remove("CARGO_BUILD_BUILD_DIR")
            .env("CARGO_HOME", self.root.join("cargo-home"))
            .env("CARGO_TARGET_DIR", self.root.join("target"))
            .env("RUSTC", self.package.join("bin/rustc"))
            .env("RUSTDOC", self.package.join("bin/rustdoc"))
            .env("LUST_CACHE_DIR", self.root.join("native-cache"))
            .env("LUST_DAEMON_SOCKET", self.root.join("daemon.sock"))
            .env("LUST_DAEMON_IDLE", "2")
            .env("LUSTR_NATIVE_DIAGNOSTICS", self.root.join("native-diagnostics.log"))
            .env("LUSTR_TRACE_PATH", self.root.join("trace.jsonl"));
        c
    }
    fn native_cargo(&self) -> Command {
        let mut command = self.command("cargo");
        command.env("LUSTR_DENY_RUST_DRIVER", "1");
        command
    }
    fn invoke(&self, label: &str, c: &mut Command) -> Output {
        let out = c.output().unwrap();
        std::fs::write(self.root.join(format!("{label}.stdout")), &out.stdout).unwrap();
        std::fs::write(self.root.join(format!("{label}.stderr")), &out.stderr).unwrap();
        out
    }
    fn succeeds(&self, label: &str, c: &mut Command) -> Output {
        let out = self.invoke(label, c);
        assert!(out.status.success(), "{label}: {}", String::from_utf8_lossy(&out.stderr));
        out
    }
    fn source(&self, name: &str, text: &str) -> PathBuf {
        let path = self.root.join(name);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(&path, text).unwrap();
        path
    }
    fn engine(&self) -> String {
        let trace = std::fs::read_to_string(self.root.join("trace.jsonl")).unwrap();
        serde_json::from_str::<serde_json::Value>(trace.lines().last().unwrap()).unwrap()["engine"].as_str().unwrap().to_owned()
    }
    fn entry(&self) -> String {
        let trace = std::fs::read_to_string(self.root.join("trace.jsonl")).unwrap();
        serde_json::from_str::<serde_json::Value>(trace.lines().last().unwrap()).unwrap()["entry"].as_str().unwrap().to_owned()
    }

}

fn native_package_wire_identity(package: &Path) -> String {
    use std::os::unix::fs::MetadataExt;
    // The test executable is not installed beside the compiler. Its own
    // protocol::build_id() therefore cannot identify the packaged daemon.
    let core = std::fs::metadata(package.join("bin/lust-core")).expect("packaged native compiler identity");
    format!("{}.{:x}.{:x}.{:x}.{:x}.{:x}", env!("LUST_BUILD_HASH"),
            core.dev(), core.ino(), core.size(), core.mtime(), core.mtime_nsec())
}

fn read_public_transport_field(reader: &mut impl std::io::BufRead) -> Result<Vec<u8>, String> {
    use std::io::{BufRead, Read};
    let mut size = String::new();
    reader.take(32).read_line(&mut size).map_err(|error| error.to_string())?;
    if !size.ends_with('\n') { return Err("truncated request field size".into()); }
    let length: usize = size.trim().parse().map_err(|_| "invalid request field size")?;
    if length > 1 << 20 { return Err("fixture request field exceeds bound".into()); }
    let mut bytes = vec![0; length];
    reader.read_exact(&mut bytes).map_err(|error| error.to_string())?;
    Ok(bytes)
}

fn read_public_transport_count(reader: &mut impl std::io::BufRead, name: &str, limit: usize) -> Result<usize, String> {
    let bytes = read_public_transport_field(reader)?;
    let count = std::str::from_utf8(&bytes).ok().and_then(|value| value.parse::<usize>().ok())
        .ok_or_else(|| format!("invalid {name} count"))?;
    if count > limit { return Err(format!("{name} count exceeds bound")); }
    Ok(count)
}

fn read_public_transport_request(
    reader: &mut impl std::io::BufRead,
    identity: &str,
    source: &Path,
    output: &Path,
    target_explicit: bool,
    expected_library: Option<(&transport_protocol::LibraryKey, transport_protocol::library_contract::LibraryOptions)>,
) -> Result<(), String> {
    use std::io::{BufRead, Read};
    use std::os::unix::ffi::OsStrExt;
    let mut header = String::new();
    reader.take(256).read_line(&mut header).map_err(|error| error.to_string())?;
    let words: Vec<_> = header.split_whitespace().collect();
    if !header.ends_with('\n') || words.len() != 16 || words[0] != "build" || words[15] != identity {
        return Err("public request does not name the expected compiler build".into());
    }
    let features: usize = words[11].parse().map_err(|_| "invalid feature count")?;
    let environment: usize = if words[12] == "-" { 0 } else { words[12].parse().map_err(|_| "invalid environment count")? };
    if features > 4096 || environment > 65536 { return Err("request field count exceeds bound".into()); }
    // Ten common fields precede the library discriminator. A library frame
    // carries six values/paths, two counted vectors, optional dependency
    // records, then the request-only options, features and client context.
    // neither trailing fields nor a substituted compiler identity are ignored.
    let mut fixed = Vec::with_capacity(10);
    for _ in 0..10 { fixed.push(read_public_transport_field(reader)?); }
    if fixed[0].as_slice() != source.as_os_str().as_bytes()
        || fixed[1].as_slice() != output.as_os_str().as_bytes() {
        return Err("public request names a different source or output".into());
    }
    if fixed[7].as_slice() != if target_explicit { b"1" } else { b"0" } {
        return Err("public request has a different explicit-target selection".into());
    }
    let mut present = read_public_transport_field(reader)?;
    if let Some((library, _)) = expected_library && !library.target_features.is_empty() {
        if present != b"8" || read_public_transport_count(reader, "target features", 64)? != library.target_features.len() {
            return Err("missing target feature frame".into());
        }
        for expected in &library.target_features {
            if read_public_transport_field(reader)? != expected.as_bytes() {
                return Err("changed target feature".into());
            }
        }
        present = read_public_transport_field(reader)?;
    }
    match (present.as_slice(), expected_library) {
        (b"0", None) => {}
        (mode @ (b"1" | b"2" | b"3" | b"4" | b"5" | b"6" | b"9"), Some((library, options))) => {
            if matches!(mode, b"2" | b"6") != !library.external.is_empty() || matches!(mode, b"3" | b"4" | b"5") != library.is_executable()
                || (mode == b"9") != library.static_library
                || (mode == b"4") != library.custom_test || (mode == b"5") != library.standalone {
                return Err("public library dependency presence changed".into());
            }
            if !fixed[2].is_empty() || fixed[5].as_slice() != library.target_kind().as_bytes() || fixed[6].as_slice() != library.crate_name.as_bytes()
                || fixed[8].as_slice() != source.as_os_str().as_bytes()
                || fixed[9].as_slice() != transport_protocol::library_contract::TARGET.as_bytes()
                || words[8] != "1" {
                return Err("public library request changed its crate, target or profile".into());
            }
            for (name, expected) in [
                ("crate name", library.crate_name.as_bytes()),
                ("metadata", library.metadata.as_bytes()),
                ("extra filename", library.extra_filename.as_bytes()),
                ("SDK receipt", library.sdk_receipt.as_bytes()),
                ("source path", library.source_path.as_os_str().as_bytes()),
                ("working directory", library.working_directory.as_os_str().as_bytes()),
            ] {
                if read_public_transport_field(reader)?.as_slice() != expected {
                    return Err(format!("public library request changed {name}"));
                }
            }
            let cfg_count = read_public_transport_count(reader, "cfg", 4096)?;
            if cfg_count != library.cfg.len() { return Err("public library cfg inventory changed".into()); }
            for expected in &library.cfg {
                if read_public_transport_field(reader)?.as_slice() != expected.as_bytes() {
                    return Err("public library cfg value changed".into());
                }
            }
            let cfg_count = read_public_transport_count(reader, "check-cfg", 4096)?;
            if cfg_count != library.check_cfg.len() { return Err("public library check-cfg inventory changed".into()); }
            for expected in &library.check_cfg {
                if read_public_transport_field(reader)?.as_slice() != expected.as_bytes() {
                    return Err("public library check-cfg value changed".into());
                }
            }
            let search_count = read_public_transport_count(reader, "search path", 4096)?;
            if search_count != library.search_paths.len() { return Err("public library search-path inventory changed".into()); }
            for expected in &library.search_paths {
                if read_public_transport_field(reader)?.as_slice() != expected.as_os_str().as_bytes() {
                    return Err("public library search path changed".into());
                }
            }
            if mode == b"6" && read_public_transport_count(reader, "extern", 4096)? != library.external.len() {
                return Err("public library dependency count changed".into());
            }
            for dependency in &library.external {
                if read_public_transport_field(reader)?.as_slice() != dependency.alias.as_bytes()
                    || read_public_transport_field(reader)?.as_slice() != dependency.artifact.as_os_str().as_bytes() {
                    return Err("public library dependency alias or artifact changed".into());
                }
            }
            if let Some(dependencies) = &library.executable_dependencies {
                if read_public_transport_count(reader, "executable dependency", 4096)? != dependencies.len() {
                    return Err("executable dependency inventory changed".into());
                }
                for input in dependencies {
                    let archive = input.archive.as_deref().unwrap_or_else(|| Path::new(""));
                    if read_public_transport_field(reader)?.as_slice() != input.metadata.alias.as_bytes()
                        || read_public_transport_field(reader)?.as_slice() != input.metadata.artifact.as_os_str().as_bytes()
                        || read_public_transport_field(reader)?.as_slice() != archive.as_os_str().as_bytes() {
                        return Err("executable dependency pair changed".into());
                    }
                }
            }
            let embedding = match read_public_transport_field(reader)?.as_slice() {
                b"-" => None, b"1" => Some(true), b"0" => Some(false),
                _ => return Err("invalid public library embedding option".into()),
            };
            let force_warn = match read_public_transport_field(reader)?.as_slice() {
                b"0" => false, b"1" => true,
                _ => return Err("invalid public library forced-lint option".into()),
            };
            if embedding != options.embed_metadata || force_warn != options.force_warn_unused_crate_dependencies {
                return Err("public library request changed its metadata or lint options".into());
            }
            if read_public_transport_field(reader)?.as_slice() != options.debug.encode() {
                return Err("public library request changed its debug output options".into());
            }
            if read_public_transport_field(reader)?.as_slice() != library.optimization.value().as_bytes() {
                return Err("public library request changed its optimization level".into());
            }
            if read_public_transport_field(reader)?.as_slice() != if library.thin_lto { b"2" } else if library.single_codegen_unit { b"1" } else { b"0" } {
                return Err("public library request changed its codegen unit choice".into());
            }
        }
        (b"0" | b"1" | b"2" | b"3" | b"4" | b"5", _) => return Err("public request changed its artifact context presence".into()),
        _ => return Err("invalid public library discriminator".into()),
    }
    for _ in 0..features { read_public_transport_field(reader)?; }
    read_public_transport_field(reader)?; // displayed source
    for _ in 0..environment {
        read_public_transport_field(reader)?; // environment name
        read_public_transport_field(reader)?; // environment value
    }
    Ok(())
}

#[test]
#[cfg(all(target_arch = "x86_64", target_os = "linux", target_env = "gnu"))]
fn public_debug_options_round_trip_without_enabling_linked_debug() {
    use transport_protocol::library_contract::{DebugInfo, DebugOptions, SplitDebug, Strip};
    let args: Vec<String> = [
        "check", "/native-transport/source.rs", "--lib", "--target", "x86_64-unknown-linux-gnu",
        "-o", "/native-transport/libpeer-wire.rmeta",
        "--lustr-library-name", "peer", "--lustr-library-cwd", "/native-transport",
        "--lustr-library-metadata", "wire", "--lustr-library-extra-filename", "-wire",
        "--lustr-library-debug-options", "422",
    ].into_iter().map(str::to_owned).collect();
    let Some(transport_protocol::Invocation::Compile { mut req, .. }) =
        transport_protocol::parse_args(&args)
    else {
        panic!("metadata-only request with full debug options");
    };
    let expected = DebugOptions { info: DebugInfo::Full, split: SplitDebug::Unpacked, strip: Strip::Symbols };
    let frame = transport_protocol::encode(&req);
    let observed = transport_protocol::read_request(&mut std::io::Cursor::new(frame)).unwrap();
    assert_eq!(observed.library_options.debug, expected);
    assert_eq!(observed.session, req.session);
    assert!(!observed.debug);

    req.cmd = transport_protocol::Cmd::Build;
    req.out.set_file_name("libpeer-wire.rlib");
    let frame = transport_protocol::encode(&req);
    assert!(transport_protocol::read_request(&mut std::io::Cursor::new(frame)).is_err());
}

#[test]
#[cfg(all(target_arch = "x86_64", target_os = "linux", target_env = "gnu"))]
fn library_wire_rejects_noncanonical_feature_closures() {
    use transport_protocol::library_contract::host_target_features;
    let args: Vec<_> = [
        "check", "/native-transport/source.rs", "--lib", "--target", "x86_64-unknown-linux-gnu",
        "-o", "/native-transport/libpeer-wire.rmeta", "--lustr-library-name", "peer",
        "--lustr-library-cwd", "/native-transport", "--lustr-library-metadata", "wire",
        "--lustr-library-extra-filename", "-wire",
    ].into_iter().map(str::to_owned).collect();
    let Some(transport_protocol::Invocation::Compile { mut req, .. }) = transport_protocol::parse_args(&args)
        else { panic!("expected native library request") };
    let mut send = |features: Vec<String>| {
        req.session.library.as_mut().unwrap().target_features = features;
        transport_protocol::read_request(&mut std::io::Cursor::new(transport_protocol::encode(&req)))
    };
    let features = host_target_features(["+avx2,+aes"]).unwrap();
    let reply = send(features.clone()).unwrap();
    assert_eq!(reply.session.library.unwrap().target_features, features);
    for invalid in [&["aes", "aes"][..], &["sha", "aes"], &["avx2"], &["sse2"], &["unknown"], &["-aes"]] {
        assert!(send(invalid.iter().map(|s| s.to_string()).collect()).is_err(), "{invalid:?}");
    }
    for invalid in ["-sse", "-sse2", "-fxsr", "aes", "+", "+unknown", "+aes,"] {
        assert!(host_target_features([invalid]).is_none(), "{invalid}");
    }
}

#[test]
fn transport_peer_consumes_and_validates_the_actual_encoded_request() {
    use std::io::Cursor;
    let args: Vec<String> = ["build", "/native-transport/source.rs", "-o", "/native-transport/output"]
        .into_iter().map(str::to_owned).collect();
    let Some(transport_protocol::Invocation::Compile { mut req, .. }) = transport_protocol::parse_args(&args) else { panic!("build request"); };
    req.session.features = vec!["one".into(), "two".into()];
    req.client.env = Some(vec![("KEY".into(), "value λ".into()), ("EMPTY".into(), String::new())]);
    let identity = transport_protocol::build_id();
    for target_explicit in [false, true] {
        req.session.krate.target_explicit = target_explicit;
        let encoded = transport_protocol::encode(&req);
        let mut reader = Cursor::new(&encoded);
        read_public_transport_request(&mut reader, identity, &req.file, &req.out, target_explicit, None).unwrap();
        assert_eq!(reader.position() as usize, encoded.len(), "peer must consume every environment and source field");
        assert!(read_public_transport_request(&mut Cursor::new(&encoded), identity, &req.file, &req.out, !target_explicit, None).is_err());
        assert!(read_public_transport_request(&mut Cursor::new(&encoded), "another-build", &req.file, &req.out, target_explicit, None).is_err());
        assert!(read_public_transport_request(&mut Cursor::new(&encoded), identity, Path::new("/wrong-source.rs"), &req.out, target_explicit, None).is_err());
        assert!(read_public_transport_request(&mut Cursor::new(&encoded), identity, &req.file, Path::new("/wrong-output"), target_explicit, None).is_err());
        assert!(read_public_transport_request(&mut Cursor::new(&encoded[..encoded.len() - 1]), identity, &req.file, &req.out, target_explicit, None).is_err());
    }
}

#[test]
fn transport_peer_validates_library_values_and_counted_vectors() {
    use std::io::{BufRead, Cursor};
    let args: Vec<String> = ["build", "/native-transport/source.rs", "-o", "/native-transport/libtransport_peer-transport.rlib"]
        .into_iter().map(str::to_owned).collect();
    let Some(transport_protocol::Invocation::Compile { mut req, .. }) = transport_protocol::parse_args(&args) else { panic!("build request"); };
    let library = transport_protocol::LibraryKey {
        edition: transport_protocol::Edition::Rust2024,
        emit_object: false, static_library: false,
        crate_name: "transport_peer".into(),
        metadata: "wire_identity".into(),
        extra_filename: "-transport".into(),
        sdk_receipt: transport_protocol::library_contract::SDK_RECEIPT.into(),
        source_path: req.file.clone(),
        working_directory: PathBuf::from("/native-transport"),
        target_features: Vec::new(),
        cfg: vec!["build_mode=\"safe\"".into()],
        check_cfg: vec!["cfg(docsrs,test)".into(), "cfg(feature, values())".into()],
        search_paths: vec![PathBuf::from("/native-transport/deps-one"), PathBuf::from("/native-transport/deps-two")],
        external: Vec::new(),
        executable_dependencies: None,
        standalone: false,
        optimization: transport_protocol::OptLevel::None,
        single_codegen_unit: false,
        thin_lto: false,
        custom_test: false,
    };
    req.session.krate.target_kind = "lib".into();
    req.session.krate.target_name = library.crate_name.clone();
    req.session.krate.target_explicit = true;
    req.session.target_triple = transport_protocol::library_contract::TARGET.into();
    req.session.profile = transport_protocol::ProfileFlags::DEV;
    req.session.library = Some(library.clone());
    req.library_options = transport_protocol::library_contract::LibraryOptions {
        embed_metadata: Some(false), force_warn_unused_crate_dependencies: true,
        ..Default::default()
    };
    req.session.features = vec!["one".into(), "two".into()];
    req.client.env = Some(vec![("KEY".into(), "value λ".into()), ("EMPTY".into(), String::new())]);
    let encoded = transport_protocol::encode(&req);
    let identity = transport_protocol::build_id();
    let mut reader = Cursor::new(&encoded);
    read_public_transport_request(&mut reader, identity, &req.file, &req.out, true, Some((&library, req.library_options))).unwrap();
    assert_eq!(reader.position() as usize, encoded.len(), "library peer must consume every vector and environment field");
    assert!(read_public_transport_request(&mut Cursor::new(&encoded), identity, &req.file, &req.out, true, None).is_err());
    assert!(read_public_transport_request(&mut Cursor::new(&encoded), identity, &req.file, &req.out, false, Some((&library, req.library_options))).is_err());

    let mut extended = library.clone();
    extended.target_features = vec!["aes".into(), "sse3".into(), "ssse3".into()];
    req.session.library = Some(extended.clone());
    let wire = transport_protocol::encode(&req);
    let mut reader = Cursor::new(&wire);
    read_public_transport_request(&mut reader, identity, &req.file, &req.out, true,
        Some((&extended, req.library_options))).unwrap();
    assert_eq!(reader.position() as usize, wire.len());
    assert!(read_public_transport_request(&mut Cursor::new(&wire), identity, &req.file, &req.out,
        true, Some((&library, req.library_options))).is_err());
    req.session.library = Some(library.clone());

    // Keep mutations bound to actual length-prefixed fields from the real
    // encoder. This changes one field, without dropping the remaining frame.
    let mut fields = Vec::new();
    let mut cursor = Cursor::new(&encoded);
    cursor.read_line(&mut String::new()).unwrap();
    while (cursor.position() as usize) < encoded.len() {
        let start = cursor.position() as usize;
        read_public_transport_field(&mut cursor).unwrap();
        fields.push((start, cursor.position() as usize));
    }
    assert_eq!(fields.len(), 37, "library schema/options plus two features and two environment pairs");
    let replace_field = |index: usize, bytes: &[u8]| {
        let (start, end) = fields[index];
        let mut changed = encoded[..start].to_vec();
        changed.extend_from_slice(format!("{}\n", bytes.len()).as_bytes());
        changed.extend_from_slice(bytes);
        changed.extend_from_slice(&encoded[end..]);
        changed
    };
    let wrong_fields: &[(usize, &[u8])] = &[
        (10, b"2"), (10, b"0"), // invalid discriminator and lost library context
        (11, b"wrong_crate"), (12, b"wrong_metadata"), (13, b"-wrong_suffix"),
        (14, b"wrong_sdk"), (15, b"/wrong/source.rs"), (16, b"/wrong/cwd"),
        (17, b"invalid"), (17, b"4097"), (17, b"0"), // malformed, oversized or incomplete cfg inventory
        (18, b"build_mode=\"wrong\""),
        (19, b"4097"), (19, b"1"), (21, b"cfg(wrong)"),
        (22, b"4097"), (22, b"1"), // oversized or incomplete search inventory
        (24, b"/wrong/dependency"),
        (25, b"invalid"), (25, b"-"), (25, b"1"), // malformed, absent or different embedding choice
        (26, b"2"), (26, b"0"), // malformed or different forced-lint choice
        (27, b"102"), (27, b"00"), (27, b"999"), // changed, truncated or unknown debug output choices
        (28, b"3"), (28, b"9"), (28, b"00"), // different, unknown or malformed optimization level
        (29, b"1"), (29, b"2"), // different or invalid codegen unit selection
    ];
    for &(index, bytes) in wrong_fields {
        let changed = replace_field(index, bytes);
        assert!(read_public_transport_request(&mut Cursor::new(&changed), identity, &req.file, &req.out, true, Some((&library, req.library_options))).is_err(),
                "changed library field {index} was accepted");
    }
    for index in [18, 21, 24, 25, 26, 27, 28, 29, 36] {
        let truncated = &encoded[..fields[index].1 - 1];
        assert!(read_public_transport_request(&mut Cursor::new(truncated), identity, &req.file, &req.out, true, Some((&library, req.library_options))).is_err(),
                "truncated vector, request option or final environment field {index} was accepted");
    }
    for (embed_metadata, force_warn_unused_crate_dependencies) in [(None, false), (Some(true), true), (Some(false), true)] {
        req.library_options = transport_protocol::library_contract::LibraryOptions {
            embed_metadata, force_warn_unused_crate_dependencies,
            ..Default::default()
        };
        let frame = transport_protocol::encode(&req);
        let mut reader = Cursor::new(&frame);
        read_public_transport_request(&mut reader, identity, &req.file, &req.out, true, Some((&library, req.library_options))).unwrap();
        assert_eq!(reader.position() as usize, frame.len(), "every actual metadata/lint choice must consume its complete frame");
    }
    let mut dependency_library = library.clone();
    dependency_library.external = vec![transport_protocol::ExternMetadata {
        alias: "wire_dep".into(), artifact: PathBuf::from("/native-transport/deps-one/libwire_dep.rmeta"),
    }];
    req.session.library = Some(dependency_library.clone());
    let frame = transport_protocol::encode(&req);
    let mut reader = Cursor::new(&frame);
    read_public_transport_request(&mut reader, identity, &req.file, &req.out, true, Some((&dependency_library, req.library_options))).unwrap();
    assert_eq!(reader.position() as usize, frame.len());
    dependency_library.external[0].artifact.set_file_name("another.rmeta");
    assert!(read_public_transport_request(&mut Cursor::new(&frame), identity, &req.file, &req.out, true, Some((&dependency_library, req.library_options))).is_err());

    let mut archive = library.clone();
    archive.static_library = true;
    archive.executable_dependencies = Some(Vec::new());
    req.session.library = Some(archive.clone());
    req.library_options.embed_metadata = None;
    let linked = req.out.with_extension("a");
    let saved = std::mem::replace(&mut req.out, linked);
    let frame = transport_protocol::encode(&req);
    let mut reader = Cursor::new(&frame);
    read_public_transport_request(&mut reader, identity, &req.file, &req.out, true, Some((&archive, req.library_options))).unwrap();
    assert_eq!(reader.position() as usize, frame.len());
    assert!(read_public_transport_request(&mut Cursor::new(&frame), identity, &req.file, &req.out, true, Some((&library, req.library_options))).is_err());
    req.out = saved;

    let mut executable = library;
    executable.executable_dependencies = Some(vec![transport_protocol::ExecutableExtern {
        metadata: transport_protocol::ExternMetadata {
            alias: "wire_dep".into(),
            artifact: PathBuf::from("/native-transport/deps-one/libwire_dep.rmeta"),
        },
        archive: Some(PathBuf::from("/native-transport/deps-one/libwire_dep.rlib")),
    }]);
    req.session.krate.target_kind = "bin".into();
    req.session.library = Some(executable.clone());
    req.library_options.embed_metadata = None;
    let frame = transport_protocol::encode(&req);
    let mut reader = Cursor::new(&frame);
    read_public_transport_request(&mut reader, identity, &req.file, &req.out, true, Some((&executable, req.library_options))).unwrap();
    assert_eq!(reader.position() as usize, frame.len());
    executable.executable_dependencies.as_mut().unwrap()[0].archive.as_mut().unwrap().set_file_name("another.rlib");
    assert!(read_public_transport_request(&mut Cursor::new(&frame), identity, &req.file, &req.out, true, Some((&executable, req.library_options))).is_err());
}

#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE and LUSTR_TEST_OUTPUT on a Unix socket host"]
fn public_entries_keep_ambiguous_daemon_failures_terminal() {
    use std::io::{BufReader, Write};
    use std::os::unix::net::UnixListener;
    use std::time::{Duration, Instant};
    let f = Fixture::new("native-transport");
    let source = f.source("valid.rs", "fn main() { println!(\"valid native program\"); }\n");
    let artifact = f.root.join("previous-program");
    let prior = b"previous successful artifact must remain unchanged";
    let socket = f.root.join("daemon.sock");
    let address = transport_protocol::host_runtime::DaemonSocket::resolve(&socket).unwrap();
    let identity = native_package_wire_identity(&f.package);
    let replies = [
        ("lost-reply", Vec::new()),
        ("old-protocol", b"0 0 0\n".to_vec()),
        ("wrong-build", b"0 0 0 another-build\n".to_vec()),
        ("truncated-body", format!("0 7 0 {identity}\n").into_bytes()),
        ("status-wraps-to-success", format!("256 0 0 {identity}\n").into_bytes()),
        ("second-status-wraps-to-success", format!("512 0 0 {identity}\n").into_bytes()),
        ("status-wraps-to-other-failure", format!("257 0 0 {identity}\n").into_bytes()),
        ("reported-failure", format!("3 0 7 {identity}\nfailure").into_bytes()),
    ];
    for tool in ["lust", "lustr"] {
        for (label, reply) in &replies {
            std::fs::write(&artifact, prior).unwrap();
            let listener = UnixListener::bind(address.path()).expect("required real daemon socket");
            listener.set_nonblocking(true).unwrap();
            let reply = reply.clone();
            let identity = identity.clone();
            let expected_source = source.clone();
            let expected_output = artifact.clone();
            let server = std::thread::spawn(move || {
                let deadline = Instant::now() + Duration::from_secs(10);
                let mut stream = loop {
                    match listener.accept() {
                        Ok((stream, _)) => break stream,
                        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock && Instant::now() < deadline => {
                            std::thread::sleep(Duration::from_millis(1));
                        }
                        Err(error) => panic!("public entry did not deliver a request: {error}"),
                    }
                };
                stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
                read_public_transport_request(&mut BufReader::new(&stream), &identity, &expected_source, &expected_output, false, None)
                    .expect("peer received the complete request for this installed compiler, source and output");
                stream.write_all(&reply).unwrap();
            });
            let result = f.invoke(
                &format!("{tool}-{label}"),
                f.command(tool).arg("build").arg(&source).arg("-o").arg(&artifact)
                    .env_remove("LUST_NO_DAEMON").env_remove("LUST_LIBRARY").env_remove("LUST_SOURCES_READY"),
            );
            server.join().unwrap();
            assert_eq!(result.status.code(), Some(3), "{tool}-{label}: {}", String::from_utf8_lossy(&result.stderr));
            if *label == "reported-failure" {
                assert_eq!(result.stderr, b"failure", "{tool} must preserve a valid same-build compiler failure");
            }
            assert_eq!(std::fs::read(&artifact).unwrap(), prior, "{tool}-{label} replayed a failed compiler request");
            assert!(result.stdout.is_empty(), "{tool}-{label} produced success output");
            assert!(address.path().exists(), "{tool}-{label} removed an ambiguously responding daemon");
            std::fs::remove_file(address.path()).unwrap();
        }
    }
}

#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE and LUSTR_TEST_OUTPUT"]
fn native_file_tests_preserve_single_execution() {
    let f = Fixture::new("native-file-tests");
    let source = f.source("tests.rs", "fn main(){}\n#[test]\nfn works(){assert_eq!(21*2,42);}\n");
    let summary = |out: &Output| {
        let values: Vec<serde_json::Value> = out
            .stdout
            .split(|byte| *byte == b'\n')
            .filter_map(|line| serde_json::from_slice(line).ok())
            .filter(|value: &serde_json::Value| value["kind"] == "summary")
            .collect();
        assert_eq!(values.len(), 1, "one native test summary is required");
        assert_eq!(values[0]["build"], "ok");
        values.into_iter().next().unwrap()
    };
    let passed = f.succeeds("passed", f.command("lustr").arg("test").arg(&source).arg("--json"));
    assert_eq!(summary(&passed)["passed"], 1);
    assert_eq!(f.engine(), "lust-native-command");
    f.source(
        "tests.rs",
        "fn main(){}\n#[test]\nfn fails(){use std::io::Write;let mut file=std::fs::OpenOptions::new().create(true).append(true).open(\"attempts\").unwrap();file.write_all(b\"x\").unwrap();panic!(\"expected failure\");}\n",
    );
    let failed = f.invoke("failed", f.command("lustr").arg("test").arg(&source).arg("--json"));
    // The upstream native test runner follows Cargo's failed-test status.
    assert_eq!(failed.status.code(), Some(101));
    let result = summary(&failed);
    assert_eq!(result["passed"], 0);
    assert_eq!(result["failed"], 1);
    assert_eq!(result["timed_out"], 0);
    assert_eq!(std::fs::read(f.root.join("attempts")).unwrap(), b"x", "failed native test must execute exactly once");
    assert_eq!(f.engine(), "lust-native-command");
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT, Clang and ELF tools"]
fn native_debug_distinguishes_zero_sized_function_items_from_pointers() {
    let f = Fixture::new("debug-fn-item");
    f.source("Cargo.toml", "[package]\nname = \"debug-fn-item\"\nversion = \"0.1.0\"\nedition = \"2024\"\n");
    let source = r#"
struct Quantity<T>(T);
fn reserve<T, F: FnOnce(T) -> Option<T>>(value: T, acquire: F) -> T {
    acquire(value).unwrap()
}
fn increase(n: u32) -> u32 { n + 1 }
fn apply<F: FnOnce(u32) -> u32>(f: F, n: u32) -> u32 { f(n) }
fn main() {
    let quantity = reserve(Quantity(40u32), Some);
    let other = reserve(Quantity(1u64), Some);
    assert_eq!(other.0, 1u64);
    let pointer: fn(u32) -> u32 = increase;
    let value = apply(increase, quantity.0);
    println!("{}", apply(pointer, value));
}
"#;
    for (label, input, expected) in [("initial", "40u32", b"42\n"), ("edit", "61u32", b"63\n")] {
        let second = if label == "initial" { "u64" } else { "u16" };
        f.source("src/main.rs", &source.replace("40u32", input).replace("u64", second));
        let output = f.succeeds(label, f.native_cargo().args(["run", "--offline", "--quiet"]).env_remove("CARGO_PROFILE_DEV_DEBUG"));
        assert_eq!(output.stdout, expected);
        let info = f.succeeds(&format!("{label}-dwarf"), Command::new("readelf").arg("--debug-dump=info")
            .arg(f.root.join("target/debug/debug-fn-item")));
        let dwarf = String::from_utf8_lossy(&info.stdout);
        let second = format!("fn item {{Option::Some::<Quantity<{second}>>}}");
        for item in ["fn item {Option::Some::<Quantity<u32>>}", &second, "fn item {increase}"] {
            let record = dwarf.split("DW_TAG_structure_type").skip(1)
                .map(|block| block.split("DW_TAG_").next().unwrap())
                .find(|block| block.contains(item)).unwrap_or_else(|| panic!("missing function item {item}"));
            assert!(record.lines().any(|line| line.contains("DW_AT_byte_size") && line.ends_with(": 0")), "{record}");
        }
        assert!(dwarf.contains("DW_TAG_pointer_type") && dwarf.contains("DW_TAG_subroutine_type"));
        assert!(dwarf.contains("): pointer"));
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT, Clang and ELF tools"]
fn native_debug_records_iterator_storage_after_cargo_edits() {
    let f = Fixture::new("debug-iter");
    f.source("Cargo.toml", "[package]\nname = \"debug-iter\"\nversion = \"0.1.0\"\nedition = \"2024\"\n");
    let source = r#"
fn main() {
    let mut arguments = std::env::args_os().skip(1);
    let mut values = (4u32..=8).skip(1).take(2);
    let mut split = "alpha beta".split_ascii_whitespace();
    let chars = "πa".chars();
    let boxed = Box::new(vec![10u32, 20]);
    assert_eq!(boxed[1], 20);
    let nums = [10u32, 20];
    let mut items = nums.iter();
    let step = *items.next().unwrap();
    let add = move |x: u32| x + step;
    if arguments.next().is_some() {
        println!("{} {} {}", add(values.next().unwrap()), split.next().unwrap(), chars.count());
    }
}
"#;
    for (name, text, expected) in [
        ("initial", source.to_string(), "15 alpha 2\n"),
        ("changed", source.replace("4u32", "6u32"), "17 alpha 2\n"),
    ] {
        f.source("src/main.rs", &text);
        let ran = f.succeeds(name, f.native_cargo().args(["run", "--offline", "--quiet", "--", "value"]).env_remove("CARGO_PROFILE_DEV_DEBUG"));
        assert_eq!(ran.stdout, expected.as_bytes());
        let dwarf = f.succeeds(&format!("{name}-info"), Command::new("readelf").arg("--debug-dump=info").arg(f.root.join("target/debug/debug-iter")));
        let dwarf = String::from_utf8_lossy(&dwarf.stdout);
        for required in ["(Rust)", "): arguments", "): values", "Skip<std::env::ArgsOs>", "RangeInclusive", "Take<", "): __0", "): __1", "): __2",
            "): split", "SplitAsciiWhitespace", "): boxed", "Box<Vec<u32>>", "): items", "&[u32]", "): add", "{closure}", "): chars", "Chars", "): pos"] {
            assert!(dwarf.contains(required), "missing iterator DWARF evidence {required}");
        }
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT, Clang and ELF tools"]
fn ordinary_cargo_links_rust_debug_information() {
    let f = Fixture::new("rust-debug");
    f.source("Cargo.toml", "[package]\nname = \"debug-leaf\"\nversion = \"0.1.0\"\nedition = \"2024\"\n");
    f.source("src/main.rs", "fn total(input: u32) -> u32 {\n    let sum = input + 5;\n    sum + 1\n}\nfn main() { println!(\"{}\", total(7)); }\n");
    f.succeeds("check", f.command("cargo").args(["check", "--offline"]).env_remove("CARGO_PROFILE_DEV_DEBUG"));
    f.succeeds("build", f.command("cargo").args(["build", "--offline"]).env_remove("CARGO_PROFILE_DEV_DEBUG"));
    let ran = f.succeeds("run", f.command("cargo").args(["run", "--offline", "--quiet"]).env_remove("CARGO_PROFILE_DEV_DEBUG"));
    assert_eq!(ran.stdout, b"13\n");
    let executable = f.root.join("target/debug/debug-leaf");
    let dwarf = f.succeeds("dwarf", Command::new("readelf").arg("--debug-dump=info").arg(&executable));
    let dwarf = String::from_utf8_lossy(&dwarf.stdout);
    for required in ["(Rust)", "): input", "): sum", "): u32", "DW_TAG_lexical_block"] {
        assert!(dwarf.contains(required), "missing Rust DWARF evidence {required}: {dwarf}");
    }
    let good = std::fs::read(&executable).unwrap();
    f.source("src/main.rs", "fn main() { let _: u32 = \"bad\"; }\n");
    let invalid = f.invoke("invalid", f.command("cargo").args(["build", "--offline"]).env_remove("CARGO_PROFILE_DEV_DEBUG"));
    assert_eq!(invalid.status.code(), Some(101));
    assert_eq!(std::fs::read(executable).unwrap(), good, "a rejected edit replaced the last good executable");
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT, LUSTR_TEST_ORACLE, Clang and ELF tools"]
fn default_cargo_links_debug_from_a_native_no_std_provider() {
    assert_linked_provider_workspace("debug-workspace", "#![no_std]\nfn shift(input: u32) -> u32 { input.wrapping_mul(1_073_741_824) ^ 15 }\n#[inline(never)]\npub fn evaluate(input: u32) -> u32 { shift(input) ^ 10 }\n");
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT, LUSTR_TEST_ORACLE, Clang and ELF tools"]
fn default_cargo_links_debug_from_a_native_standard_provider() {
    assert_linked_provider_workspace("debug-std-workspace", "fn shift(input: u32) -> u32 { let changed = input ^ 3; changed }\npub fn evaluate(input: u32) -> u32 { let result = shift(input) ^ 10; result }\n");
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn cargo_tests_a_no_std_library_with_the_core_prelude() {
    let f = Fixture::new("no-std-library-tests");
    f.source("Cargo.toml", "[package]\nname = \"no-std-tests\"\nversion = \"0.1.0\"\nedition = \"2024\"\n");
    let source = r#"#![no_std]

pub fn transform(value: u32) -> u32 { value ^ 3 }

#[cfg(test)]
extern crate std;

#[cfg(test)]
mod tests {
    use super::transform;

    #[test]
    fn exercises_core_prelude() {
        let value: Option<u32> = Some(transform(17));
        assert_eq!(value, Some(18));
        std::println!("core prelude result");
    }
}
"#;
    f.source("src/lib.rs", source);
    let build = ["test", "--offline", "--workspace", "--no-run"];
    let native = || f.command("cargo");
    let oracle = std::env::var_os("LUSTR_TEST_ORACLE").expect("independent LUSTR_TEST_ORACLE");
    let original = || {
        let mut command = f.command("cargo");
        command.env("RUSTC", &oracle).env("CARGO_TARGET_DIR", f.root.join("original-target"));
        command
    };
    f.succeeds("native-compile", native().args(build));
    f.succeeds("original-compile", original().args(build));
    let run = ["test", "--offline", "--workspace", "--lib", "--", "--nocapture"];
    for (label, mut command) in [("native-runtime", native()), ("original-runtime", original())] {
        let out = f.succeeds(label, command.args(run));
        let output = String::from_utf8_lossy(&out.stdout);
        assert!(output.contains("core prelude result"));
        assert!(output.contains("1 passed; 0 failed"));
    }
    let cases = [
        ("disabled-std", source.replace("#[cfg(test)]\nextern crate std;", "#[cfg(any())]\npub extern crate std;"), "std"),
        ("unqualified-macro", source.replace("std::println!", "println!"), "println"),
        ("unqualified-type", source.replace("let value: Option<u32>", "let value: Vec<u32>"), "Vec"),
    ];
    for (name, invalid, missing) in cases {
        f.source("src/lib.rs", &invalid);
        for (compiler, mut command) in [("native", native()), ("original", original())] {
            let out = f.invoke(&format!("{compiler}-{name}"), command.args(build));
            assert_eq!(out.status.code(), Some(101));
            assert!(String::from_utf8_lossy(&out.stderr).contains(missing));
        }
    }
    f.source("src/lib.rs", source);
    f.succeeds("native-repair", native().args(build));
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn native_library_conditional_bodies_and_deny_unsafe_code() {
    let f = Fixture::new("conditional-library");
    f.source("Cargo.toml", r#"[package]
name = "conditional"
version = "0.1.0"
edition = "2024"
[lints.rust]
unsafe_code = "deny"
"#);
    let provider = r#"#![no_std]
#![deny(unsafe_code)]
fn transform(x: u32, limit: u32) -> u32 {
    let low = x < limit;
    if low && x != 0 {
        let bits = x.wrapping_shl(33);
        bits.rotate_right(1)
    } else if !low || x == 1 {
        x.wrapping_neg()
    } else {
        !x
    }
}
pub fn choose(x: u32) -> u32 { transform(x, 10) }
"#;
    let main = r#"fn main() {
    for x in [0u32, 1, 9, 10, 11, 4294967295] {
        println!("{}", conditional::choose(x));
    }
}
"#;
    f.source("src/main.rs", main);
    let oracle = std::env::var_os("LUSTR_TEST_ORACLE").expect("independent LUSTR_TEST_ORACLE");
    let invoke = |phase: &str, source: &str, op: &str, success: bool| {
        f.source("src/lib.rs", source);
        let mut sdk = f.command("cargo");
        sdk.env("RUSTC", &oracle).env("CARGO_TARGET_DIR", f.root.join("sdk-target"));
        let mut results = Vec::new();
        for (name, mut cmd) in [("sdk", sdk), ("native", f.native_cargo())] {
            let label = format!("{phase}-{name}");
            let out = f.invoke(&label, cmd.env_remove("CARGO_PROFILE_DEV_DEBUG")
                .env("LUST_DAEMON_IDLE", "60").args([op, "--offline", "--quiet"]));
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert_eq!(out.status.code(), Some(if success { 0 } else { 101 }), "{label}: {stderr}");
            assert!(!stderr.contains("Rust driver requested"), "{label}: {stderr}");
            if !success {
                assert!(stderr.contains("unsafe") || stderr.contains("mismatched types") || stderr.contains("L0105"), "{label}: {stderr}");
            }
            results.push(out.stdout);
        }
        assert_eq!(results[0], results[1], "{phase}");
        results.pop().unwrap()
    };
    invoke("metadata", provider, "check", true);
    let initial = invoke("link", provider, "run", true);
    assert_eq!(initial, b"4294967295\n1\n9\n4294967286\n4294967285\n1\n");
    let changed = provider.replace("rotate_right(1)", "rotate_left(1)");
    let edited = invoke("edit", &changed, "run", true);
    assert_ne!(edited, initial);
    let binary = f.root.join("target/debug/conditional");
    let saved = std::fs::read(&binary).unwrap();
    for (case, invalid) in [
        ("unsafe-block", provider.replace("!x", "unsafe { !x }")),
        ("unsafe-attribute", provider.replace("pub fn choose", "#[unsafe(no_mangle)]\npub fn choose")),
        ("wrong-type", provider.replace("!x", "true")),
    ] {
        invoke(case, &invalid, "run", false);
        assert_eq!(std::fs::read(&binary).unwrap(), saved);
    }
    let reordered = provider.replace("#![no_std]\n#![deny(unsafe_code)]", "#![deny(unsafe_code)]\n#![no_std]");
    assert_eq!(invoke("lint-first", &reordered, "run", true), initial);
    assert_eq!(invoke("std", &provider.replace("#![no_std]\n", ""), "run", true), initial);
    let strict = provider.replace("#![deny(unsafe_code)]", "//! Policy\n#![forbid(unsafe_code)]");
    assert_eq!(invoke("documented", &strict, "run", true), initial);
    let first = strict.replace("#![no_std]\n", "/*! Header */\n").replace("fn transform", "#![no_std]\nfn transform");
    assert_eq!(invoke("docs-first", &first, "run", true), initial);
    for level in ["allow", "warn", "expect"] {
        let weakened = strict.replace("pub fn choose", &format!("#[{level}(unsafe_code)]\npub fn choose"));
        invoke(level, &weakened, "check", false);
    }
    f.source("src/child.rs", "#[allow(unsafe_code)] pub fn child() {}");
    invoke("weakened-module", &format!("{strict}\nmod child;\n"), "check", false);
    invoke("forbid-block", &strict.replace("!x", "unsafe { !x }"), "check", false);
    assert_eq!(invoke("repair", provider, "run", true), initial);
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and an independent SDK"]
fn native_library_instance_edits_keep_source_slots_and_body_checks_distinct() {
    let f = Fixture::new("instance-slots");
    f.source("Cargo.toml", "[package]\nname = \"instances\"\nversion = \"0.1.0\"\nedition = \"2024\"\n");
    let valid = r#"#![no_std]
mod nested;
pub fn apply(value: u32) -> u32 { nested::run(value) }
#[test]
fn calls_generated_code() { assert_eq!(apply(5), 8); }
"#;
    let nested = r#"fn identity<T>(value: T) -> T { value }
pub fn run(input: u32) -> u32 {
    let offset = identity(3u32);
    let add = move |x: u32| x + offset;
    add(input)
}
"#;
    let sdk = std::env::var_os("LUSTR_TEST_ORACLE").expect("independent SDK");
    f.source("src/lib.rs", valid);
    for (label, text, ok) in [
        ("initial", nested.to_owned(), true),
        ("invalid", nested.replace("add(input)", "add(true)"), false),
        ("repair", nested.to_owned(), true),
    ] {
        f.source("src/nested.rs", &text);
        for native in [false, true] {
            let mut cmd = f.native_cargo();
            if !native {
                cmd.env("RUSTC", &sdk).env("CARGO_TARGET_DIR", f.root.join("oracle"));
            }
            let result = f.invoke(&format!("{label}-{native}"), cmd.args(["test", "--offline", "--lib"]));
            let diagnostic = String::from_utf8_lossy(&result.stderr);
            assert_eq!(result.status.code(), Some(if ok { 0 } else { 101 }), "{diagnostic}");
            if ok {
                assert!(String::from_utf8_lossy(&result.stdout).contains("1 passed"));
            } else {
                assert!(diagnostic.contains("bool") && diagnostic.contains("u32"), "{diagnostic}");
            }
        }
        if !ok {
            // Body diagnostics must precede any request to encode library
            // metadata. Generated bodies have no corresponding source slot.
            for op in ["check", "build"] {
                let result = f.invoke(op, f.native_cargo().args([op, "--offline", "--lib"]));
                let diagnostic = String::from_utf8_lossy(&result.stderr);
                assert_eq!(result.status.code(), Some(101), "{diagnostic}");
                assert!(diagnostic.contains("bool") && diagnostic.contains("u32"), "{diagnostic}");
                assert!(!diagnostic.contains("panicked") && !diagnostic.contains("completion:"), "{diagnostic}");
            }
        }
    }
    f.source("src/lib.rs", "#![no_std]\npub fn apply(value: u32) -> u32 { value }\n");
    for op in ["check", "build"] {
        f.succeeds(&format!("scalar-{op}"), f.native_cargo().args([op, "--offline", "--lib"]));
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn native_nested_derived_debug_preserves_type_parameter_bounds() {
    let f = Fixture::new("nested-derive");
    f.source("Cargo.toml", "[package]\nname=\"nested_derive\"\nversion=\"0.1.0\"\nedition=\"2024\"\n[lints.rust]\nunsafe_code=\"deny\"\n");
    let src = r#"#![deny(unsafe_code)]
#![no_std]
extern crate std;
use core::marker::PhantomData;
#[derive(Debug, PartialEq, Eq)]
pub struct Handle<T> { id: u32, marker: PhantomData<T> }
#[derive(Debug, PartialEq, Eq)]
pub struct Lease<T> { owner: Handle<T> }
#[test]
fn render() {
    let item: Lease<u16> = Lease { owner: Handle { id: 42, marker: PhantomData } };
    std::println!("{:?}", item);
}
"#;
    let sdk = std::env::var_os("LUSTR_TEST_ORACLE").expect("independent SDK");
    let bad = src.replace("#[test]", "struct Missing;\n#[test]").replace("Lease<u16>", "Lease<Missing>");
    for (phase, source, valid) in [("initial", src, true), ("missing", bad.as_str(), false), ("repair", src, true)] {
        f.source("src/lib.rs", source);
        for native in [false, true] {
            let label = format!("{phase}-{}", if native { "native" } else { "sdk" });
            let mut command = f.native_cargo();
            if !native {
                command.env("RUSTC", &sdk).env("CARGO_TARGET_DIR", f.root.join("original"));
            }
            let out = f.invoke(&label, command.args(["test", "--lib", "--offline", "--", "--nocapture"]));
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert_eq!(out.status.code(), Some(if valid { 0 } else { 101 }), "{label}: {stderr}");
            if valid {
                let stdout = String::from_utf8_lossy(&out.stdout);
                assert!(stdout.contains("Lease { owner: Handle { id: 42, marker: PhantomData<u16> } }"), "{label}: {stdout}");
            } else {
                assert!(stderr.contains("Debug"), "{label}: {stderr}");
            }
        }
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn no_std_module_extern_macros_do_not_escape_to_the_prelude() {
    let f = Fixture::new("no-std-local-extern");
    f.source("Cargo.toml", "[package]\nname=\"local-extern\"\nversion=\"0.1.0\"\nedition=\"2024\"\n");
    f.source("src/lib.rs", "#![no_std]\nmod gateway;\n");
    let module = r#"#[cfg(test)]
mod tests {
    extern crate std;
    use std::{boxed::Box, vec};
    #[test]
    fn read() {
        let storage = Box::new(vec![25u32; 2]);
        assert_eq!(storage[1], 25);
        std::println!("local std works");
    }
}
"#;
    let block = r#"#[test]
fn check_local_std() {
    extern crate std;
    let storage = std::vec![0u32; 4];
    assert_eq!(storage.len(), 4);
    std::println!("local std works");
}
"#;
    let oracle = std::env::var_os("LUSTR_TEST_ORACLE").unwrap();
    for (label, source, valid) in [
        ("local", module.to_owned(), true),
        ("block", block.to_owned(), true),
        ("block-reordered", block.replace("extern crate std;", "").replace("std::println!", "extern crate std; std::println!"), true),
        ("block-disabled", block.replace("extern crate std;", "#[cfg(any())] extern crate std;"), false),
        ("block-leak", format!("{block} fn sibling() {{ let _ = std::vec![2]; }}"), false),
        ("block-inner-leak", block.replace("extern crate std;", "{ extern crate std; }"), false),
        ("block-absolute", block.replace("std::vec!", "::std::vec!"), false),
        ("missing", module.replace("extern crate std;", ""), false),
        ("disabled", module.replace("extern crate", "#[cfg(any())] extern crate"), false),
        ("alias", module.replace("extern crate std;", "extern crate std as other;"), false),
        ("absolute", module.replace("use std", "use ::std"), false),
        ("sibling", format!("{module} mod other {{ fn wrong() {{ let _v = std::vec![1]; }} }}"), false),
        ("disabled-import", module.replace("use std", "#[cfg(any())] use std"), false),
        ("renamed", module.replace("Box, vec", "Box, vec as values").replace("vec![", "values!["), true),
        ("visibility", module.replace("extern crate", "#[cfg(any())] pub(crate) extern crate"), false),
        ("reordered", module.replace("    extern crate std;\n", "").replace("#[test]", "extern crate std;\n    #[test]"), true),
        ("edit", module.replace("25", "26"), true),
    ] {
        f.source("src/gateway.rs", &source);
        let mut sdk = f.command("cargo");
        sdk.env("RUSTC", &oracle).env("CARGO_TARGET_DIR", f.root.join("sdk-target"));
        for (name, mut cargo) in [("sdk", sdk), ("native", f.native_cargo())] {
            cargo.env("LUST_DAEMON_IDLE", "90").env_remove("CARGO_PROFILE_DEV_DEBUG");
            let case = format!("{label}-{name}");
            let out = f.invoke(&case, cargo.args(["test", "--lib", "--offline", "--", "--nocapture"]));
            let err = String::from_utf8_lossy(&out.stderr);
            assert_eq!(out.status.code(), Some(if valid { 0 } else { 101 }), "{case}: {err}");
            if valid {
                let output = String::from_utf8_lossy(&out.stdout);
                assert!(output.contains("1 passed; 0 failed") && output.contains("local std works"), "{case}: {output}");
            } else {
                assert!(err.contains("std") || err.contains("vec"), "{case}: {err}");
            }
            if name == "native" {
                assert_eq!(f.engine(), if valid { "lust" } else { "lust-failed" }, "{case}");
            }
        }
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn no_std_child_macro_tracks_the_crate_root_alloc_binding() {
    let f = Fixture::new("no-std-child-alloc");
    f.source("Cargo.toml", "[package]\nname = \"no-std-child\"\nversion = \"0.1.0\"\nedition = \"2024\"\n");
    let root = r#"#![no_std]
extern crate alloc;
#[cfg(test)]
extern crate std;
mod child;
#[test]
fn allocation() {
    assert_eq!(child::value(), 19);
    std::println!("ran the child");
}
"#;
    let child = "pub fn value() -> u32 { alloc::vec![19u32, 27u32][0] }\n";
    let oracle = std::env::var_os("LUSTR_TEST_ORACLE").expect("independent LUSTR_TEST_ORACLE");
    let compare = |label: &str, valid: bool| {
        for native in [false, true] {
            let mut cmd = if native { f.native_cargo() } else { f.command("cargo") };
            if !native {
                cmd.env("RUSTC", &oracle).env("CARGO_TARGET_DIR", f.root.join("oracle-target"));
            }
            cmd.env("LUST_DAEMON_IDLE", "60");
            let name = format!("{label}-{}", if native { "native" } else { "sdk" });
            let out = f.invoke(&name, cmd.args(["test", "--offline", "--lib", "--", "--nocapture"]));
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert_eq!(out.status.code(), Some(if valid { 0 } else { 101 }), "{name}: {stderr}");
            if valid {
                let stdout = String::from_utf8_lossy(&out.stdout);
                assert!(stdout.contains("ran the child") && stdout.contains("1 passed; 0 failed"), "{name}: {stdout}");
            } else {
                assert!(stderr.contains("alloc") && stderr.contains("vec"), "{name}: {stderr}");
            }
            if native {
                assert_eq!(f.engine(), if valid { "lust" } else { "lust-failed" }, "{name}");
            }
        }
    };
    f.source("src/lib.rs", root);
    f.source("src/child.rs", child);
    compare("plain", true);
    f.source("src/child.rs", &child.replace("27u32", "28u32"));
    compare("child-edit", true);
    // The child file stays unchanged while the root binding changes.
    for (label, binding, valid) in [
        ("disabled", "#[cfg(any())] pub extern crate alloc;", false),
        ("enabled", "#[cfg(test)] extern crate alloc;", true),
        ("renamed", "extern crate alloc as renamed;", false),
        ("repaired", "extern crate alloc;", true),
    ] {
        f.source("src/lib.rs", &root.replace("extern crate alloc;", binding));
        compare(label, valid);
    }
    f.source("src/child.rs", &format!("mod alloc {{}}\n{child}"));
    compare("shadowed", false);
    f.source("src/child.rs", child);
    compare("restored", true);
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn ordinary_cargo_checks_and_links_associated_lifetimes_across_native_crates() {
    assert_associated_lifetime_workspace("associated-lifetime-workspace", "", "*input", b"17\n", "");
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn cargo_preserves_the_implementation_outlives_clause() {
    assert_associated_lifetime_workspace("associated-impl-outlives", "", "*input", b"17\n", " where Self: 'r");
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn ordinary_cargo_links_code_from_the_same_crate_as_an_associated_type() {
    let code = "\nfn mask(value: u32) -> u32 { value ^ 3 }\npub fn transform(value: u32) -> u32 { mask(value) ^ 8 }\n";
    assert_associated_lifetime_workspace("associated-lifetime-code-workspace", code, "api::transform(*input)", b"26\n", "");
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn ordinary_cargo_preserves_unsized_referents_of_associated_types() {
    let f = Fixture::new("unsized-association");
    f.source("Cargo.toml", "[package]\nname = \"unsized-app\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[dependencies]\nschema = { path = \"schema\" }\n");
    f.source("schema/Cargo.toml", "[package]\nname = \"schema\"\nversion = \"0.1.0\"\nedition = \"2024\"\n");
    let provider = |pointee| format!("#![no_std]\npub struct Token;\npub trait Access {{\n    type Borrowed<'a> where Self: 'a;\n}}\nimpl Access for Token {{\n    type Borrowed<'r> = &'r {pointee};\n}}\n");
    let app = |argument| format!("use schema::{{Access, Token}};\nfn measure(input: <Token as Access>::Borrowed<'_>) -> usize {{ input.len() }}\nfn main() {{ println!(\"{{}}\", measure({argument})); }}\n");
    let run = ["run", "--offline", "--quiet"];
    let oracle = std::env::var_os("LUSTR_TEST_ORACLE").expect("independent LUSTR_TEST_ORACLE");
    let original = || {
        let mut command = f.command("cargo");
        command.env("RUSTC", &oracle).env("CARGO_TARGET_DIR", f.root.join("original-target"));
        command
    };

    f.source("schema/src/lib.rs", &provider("[u8]"));
    f.source("src/main.rs", &app("&[1u8, 2, 3]"));
    assert_eq!(f.succeeds("slice", f.command("cargo").args(run)).stdout, b"3\n");
    assert_eq!(f.succeeds("original-slice", original().args(run)).stdout, b"3\n");
    let binary = f.root.join("target/debug/unsized-app");
    let valid = std::fs::read(&binary).unwrap();

    f.source("schema/src/lib.rs", &provider("[u16]"));
    let failure = f.invoke("changed-slice-element", f.command("cargo").args(run));
    assert_eq!(failure.status.code(), Some(101));
    assert!(failure.stdout.is_empty());
    assert!(String::from_utf8_lossy(&failure.stderr).contains("L0110"));
    assert_eq!(std::fs::read(&binary).unwrap(), valid);
    let failure = f.invoke("original-changed-slice-element", original().args(run));
    assert_eq!(failure.status.code(), Some(101));
    assert!(String::from_utf8_lossy(&failure.stderr).contains("E0308"));

    f.source("schema/src/lib.rs", &provider("str"));
    f.source("src/main.rs", &app("\"hello\""));
    assert_eq!(f.succeeds("string", f.command("cargo").args(run)).stdout, b"5\n");
    assert_eq!(f.succeeds("original-string", original().args(run)).stdout, b"5\n");
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
fn assert_associated_lifetime_workspace(scope: &str, code: &str, body: &str, expected: &[u8], clause: &str) {
    let f = Fixture::new(scope);
    f.source("Cargo.toml", "[workspace]\nmembers = [\"provider\", \"application\"]\nresolver = \"3\"\n");
    f.source("provider/Cargo.toml", "[package]\nname = \"typed-schema\"\nversion = \"0.1.0\"\nedition = \"2024\"\n");
    let provider = ["#![no_std]\npub struct Token;\npub trait Access {\n    type Borrowed<'a> where Self: 'a;\n}\nimpl Access for Token {\n    type Borrowed<'r> = &'r u32", clause, ";\n}\n", code].concat();
    f.source("provider/src/lib.rs", &provider);
    f.source("application/Cargo.toml", "[package]\nname = \"projection-app\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[dependencies]\napi = { package = \"typed-schema\", path = \"../provider\" }\n");
    let source = f.source("application/src/main.rs", &format!(
        "use api::{{Access, Token}};\nfn value(input: <Token as Access>::Borrowed<'_>) -> u32 {{ {body} }}\nfn main() {{ println!(\"{{}}\", value(&17)); }}\n"
    ));
    let request = ["check", "--offline", "-p", "projection-app", "--message-format=json"];
    let check = |label| f.succeeds(label, f.native_cargo().args(request));
    let first = check("check");
    let metadata = first.stdout.split(|&byte| byte == b'\n').find_map(|line| {
        let record = serde_json::from_slice::<serde_json::Value>(line).ok()?;
        if record["reason"] != "compiler-artifact" || record["target"]["name"] != "typed_schema" {
            return None;
        }
        record["filenames"].as_array()?.iter().filter_map(|path| path.as_str())
            .find(|path| path.ends_with(".rmeta")).map(PathBuf::from)
    }).expect("native provider metadata artifact");
    let oracle = std::env::var_os("LUSTR_TEST_ORACLE").expect("independent LUSTR_TEST_ORACLE");
    let original = |label| f.invoke(label, Command::new(&oracle).env_remove("LD_LIBRARY_PATH").current_dir(&f.root)
        .args(["--edition=2024", "--crate-name", "projection_reader", "--emit=metadata"])
        .arg(&source).arg("--extern").arg(format!("api={}", metadata.display()))
        .arg("-o").arg(f.root.join("independent-reader.rmeta")));
    assert!(original("original-reader").status.success());
    let changed_provider = provider.replace("&'r u32", "&'r u64");
    f.source("provider/src/lib.rs", &changed_provider);
    let changed = f.invoke("changed-assignment", f.native_cargo().args(request));
    assert_eq!(changed.status.code(), Some(101));
    assert!(changed.stdout.split(|&byte| byte == b'\n')
        .filter_map(|line| serde_json::from_slice::<serde_json::Value>(line).ok())
        .any(|record| record["reason"] == "compiler-message" && record["message"]["code"]["code"] == "L0110"));
    let changed = original("original-reader-changed");
    assert_eq!(changed.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&changed.stderr).contains("E0308"));
    f.source("provider/src/lib.rs", &provider);
    check("repair");
    assert!(original("original-reader-repair").status.success());

    let build = f.succeeds("build", f.native_cargo().args([
        "build", "--offline", "-p", "projection-app", "--message-format=json",
    ]));
    let artifacts = build.stdout.split(|&byte| byte == b'\n').find_map(|line| {
        let record = serde_json::from_slice::<serde_json::Value>(line).ok()?;
        if record["reason"] != "compiler-artifact" || record["target"]["name"] != "typed_schema" {
            return None;
        }
        Some(record["filenames"].as_array()?.iter().filter_map(|path| path.as_str())
            .map(PathBuf::from).collect::<Vec<_>>())
    }).expect("native provider link artifacts");
    let independent = f.root.join("independent-linked-reader");
    let mut link = Command::new(&oracle);
    link.env_remove("LD_LIBRARY_PATH").current_dir(&f.root)
        .args(["--edition=2024", "--crate-name", "projection_reader"])
        .arg(&source).arg("-o").arg(&independent);
    for extension in ["rlib", "rmeta"] {
        let artifact = artifacts.iter().find(|path| path.extension().is_some_and(|ext| ext == extension))
            .expect("matching native provider artifact");
        link.arg("--extern").arg(format!("api={}", artifact.display()));
    }
    f.succeeds("original-reader-link", &mut link);
    let ran = f.succeeds("original-reader-run", &mut Command::new(independent));
    assert_eq!(ran.stdout, expected);

    let run = ["run", "--offline", "--quiet", "-p", "projection-app"];
    assert_eq!(f.succeeds("run", f.native_cargo().args(run)).stdout, ran.stdout);
    let binary = f.root.join("target/debug/projection-app");
    let valid = std::fs::read(&binary).unwrap();
    f.source("provider/src/lib.rs", &changed_provider);
    let rejected = f.invoke("changed-assignment-link", f.native_cargo().args(run));
    assert_eq!(rejected.status.code(), Some(101));
    assert!(String::from_utf8_lossy(&rejected.stderr).contains("L0110"));
    assert!(rejected.stdout.is_empty());
    assert_eq!(std::fs::read(&binary).unwrap(), valid);
    f.source("provider/src/lib.rs", &provider);
    assert_eq!(f.succeeds("repaired-link", f.native_cargo().args(run)).stdout, ran.stdout);
}


#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
fn assert_linked_provider_workspace(scope: &str, library_source: &str) {
    let f = Fixture::new(scope);
    f.source("Cargo.toml", "[workspace]\nmembers = [\"provider\", \"application\"]\nresolver = \"3\"\n");
    f.source("provider/Cargo.toml", "[package]\nname = \"debug-provider\"\nversion = \"0.1.0\"\nedition = \"2024\"\n");
    f.source("provider/src/lib.rs", library_source);
    f.source("application/Cargo.toml", "[package]\nname = \"debug-application\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[dependencies]\ndebug-provider = { path = \"../provider\" }\n");
    let source = f.source("application/src/main.rs", "fn main() { let answer = debug_provider::evaluate(12); println!(\"{answer}\"); }\n");
    f.succeeds("check", f.command("cargo").args(["check", "--offline", "-p", "debug-application"]).env_remove("CARGO_PROFILE_DEV_DEBUG"));
    let build = f.succeeds("build", f.command("cargo").args(["build", "--offline", "-p", "debug-application", "--message-format=json"]).env_remove("CARGO_PROFILE_DEV_DEBUG"));
    let mut artifacts = std::collections::BTreeMap::new();
    for line in build.stdout.split(|&byte| byte == b'\n') {
        let Ok(record) = serde_json::from_slice::<serde_json::Value>(line) else { continue };
        if record["reason"] == "compiler-artifact" && record["target"]["name"] == "debug_provider" {
            for path in record["filenames"].as_array().unwrap().iter().filter_map(|value| value.as_str()) {
                let path = PathBuf::from(path);
                if let Some(extension) = path.extension().and_then(|ext| ext.to_str()) {
                    artifacts.insert(extension.to_owned(), path);
                }
            }
        }
    }
    let native = f.root.join("target/debug/debug-application");
    let run = ["run", "--offline", "--quiet", "-p", "debug-application"];
    let ran = f.succeeds("run", f.command("cargo").args(run).env_remove("CARGO_PROFILE_DEV_DEBUG"));
    assert_eq!(ran.stdout, b"5\n");
    let dwarf = f.succeeds("dwarf", Command::new("readelf").arg("--debug-dump=info").arg(&native));
    let dwarf = String::from_utf8_lossy(&dwarf.stdout);
    for required in ["provider/src/lib.rs", "): evaluate", "): shift", "): input"] {
        assert!(dwarf.contains(required), "missing Rust library DWARF evidence {required}");
    }
    let oracle = std::env::var_os("LUSTR_TEST_ORACLE").expect("independent LUSTR_TEST_ORACLE");
    let independently_linked = f.root.join("independent-rust-consumer");
    let mut command = Command::new(oracle);
    command.env_remove("LD_LIBRARY_PATH").current_dir(&f.root).args(["--edition=2024", "--crate-name", "consumer"])
        .arg(source).arg("-o").arg(&independently_linked);
    for kind in ["rlib", "rmeta"] {
        command.arg("--extern").arg(format!("debug_provider={}", artifacts[kind].display()));
    }
    f.succeeds("independent-link", &mut command);
    assert_eq!(f.succeeds("independent-run", &mut Command::new(independently_linked)).stdout, ran.stdout);

    let edited = "#![no_std]\nfn shift(input: u32) -> u32 { input ^ 3 }\npub fn evaluate(input: u32) -> u32 { shift(input) ^ 11 }\n";
    f.source("provider/src/lib.rs", edited);
    let changed = f.succeeds("dependency-body", f.command("cargo").args(run).env_remove("CARGO_PROFILE_DEV_DEBUG"));
    assert_eq!(changed.stdout, b"4\n");
    let valid = std::fs::read(&native).unwrap();
    f.source("provider/src/lib.rs", "#![no_std]\npub fn evaluate(input: u32, mask: u32) -> u32 { input ^ mask }\n");
    let rejected = f.invoke("dependency-signature", f.command("cargo").args(run).env_remove("CARGO_PROFILE_DEV_DEBUG"));
    assert_eq!(rejected.status.code(), Some(101));
    assert!(rejected.stdout.is_empty(), "an invalid executable ran");
    assert!(String::from_utf8_lossy(&rejected.stderr).contains("L0105"));
    assert_eq!(std::fs::read(&native).unwrap(), valid, "an incompatible dependency replaced the last valid executable");
    f.source("provider/src/lib.rs", edited);
    let repaired = f.succeeds("dependency-repair", f.command("cargo").args(run).env_remove("CARGO_PROFILE_DEV_DEBUG"));
    assert_eq!(repaired.stdout, changed.stdout);
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT, Clang and ELF tools"]
fn default_cargo_debug_records_native_enum_variants() {
    let f = Fixture::new("debug-enum");
    f.source("Cargo.toml", "[package]\nname = \"debug-enum\"\nversion = \"0.1.0\"\nedition = \"2024\"\n");
    f.source("src/main.rs", r#"
#[repr(i8)]
enum Event {
    Idle = -7,
    Value { code: u32, delta: i16 } = 3,
    Tuple(i64) = 11,
}
enum Link<'a> {
    End,
    Next(&'a Link<'a>),
}
fn observe(event: &Event, link: &Link<'_>) -> i64 {
    let selected = match *event {
        Event::Idle => -7,
        Event::Value { code, delta } => i64::from(code) + i64::from(delta),
        Event::Tuple(value) => value,
    };
    selected + match link { Link::End => 0, Link::Next(_) => 1 }
}
fn main() {
    let end = Link::End;
    let next = Link::Next(&end);
    println!("{}", observe(&Event::Idle, &end));
    println!("{}", observe(&Event::Value { code: 43, delta: -2 }, &next));
    println!("{}", observe(&Event::Tuple(11), &end));
}
"#);
    let ran = f.succeeds("run", f.command("cargo").args(["run", "--offline", "--quiet"]).env_remove("CARGO_PROFILE_DEV_DEBUG"));
    assert_eq!(ran.stdout, b"-7\n42\n11\n");
    let executable = f.root.join("target/debug/debug-enum");
    let dwarf = f.succeeds("dwarf", Command::new("readelf").arg("--debug-dump=info").arg(executable));
    let dwarf = String::from_utf8_lossy(&dwarf.stdout);
    for required in ["DW_TAG_variant_part", "): Idle", "): Value", "): Tuple", "): code", "): delta", "): Next"] {
        assert!(dwarf.contains(required), "missing Rust DWARF evidence {required}");
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and Clang"]
fn ordinary_cargo_links_a_transitive_native_library() {
    let f = Fixture::new("transitive-native-link");
    f.source("Cargo.toml", "[workspace]\nmembers = [\"provider\", \"middle\", \"application\"]\nresolver = \"3\"\n");
    f.source("provider/Cargo.toml", "[package]\nname = \"value-provider\"\nversion = \"0.1.0\"\nedition = \"2024\"\n");
    f.source("provider/src/lib.rs", "#![no_std]\npub fn encode(value: u32) -> u32 {\n    let offset = value ^ 3;\n    offset ^ 10\n}\n");
    f.source("middle/Cargo.toml", "[package]\nname = \"value-mapping\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[dependencies]\nupstream_value = { package = \"value-provider\", path = \"../provider\" }\n");
    f.source("middle/src/lib.rs", "#![no_std]\npub fn map(value: u32) -> u32 { upstream_value::encode(value) ^ 6 }\n");
    f.source("application/Cargo.toml", "[package]\nname = \"value-display\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[dependencies]\nvalue-mapping = { path = \"../middle\" }\n");
    let application = "fn main() { let mapped = value_mapping::map(12); println!(\"{mapped}\"); }\n";
    f.source("application/src/main.rs", application);

    f.succeeds("check", f.command("cargo").args(["check", "--offline", "--workspace"]));
    let run = ["run", "--offline", "--quiet", "-p", "value-display"];
    let cold = f.succeeds("run", f.command("cargo").args(run));
    assert_eq!(cold.stdout, b"3\n");
    let binary = f.root.join("target/debug/value-display");
    let initial = std::fs::read(&binary).unwrap();

    f.source("application/src/main.rs", "fn main() { let mapped = value_provider::encode(12); println!(\"{mapped}\"); }\n");
    let rejected = f.invoke("hidden-extern", f.command("cargo").args(run));
    assert_eq!(rejected.status.code(), Some(101));
    assert!(String::from_utf8_lossy(&rejected.stderr).contains("value_provider"));
    assert!(rejected.stdout.is_empty());
    assert_eq!(std::fs::read(&binary).unwrap(), initial);

    f.source("application/src/main.rs", application);
    f.source("provider/src/lib.rs", "#![no_std]\npub fn encode(value: u32) -> u32 {\n    let offset = value ^ 3;\n    offset ^ 11\n}\n");
    let edited = f.succeeds("transitive-edit", f.command("cargo").args(run));
    assert_eq!(edited.stdout, b"2\n");

    // BitOr binds less tightly than BitXor, so removing the parentheses
    // changes the result and would make the application print 11.
    f.source("provider/src/lib.rs", "#![no_std]\npub fn encode(value: u32) -> u32 { (value | 3) ^ 10 }\n");
    let grouped = f.succeeds("transitive-grouped-operand", f.command("cargo").args(run));
    assert_eq!(grouped.stdout, b"3\n");
    let optimized = f.succeeds("transitive-optimized", f.command("cargo").args(run).arg("--release"));
    assert_eq!(optimized.stdout, grouped.stdout);
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and Clang"]
fn ordinary_cargo_uses_the_outer_lock_for_path_dependencies() {
    let f = Fixture::new("cargo-outer-lock");
    f.source("Cargo.toml", r#"
[package]
name = "outer-lock"
version = "0.1.0"
edition = "2024"

[dependencies]
locked-provider = { path = "provider" }
"#);
    f.source("provider/Cargo.toml", r#"
[package]
name = "locked-provider"
version = "0.1.0"
edition = "2024"
"#);
    f.source("provider/src/lib.rs", "#![no_std]\npub fn value(input: u32) -> u32 { input ^ 15 }\n");
    f.source("src/main.rs", "fn main() { let value = locked_provider::value(12); println!(\"{value}\"); }\n");
    f.succeeds("lockfile", f.command("cargo").args(["generate-lockfile", "--offline"]));
    let lock = f.root.join("Cargo.lock");
    let initial = std::fs::read(&lock).unwrap();
    assert!(!f.root.join("provider/Cargo.lock").exists());

    f.succeeds("frozen-check", f.command("cargo").args(["check", "--frozen"]));
    let built = f.succeeds("frozen-run", f.command("cargo").args(["run", "--frozen", "--quiet"]));
    assert_eq!(built.stdout, b"3\n");
    assert_eq!(std::fs::read(lock).unwrap(), initial);
    assert!(!f.root.join("provider/Cargo.lock").exists());
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and Clang"]
fn ordinary_cargo_uses_generated_build_script_inputs() {
    let f = Fixture::new("cargo-generated-input");
    f.source("Cargo.toml", "[package]\nname = \"generated-value\"\nedition = \"2024\"\nversion = \"0.1.0\"\n");
    f.source("build.rs", r#"
fn main() {
    let output = std::env::var("OUT_DIR").unwrap();
    let source = std::fs::read_to_string("value.txt").unwrap();
    let destination = format!("{output}/generated.rs");
    std::fs::write(destination, source).unwrap();
    println!("cargo::rerun-if-changed=value.txt");
    println!("cargo::rustc-env=BUILD_LABEL=generated");
}
"#);
    f.source("src/main.rs", r#"
mod generated {
    include!(concat!(env!("OUT_DIR"), "/generated.rs"));
}

fn main() {
    let label = env!("BUILD_LABEL");
    let value = generated::value();
    println!("{label}:{value}");
}
"#);
    let initial = "pub fn value() -> u32 { 5 }\n";
    f.source("value.txt", initial);
    f.succeeds("lockfile", f.command("cargo").args(["generate-lockfile", "--offline"]));
    f.succeeds("check", f.command("cargo").args(["check", "--frozen"]));
    let run = ["run", "--frozen", "--quiet"];
    let cold = f.succeeds("run", f.command("cargo").args(run));
    assert_eq!(cold.stdout, b"generated:5\n");
    let unchanged = f.succeeds("unchanged", f.command("cargo").args(run));
    assert_eq!(unchanged.stdout, cold.stdout);

    f.source("value.txt", "pub fn value() -> u32 { 7 }\n");
    let edited = f.succeeds("edit", f.command("cargo").args(run));
    assert_eq!(edited.stdout, b"generated:7\n");
    let output = f.root.join("target/debug/generated-value");
    let linked = std::fs::read(&output).unwrap();
    f.source("value.txt", "pub fn value() -> u32 { \"invalid\" }\n");
    let invalid = f.invoke("invalid", f.command("cargo").args(run));
    assert_eq!(invalid.status.code(), Some(101));
    assert!(invalid.stdout.is_empty());
    assert!(String::from_utf8_lossy(&invalid.stderr).contains("generated.rs"));
    assert_eq!(std::fs::read(output).unwrap(), linked);

    f.source("value.txt", initial);
    let repaired = f.succeeds("repair", f.command("cargo").args(run));
    assert_eq!(repaired.stdout, cold.stdout);
    let dep_info = std::fs::read_to_string(f.root.join("target/debug/generated-value.d")).unwrap();
    assert!(dep_info.contains("value.txt") && dep_info.contains("generated.rs"));
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT, LUSTR_TEST_ORACLE and Clang"]
fn ordinary_cargo_preserves_build_script_cfg_across_edits() {
    let f = Fixture::new("cargo-build-cfg");
    f.source("Cargo.toml", "[package]\nname=\"build-cfg\"\nedition=\"2024\"\nversion=\"0.1.0\"\n");
    f.source("build.rs", r#"
fn main() {
    println!("cargo::rerun-if-changed=configuration.txt");
    println!("cargo::rustc-check-cfg=cfg(build_enabled)");
    println!("cargo::rustc-check-cfg=cfg(declared_but_unset)");
    println!("cargo::rustc-check-cfg=cfg(build_mode, values(\"fast\", \"safe\", \"invalid\"))");
    let flags = std::fs::read_to_string("configuration.txt").unwrap();
    print!("{flags}");
}
"#);
    f.source("src/main.rs", r#"
#[cfg(all(build_enabled, build_mode = "fast", build_mode = "safe"))]
fn selected() -> u32 { 41 }
#[cfg(not(all(build_enabled, build_mode = "fast", build_mode = "safe")))]
fn selected() -> u32 { 42 }
#[cfg(build_mode = "invalid")]
fn invalid() -> u32 { "invalid body must be rejected" }
#[cfg(declared_but_unset)]
fn not_enabled_by_declaration() -> u32 { "must remain disabled" }
fn main() {
    let mode = cfg!(build_mode = "fast");
    let unset = cfg!(declared_but_unset);
    let value = selected();
    println!("{value}:{mode}:{unset}");
}
"#);
    let oracle = std::env::var_os("LUSTR_TEST_ORACLE").expect("independent LUSTR_TEST_ORACLE");
    let target = |original: bool| f.root.join(if original { "original-target" } else { "target" });
    let command = |original: bool| {
        let mut command = f.command("cargo");
        command.env("CARGO_TARGET_DIR", target(original));
        if original { command.env("RUSTC", &oracle); }
        command
    };
    f.succeeds("lockfile", command(false).args(["generate-lockfile", "--offline"]));
    let initial = "cargo::rustc-cfg=build_enabled\ncargo::rustc-cfg=build_mode=\"fast\"\ncargo::rustc-cfg=build_mode=\"safe\"\n";
    for (state, flags, expected) in [
        ("cold", initial, Some(b"41:true:false\n".as_slice())),
        ("edited", "cargo::rustc-cfg=build_mode=\"safe\"\n", Some(b"42:false:false\n".as_slice())),
        ("invalid", "cargo::rustc-cfg=build_mode=\"invalid\"\n", None),
        ("repaired", initial, Some(b"41:true:false\n".as_slice())),
    ] {
        f.source("configuration.txt", flags);
        for (compiler, original) in [("native", false), ("original", true)] {
            let name = format!("{compiler}-{state}");
            let mut command = command(original);
            command.args(["run", "--quiet", "--frozen"]);
            if let Some(expected) = expected {
                assert_eq!(f.succeeds(&name, &mut command).stdout, expected);
            } else {
                let executable = target(original).join("debug/build-cfg");
                let before = std::fs::read(&executable).unwrap();
                let result = f.invoke(&name, &mut command);
                assert_eq!(result.status.code(), Some(101));
                assert!(result.stdout.is_empty());
                assert!(String::from_utf8_lossy(&result.stderr).contains("invalid body must be rejected"));
                assert_eq!(std::fs::read(executable).unwrap(), before);
            }
        }
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT, LUSTR_TEST_ORACLE and Clang"]
fn ordinary_cargo_uses_the_same_cfg_flags_for_discovery_and_compilation() {
    let f = Fixture::new("cargo-cfg-discovery");
    let oracle = std::env::var_os("LUSTR_TEST_ORACLE").expect("independent LUSTR_TEST_ORACLE");
    let flags = ["--cfg", "from_cargo_flags", "--cfg=chosen_mode=\"fast\"",
        "--check-cfg", "cfg(from_cargo_flags)", "--check-cfg=cfg(chosen_mode, values(\"fast\"))"];
    for (name, mut compiler) in [("native", f.command("rustc")), ("original", Command::new(&oracle))] {
        let facts = f.succeeds(&format!("{name}-query"), compiler.current_dir(&f.root)
            .env_remove("LD_LIBRARY_PATH").args(["--print", "cfg"]).args(flags)).stdout;
        let facts = std::str::from_utf8(&facts).unwrap();
        assert!(facts.lines().any(|line| line == "from_cargo_flags"));
        assert!(facts.lines().any(|line| line == "chosen_mode=\"fast\""));
    }
    for (name, mut compiler) in [("native", f.command("rustc")), ("original", Command::new(&oracle))] {
        let output = f.invoke(&format!("{name}-invalid-query"), compiler.current_dir(&f.root)
            .env_remove("LD_LIBRARY_PATH").args(["--print", "sysroot", "--print", "cfg", "--cfg", "chosen_mode=bare"]));
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
    }
    f.source("Cargo.toml", "[package]\nname=\"cfg-discovery\"\nversion=\"0.1.0\"\nedition=\"2024\"\n");
    f.source("src/main.rs", r#"
#[cfg(all(from_cargo_flags, chosen_mode = "fast"))]
fn main() { println!("effective cfg"); }
#[cfg(not(all(from_cargo_flags, chosen_mode = "fast")))]
fn main() { let _: i32 = "active cfg flags were lost"; }
"#);
    f.succeeds("lockfile", f.command("cargo").args(["generate-lockfile", "--offline"]));
    for (name, original) in [("native", false), ("original", true)] {
        let mut cargo = f.command("cargo");
        cargo.args(["run", "--quiet", "--frozen"])
            .env("CARGO_ENCODED_RUSTFLAGS", flags.join("\u{1f}"));
        if original {
            cargo.env("RUSTC", &oracle).env("CARGO_TARGET_DIR", f.root.join("original-target"));
        }
        assert_eq!(f.succeeds(&format!("{name}-run"), &mut cargo).stdout, b"effective cfg\n");
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn cargo_discovery_accepts_freestanding_link_settings() {
    let f = Fixture::new("cargo-freestanding-discovery");
    let oracle = std::env::var_os("LUSTR_TEST_ORACLE").expect("independent LUSTR_TEST_ORACLE");
    let query = ["-", "--crate-name", "discovery", "--print=file-names", "--print=crate-name", "--print=cfg"];
    let link = ["-C", "link-arg=-nostdlib", "-Clink-arg=-static", "--codegen=relocation-model=static"];
    for (name, original) in [("native", false), ("original", true)] {
        let command = || {
            let mut compiler = if original { Command::new(&oracle) } else { f.command("rustc") };
            compiler.current_dir(&f.root).env_remove("LD_LIBRARY_PATH").args(query);
            compiler
        };
        let plain = f.succeeds(&format!("{name}-query"), &mut command());
        let configured = f.succeeds(&format!("{name}-with-link-settings"), command().args(link));
        assert_eq!(configured.stdout, plain.stdout);
        let invalid = f.invoke(&format!("{name}-invalid-relocation"), command().arg("-Crelocation-model=invalid"));
        assert!(!invalid.status.success());
        assert!(invalid.stdout.is_empty());
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT, LUSTR_TEST_ORACLE, Clang and binutils"]
fn cargo_freestanding_executable_combines_native_objects_and_rust() {
    let f = Fixture::new("cargo-freestanding-mixed");
    f.source("Cargo.toml", "[package]\nname=\"freestanding\"\nversion=\"0.1.0\"\nedition=\"2024\"\n\n[profile.dev]\npanic=\"abort\"\n");
    let source = r#"#![no_std]
#![no_main]

use core::{arch::asm, panic::PanicInfo};

fn apply_mask(n: u64) -> u64 { n ^ 19 }
fn select_bits(n: u64) -> u64 { n & 63 }

#[unsafe(no_mangle)]
pub extern "C" fn _start() -> ! {
    let transform = core::hint::black_box(apply_mask as fn(u64) -> u64);
    let status = select_bits(transform(57));
    unsafe {
        asm!("syscall", in("rax") 60_u64, in("rdi") status, options(noreturn));
    }
}


#[panic_handler]
fn panic(_: &PanicInfo<'_>) -> ! {
    loop { core::hint::spin_loop(); }
}
"#;
    let original_source = f.source("src/main.rs", source);
    let rust = std::env::var_os("LUSTR_TEST_ORACLE").expect("independent LUSTR_TEST_ORACLE");
    let flags = ["-Clink-arg=-nostdlib", "-Clink-arg=-static", "-Crelocation-model=static"];
    let cargo = |target: &str, original| {
        let mut command = f.command("cargo");
        command.env("CARGO_ENCODED_RUSTFLAGS", flags.join("\u{1f}"))
            .env("CARGO_PROFILE_DEV_DEBUG", "0")
            .env("CARGO_TARGET_DIR", f.root.join(target));
        if original {
            command.env("RUSTC", &rust);
        }
        command
    };
    f.succeeds("lockfile", cargo("mixed", false).args(["generate-lockfile", "--offline"]));
    f.succeeds("check", cargo("mixed", false).args(["check", "--frozen"]));
    for (name, original) in [("mixed", false), ("original", true)] {
        f.succeeds(&format!("{name}-build"), cargo(name, original).args(["build", "--frozen"]));
        let binary = f.root.join(name).join("debug/freestanding");
        let out = f.invoke(&format!("{name}-run"), &mut Command::new(&binary));
        assert_eq!(out.status.code(), Some(42));
        let elf = f.succeeds(&format!("{name}-elf"), Command::new("readelf").args(["-l", "-d"]).arg(&binary));
        let elf = String::from_utf8(elf.stdout).unwrap();
        assert!(!elf.contains("INTERP") && !elf.contains("(NEEDED)"), "{elf}");
        let symbols = f.succeeds(&format!("{name}-symbols"), Command::new("nm").arg(&binary));
        let symbols = String::from_utf8(symbols.stdout).unwrap();
        let native = symbols.lines().filter(|line| line.split_whitespace().last()
            .and_then(|name| name.strip_prefix("f_")).is_some_and(|suffix| {
                suffix.len() == 16 && suffix.bytes().all(|byte| byte.is_ascii_hexdigit())
            })).count();
        assert_eq!(native, if original { 0 } else { 2 }, "{symbols}");
    }
    assert_eq!(std::fs::read_to_string(&original_source).unwrap(), source);
    for (edit, invalid, diagnostic) in [
        ("native-error", source.replace("n ^ 19", "n ^ false"), "src/main.rs:6:"),
        ("rust-error", source.replace("let status =", "let status: u32 ="), "E0308"),
    ] {
        f.source("src/main.rs", &invalid);
        let response = f.invoke(edit, cargo(edit, false).args(["build", "--frozen"]));
        assert_eq!(response.status.code(), Some(101));
        let stderr = String::from_utf8(response.stderr).unwrap();
        assert!(stderr.contains(diagnostic), "{stderr}");
        assert!(!f.root.join(edit).join("debug/freestanding").exists());
    }

    let trace_path = f.root.join("trace.jsonl");
    let binary = f.root.join("mixed/debug/freestanding");
    let build_edit = |name: &str, edited: &str, expected: i32, reused: bool| {
        f.source("src/main.rs", edited);
        let prior = std::fs::read(&trace_path).unwrap();
        let build = f.succeeds(name, cargo("mixed", false).args(["build", "--frozen"]));
        assert_eq!(f.invoke(&format!("{name}-run"), &mut Command::new(&binary)).status.code(), Some(expected));
        let after = std::fs::read(&trace_path).unwrap();
        let added = String::from_utf8_lossy(after.strip_prefix(prior.as_slice()).unwrap());
        assert_eq!(added.contains("\"entry\":\"retained-rust-link\""), reused, "{name}: {added}");
        build
    };
    let edited = source.replace("n ^ 19", "n ^ 18");
    build_edit("native-body-edit", &edited, 43, true);
    let previous = std::fs::read(&binary).unwrap();
    f.source("src/main.rs", &edited.replace("n ^ 18", "n ^ false"));
    let invalid = f.invoke("retained-invalid", cargo("mixed", false).args(["build", "--frozen"]));
    assert_eq!(invalid.status.code(), Some(101));
    assert_eq!(std::fs::read(&binary).unwrap(), previous);

    let signature = edited.replace("fn apply_mask(n: u64) -> u64 { n ^ 18 }",
        "fn apply_mask(n: u64, mask: u64) -> u64 { n ^ mask }")
        .replace("fn(u64) -> u64", "fn(u64, u64) -> u64")
        .replace("transform(57)", "transform(57, 18)");
    build_edit("signature-edit", &signature, 43, false);
    build_edit("next-native-body-edit", &signature.replace("n & 63", "n & 31"), 11, true);

    // A damaged Rust snapshot must take a fresh compilation. The next
    // compatible edit can reuse the replacement created by that build.
    let unit_dirs = f.root.join("mixed/debug/build/freestanding");
    let rlink = std::fs::read_dir(unit_dirs).unwrap().find_map(|unit| {
        std::fs::read_dir(unit.unwrap().path()).ok()?.find_map(|entry| {
            let link = entry.unwrap().path().join("rust.rlink");
            link.is_file().then_some(link)
        })
    }).expect("retained Rust link input");
    std::fs::write(&rlink, b"corrupt snapshot").unwrap();
    build_edit("corrupt-link-input", &signature.replace("n & 63", "n & 15"), 11, false);
    build_edit("repaired-link-input", &signature.replace("n & 63", "n & 47"), 43, true);

    // An include of the root source can observe the changed bytes even
    // though it does not introduce a second real SourceMap file.
    let offset = source.find("n ^ 19").unwrap() + "n ^ 1".len();
    let source_dependency = source.replace("let status =",
        &format!("const SOURCE_STATUS: u64 = (include_bytes!(\"main.rs\")[{offset}] as u64) << 1;\n    let status ="))
        .replace("select_bits(transform(57));", "select_bits(transform(57)) ^ SOURCE_STATUS;");
    build_edit("source-byte-dependency", &source_dependency, 88, false);
    build_edit("source-byte-dependency-edit", &source_dependency.replace("n ^ 19", "n ^ 18"), 91, false);

    let warnings = source.replace("let status =", "let unused = 1;\n    let status =");
    for (name, body, value) in [
        ("warnings", warnings.clone(), 42),
        ("warnings-native-edit", warnings.replace("n ^ 19", "n ^ 18"), 43),
    ] {
        let output = build_edit(name, &body, value, false);
        assert!(String::from_utf8_lossy(&output.stderr).contains("unused variable"));
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT, a C compiler and binutils"]
fn cargo_native_static_exports_link_together_and_preserve_nested_cleanup() {
    let f = Fixture::new("native-static-exports");
    f.source("Cargo.toml", "[workspace]\nresolver='3'\nmembers=['left','right']\n");
    for name in ["left", "right"] {
        f.source(&format!("{name}/Cargo.toml"), &format!(
            "[package]\nname='{name}'\nversion='0.1.0'\nedition='2024'\n[lib]\ncrate-type=['staticlib']\n"));
    }
    f.source("left/src/lib.rs", r#"
use std::cell::Cell;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::rc::Rc;
struct Guard(Rc<Cell<u64>>);
impl Drop for Guard { fn drop(&mut self) { self.0.set(self.0.get() + 1); } }
#[unsafe(no_mangle)]
pub extern "C" fn reset(x: u64) -> u64 {
    let drops = Rc::new(Cell::new(0));
    let outer = catch_unwind(AssertUnwindSafe(|| {
        let _a = Guard(drops.clone());
        let inner = catch_unwind(AssertUnwindSafe(|| {
            let _b = Guard(drops.clone());
            panic!("inner");
        }));
        assert!(inner.is_err());
        assert_eq!(drops.get(), 1);
        panic!("outer");
    }));
    assert!(outer.is_err());
    x + drops.get()
}
#[unsafe(no_mangle)]
pub extern "C" fn base() -> i32 { -7 }
"#);
    let right = r#"#[unsafe(no_mangle)]
pub extern "C" fn adjust(x: u64) -> u64 {
    let failed = std::panic::catch_unwind(|| panic!("right"));
    assert!(failed.is_err());
    x + 1
}"#;
    let main = f.source("main.c", r#"
#include <stdint.h>
#include <signal.h>
static void handle_pipe(int sig) { (void)sig; }
__attribute__((constructor(101))) static void before_load(void) {
    signal(SIGPIPE, handle_pipe);
}
extern uint64_t reset(uint64_t);
extern int32_t base(void);
extern uint64_t adjust(uint64_t);
int main(void) {
    if (signal(SIGPIPE, SIG_DFL) != handle_pipe) return 2;
    for (int i = 0; i != 5; ++i) {
        if (base() != -7 || adjust(reset(39)) != EXPECT) return 1;
    }
    return 0;
}
"#);
    for (step, delta) in [("first", 1), ("edited", 2)] {
        f.source("right/src/lib.rs", &right.replace("x + 1", &format!("x + {delta}")));
        f.succeeds(&format!("{step}-build"), f.native_cargo().args(["build", "--offline", "--workspace"]));
        let path = f.root.join("target/debug");
        for (name, expected) in [("left", vec!["base", "reset"]), ("right", vec!["adjust"])] {
            let syms = f.succeeds(&format!("{step}-{name}-symbols"), Command::new("nm")
                .args(["--defined-only", "-g"]).arg(path.join(format!("lib{name}.a"))));
            let syms = String::from_utf8(syms.stdout).unwrap();
            let names = syms.lines().filter_map(|line| line.split_whitespace().nth(2)).collect::<Vec<_>>();
            assert_eq!(names, expected);
        }
        let dwarf = f.succeeds(&format!("{step}-dwarf"), Command::new("readelf")
            .arg("--debug-dump=info").arg(path.join("libleft.a")));
        assert!(String::from_utf8_lossy(&dwarf.stdout).contains("RcInner<Cell<u64>>"));
        let exe = f.root.join(format!("client-{step}"));
        f.succeeds(&format!("{step}-link"), Command::new("cc").arg(&main)
            .arg(format!("-DEXPECT={}", 41 + delta)).arg("-L").arg(&path)
            .args(["-lleft", "-lright", "-lm", "-ldl", "-pthread", "-o"]).arg(&exe));
        let ran = f.succeeds(&format!("{step}-run"), &mut Command::new(exe));
        let stderr = String::from_utf8_lossy(&ran.stderr);
        assert_eq!(stderr.matches("inner").count(), 5, "{stderr}");
        assert_eq!(stderr.matches("outer").count(), 5, "{stderr}");
        assert_eq!(stderr.lines().filter(|line| *line == "right").count(), 5, "{stderr}");
    }
    f.source("right/src/lib.rs", &right.replace("x + 1", "false"));
    let bad = f.invoke("bad-export", f.native_cargo().args(["check", "--offline", "--workspace"]));
    assert_eq!(bad.status.code(), Some(101));
    assert!(String::from_utf8_lossy(&bad.stderr).contains("E0308"));
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT, LUSTR_TEST_ORACLE and binutils"]
fn cargo_static_library_combines_native_objects_with_rust_async_code() {
    let f = Fixture::new("cargo-mixed-static-library");
    f.source("Cargo.toml", "[package]\nname=\"entrypoints\"\nedition=\"2024\"\nversion=\"0.1.0\"\n\n[lib]\ncrate-type=[\"staticlib\"]\n");
    let source = r#"
use std::{future::Future, pin::pin, task::{Context, Poll, Waker}};

fn apply_mask(input: u64) -> u64 { input ^ 19 }

async fn compute(input: u64) -> u64 {
    let apply = std::hint::black_box(apply_mask as fn(u64) -> u64);
    let value = std::future::ready(input).await;
    apply(value)
}

#[unsafe(no_mangle)]
pub extern "C" fn evaluate(input: u64) -> u64 {
    let mut task = pin!(compute(input));
    let mut context = Context::from_waker(Waker::noop());
    match task.as_mut().poll(&mut context) {
        Poll::Ready(value) => value,
        Poll::Pending => unreachable!(),
    }
}
"#;
    let source_path = f.source("src/lib.rs", source);
    let consumer = f.source("consumer.rs", r#"
#[link(name = "entrypoints", kind = "static")]
unsafe extern "C" {
    safe fn evaluate(input: u64) -> u64;
}
fn main() { assert_eq!(evaluate(57), 42); }
"#);
    let rust = std::env::var_os("LUSTR_TEST_ORACLE").expect("independent LUSTR_TEST_ORACLE");
    let cargo = |name: &str, original: bool, debug: &str| {
        let mut command = f.command("cargo");
        command.env("CARGO_TARGET_DIR", f.root.join(name)).env("CARGO_PROFILE_DEV_DEBUG", debug);
        if original {
            command.env("RUSTC", &rust);
        }
        command
    };
    f.succeeds("lockfile", cargo("mixed", false, "0").args(["generate-lockfile", "--offline"]));
    f.succeeds("default-check", cargo("default", false, "2").args(["check", "--frozen"]));
    let extended = format!("{source}\nmod extra {{\x0bpub fn original_whitespace() {{}} }}\n/*{}*/\n",
        ".".repeat(2 * 1024 * 1024));
    for (name, original, debug, expected, contents) in [
        ("mixed", false, "0", 1, source),
        ("original", true, "0", 0, source),
        ("default", false, "2", 1, source),
        ("mixed-extended", false, "0", 1, extended.as_str()),
        ("original-extended", true, "0", 0, extended.as_str()),
    ] {
        f.source("src/lib.rs", contents);
        f.succeeds(&format!("{name}-build"), cargo(name, original, debug).args(["build", "--frozen"]));
        let dir = f.root.join(name).join("debug");
        let lib = dir.join("libentrypoints.a");
        let symbols = f.succeeds(&format!("{name}-symbols"), Command::new("nm").arg("--defined-only").arg(&lib));
        let symbols = String::from_utf8(symbols.stdout).unwrap();
        let native = symbols.lines().filter(|line| line.split_whitespace().last()
            .and_then(|name| name.strip_prefix("f_")).is_some_and(|suffix| {
                suffix.len() == 16 && suffix.bytes().all(|byte| byte.is_ascii_hexdigit())
            })).count();
        assert_eq!(native, expected);
        let exe = f.root.join(format!("{name}-consumer"));
        f.succeeds(&format!("{name}-consumer"), Command::new(&rust)
            .current_dir(&f.root).env_remove("LD_LIBRARY_PATH").arg("--edition=2024")
            .arg(&consumer).arg("-L").arg(format!("native={}", dir.display())).arg("-o").arg(&exe));
        f.succeeds(&format!("{name}-run"), &mut Command::new(exe));
        assert_eq!(std::fs::read_to_string(&source_path).unwrap(), contents);
    }
    for (name, invalid, diagnostic) in [
        ("native-error", source.replace("input ^ 19", "input ^ false"), "src/lib.rs:4:"),
        ("rust-error", source.replace("-> u64 {\n    let apply", "-> u32 {\n    let apply"), "E0308"),
    ] {
        f.source("src/lib.rs", &invalid);
        let result = f.invoke(name, cargo(name, false, "0").args(["build", "--frozen"]));
        assert_eq!(result.status.code(), Some(101));
        let stderr = String::from_utf8(result.stderr).unwrap();
        assert!(stderr.contains(diagnostic), "{stderr}");
        assert!(!f.root.join(name).join("debug/libentrypoints.a").exists());
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT, LUSTR_TEST_ORACLE and Clang"]
fn rustc_consumes_a_rust_archive_with_embedded_metadata() {
    let f = Fixture::new("embedded-extern");
    let manifest = f.source("Cargo.toml", "[package]\nname=\"application\"\nedition=\"2024\"\nversion=\"0.1.0\"\n");
    f.source("provider.rs", "#![no_std]\npub fn doubled(n: u64) -> u64 { n.wrapping_mul(2) }\n");
    f.source("src/main.rs", r#"
fn main() {
    let answer = provider_alias::doubled(21);
    println!("{answer}");
}
"#);
    let oracle = std::env::var_os("LUSTR_TEST_ORACLE").expect("independent LUSTR_TEST_ORACLE");
    let oracle_command = || {
        let mut command = Command::new(&oracle);
        command.current_dir(&f.root).env_remove("LD_LIBRARY_PATH");
        command
    };
    let archive = f.root.join("libprovider.rlib");
    let provider = |embedding: &str| {
        let mut command = oracle_command();
        command.args(["--crate-name", "provider", "--crate-type=rlib", "--edition=2024", "-Cembed-bitcode=no"])
            .arg(format!("-Zembed-metadata={embedding}")).args(["--emit=link", "provider.rs", "-o"]).arg(&archive);
        command
    };
    f.succeeds("original-provider", &mut provider("yes"));
    assert!(!f.root.join("libprovider.rmeta").exists());

    let compiler = |original: bool, out: &Path| {
        let mut command = if original { oracle_command() } else { f.command("rustc") };
        command.env("CARGO_MANIFEST_PATH", &manifest).env("CARGO_CRATE_NAME", "application").env("CARGO_BIN_NAME", "application");
        command.args(["--crate-name", "application", "--crate-type=bin", "--edition=2024",
            "-Cmetadata=embedded", "-Cembed-bitcode=no", "--emit=dep-info,metadata", "--out-dir"]).arg(out)
            .arg("--extern").arg(format!("provider_alias={}", archive.display())).arg("src/main.rs");
        command
    };
    let target = |original| f.root.join(if original { "original-target" } else { "target" });
    let cargo = |original| {
        let mut command = f.command("cargo");
        command.env("CARGO_TARGET_DIR", target(original));
        if original { command.env("RUSTC", &oracle); }
        command.args(["rustc", "--quiet", "--frozen", "--", "--extern"])
            .arg(format!("provider_alias={}", archive.display()));
        command
    };
    f.succeeds("lockfile", f.command("cargo").args(["generate-lockfile", "--offline"]));
    for (name, original) in [("native", false), ("original", true)] {
        let out = f.root.join(name);
        std::fs::create_dir(&out).unwrap();
        f.succeeds(&format!("{name}-check"), &mut compiler(original, &out));
        assert!(out.join("libapplication.rmeta").is_file());
        f.succeeds(&format!("{name}-link"), &mut cargo(original));
        let ran = f.succeeds(&format!("{name}-run"), &mut Command::new(target(original).join("debug/application")));
        assert_eq!(ran.stdout, b"42\n");
        assert!(!f.root.join("libprovider.rmeta").exists());
    }

    let plain = f.source("src/plain-tool.rs", r#"
fn main() {
    let answer = provider_alias::doubled(21);
    println!("{}:{answer}", module_path!());
}
"#);
    for (label, mut command) in [("native", f.command("rustc")), ("original", oracle_command())] {
        let directory = f.root.join(format!("{label} direct"));
        std::fs::create_dir(&directory).unwrap();
        let out = directory.join("tool with spaces");
        command.env("CARGO_MANIFEST_PATH", &manifest)
            .args(["--edition=2024", "--color=never", "src/plain-tool.rs", "--extern"])
            .arg(format!("provider_alias={}", archive.display())).arg("-o").arg(&out);
        f.succeeds(&format!("{label}-direct"), &mut command);
        assert_eq!(std::fs::read_dir(&directory).unwrap().count(), 1);
        assert_eq!(f.succeeds(&format!("{label}-direct-run"), &mut Command::new(out)).stdout, b"plain_tool:42\n");
    }
    let plain_bytes = std::fs::read(&plain).unwrap();
    let collision = f.invoke("native-direct-output-alias", f.command("rustc")
        .args(["--edition=2024", "src/plain-tool.rs", "--extern"])
        .arg(format!("provider_alias={}", archive.display())).args(["-o", "src/../src/plain-tool.rs"]));
    assert!(!collision.status.success());
    assert_eq!(std::fs::read(&plain).unwrap(), plain_bytes);

    let stdin = f.source("stdin.txt", r#"
fn main() {
    let answer = provider_alias::doubled(21);
    println!("{}:{}:{answer}", file!(), module_path!());
}
"#);
    let document = f.source("src/doc-source.rs", "// Rustdoc supplies the generated bytes over stdin.\n");
    for (label, original) in [("native", false), ("original", true)] {
        for (source, path) in [("anonymous", None), ("document", Some(&document))] {
            let out = f.root.join(format!("{label}-{source}-stdin"));
            let mut command = if original { oracle_command() } else { f.command("rustc") };
            command.args(["--edition=2024", "--color=never", "-"])
                .arg("--extern").arg(format!("provider_alias={}", archive.display())).arg("-o").arg(&out)
                .stdin(std::process::Stdio::from(std::fs::File::open(&stdin).unwrap()));
            if let Some(path) = path {
                command.env("UNSTABLE_RUSTDOC_TEST_PATH", path).env("UNSTABLE_RUSTDOC_TEST_LINE", "24");
            }
            f.succeeds(&format!("{label}-{source}-stdin-link"), &mut command);
            let display = path.map_or_else(|| "<anon>".into(), |path| path.to_string_lossy());
            let expected = format!("{display}:rust_out:42\n");
            assert_eq!(f.succeeds(&format!("{label}-{source}-stdin-run"), &mut Command::new(out)).stdout, expected.as_bytes());
        }
    }
    assert!(!f.root.join("<anon>").exists());

    let doctest = f.source("doc-example.rs", r#"
#![doc(test(no_crate_inject))]
/// An example linked with the independently compiled provider.
///
/// ```standalone_crate
/// assert_eq!(provider_alias::doubled(21), 42);
/// ```
///
/// ```no_run,standalone_crate
/// let _ = provider_alias::doubled(21);
/// panic!("a no_run example must not execute");
/// ```
pub fn example() {}
"#);
    let rustdoc = PathBuf::from(&oracle).with_file_name("rustdoc");
    let trace = f.root.join("rustdoc-builder-trace.jsonl");
    let result = f.succeeds("pinned-rustdoc-native-builder", Command::new(rustdoc).current_dir(&f.root)
        .env_remove("LD_LIBRARY_PATH").env_remove("RUSTC_BOOTSTRAP").env("LUSTR_TRACE_PATH", &trace)
        .args(["--test", "--edition=2024", "-Zunstable-options", "--test-builder"])
        .arg(f.package.join("bin/rustc")).arg("--extern")
        .arg(format!("provider_alias={}", archive.display())).arg(&doctest));
    assert!(String::from_utf8_lossy(&result.stdout).contains("2 passed"));
    let trace = std::fs::read_to_string(trace).unwrap();
    assert_eq!(trace.lines().filter(|line| *line == r#"{"engine":"lust","entry":"stdin"}"#).count(), 2);
    assert!(trace.lines().all(|line| !line.contains("integration-unimplemented")));

    let executable = target(false).join("debug/application");
    let before = std::fs::read(&executable).unwrap();
    std::fs::rename(&archive, f.root.join("original-provider.rlib")).unwrap();
    f.succeeds("original-provider-stub", &mut provider("no"));
    assert!(!f.root.join("libprovider.rmeta").exists());
    // Force a fresh compiler request through Cargo for the negative archives.
    let app = f.root.join("src/main.rs");
    let text = std::fs::read_to_string(&app).unwrap();
    std::fs::write(&app, format!("{text}\n// Stub archive check\n")).unwrap();
    for (label, original) in [("native", false), ("original", true)] {
        let output = f.invoke(&format!("{label}-missing-embedded-metadata"),
            &mut cargo(original));
        assert!(!output.status.success());
    }
    assert_eq!(std::fs::read(&executable).unwrap(), before);
    std::fs::rename(&archive, f.root.join("stub-provider.rlib")).unwrap();
    std::fs::write(&archive, b"invalid Rust archive").unwrap();
    let output = f.invoke("native-corrupt-archive", &mut cargo(false));
    assert!(!output.status.success());
    assert_eq!(std::fs::read(&executable).unwrap(), before);
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT, LUSTR_TEST_ORACLE and Clang"]
fn rustc_resolves_transitive_rust_archives_without_metadata_sidecars() {
    let f = Fixture::new("transitive-embedded-extern");
    let dependencies = f.root.join("deps");
    std::fs::create_dir(&dependencies).unwrap();
    f.source("leaf.rs", "#![no_std]\npub fn doubled(x: u64) -> u64 { x.wrapping_mul(2) }\n");
    f.source("provider.rs", "#![no_std]\npub fn run(x: u64) -> u64 { leaf::doubled(x) }\n");
    f.source("main.rs", "fn main() { let value = provider::run(21); println!(\"{value}\"); }\n");
    let oracle = std::env::var_os("LUSTR_TEST_ORACLE").expect("independent LUSTR_TEST_ORACLE");
    let original = || {
        let mut command = Command::new(&oracle);
        command.current_dir(&f.root).env_remove("LD_LIBRARY_PATH");
        command
    };
    let library = |name: &str| {
        let mut command = original();
        command.args(["--crate-name", name, "--crate-type=rlib", "--edition=2024",
            "-Cembed-bitcode=no", "-Zembed-metadata=yes", "--emit=link", "-o"])
            .arg(dependencies.join(format!("lib{name}.rlib"))).arg(format!("{name}.rs"));
        command
    };
    let leaf = format!("leaf={}", dependencies.join("libleaf.rlib").display());
    let provider = format!("provider={}", dependencies.join("libprovider.rlib").display());
    f.succeeds("original-leaf", &mut library("leaf"));
    f.succeeds("original-provider", library("provider").args(["--extern", &leaf]));
    assert!(!dependencies.join("libprovider.rmeta").exists());
    assert!(!dependencies.join("libleaf.rmeta").exists());

    let executable = |upstream: bool, output: &Path| {
        let mut command = if upstream { original() } else { f.command("rustc") };
        command.args(["--edition=2024", "main.rs", "--extern", &provider, "-L"])
            .arg(format!("dependency={}", dependencies.display())).arg("-o").arg(output);
        command
    };
    for (label, upstream) in [("native", false), ("original", true)] {
        let output = f.root.join(label);
        f.succeeds(&format!("{label}-link"), &mut executable(upstream, &output));
        assert_eq!(f.succeeds(&format!("{label}-app"), &mut Command::new(output)).stdout, b"42\n");
    }

    f.source("leaf.rs", "#![no_std]\npub fn doubled(x: u64) -> u64 { x.wrapping_mul(3) }\n");
    f.succeeds("original-changed-leaf", &mut library("leaf"));
    for (label, upstream) in [("native", false), ("original", true)] {
        let output = f.root.join(label);
        let before = std::fs::read(&output).unwrap();
        let response = f.invoke(&format!("{label}-stale-leaf"), &mut executable(upstream, &output));
        assert!(!response.status.success());
        assert_eq!(std::fs::read(&output).unwrap(), before);
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT, LUSTR_TEST_ORACLE and Clang"]
fn cargo_preserves_original_function_documentation_in_rust_metadata() {
    let f = Fixture::new("documented-library");
    f.source("Cargo.toml", "[package]\nname=\"documented\"\nversion=\"0.1.0\"\nedition=\"2024\"\n");
    f.source("src/lib.rs", r#"
#![no_std]
/// Line documentation from original Rust contains π and 雪.
/** Block documentation from original Rust contains 🦀. */
pub fn flip(value: u64) -> u64 { value ^ 1 }
"#);
    f.source("src/main.rs", "fn main() { let value = documented::flip(42); println!(\"{value}\"); }\n");
    f.succeeds("lockfile", f.command("cargo").args(["generate-lockfile", "--offline"]));
    let build = f.succeeds("native-build", f.command("cargo").args([
        "build", "--frozen", "--message-format=json",
    ]));
    let metadata_path = build.stdout.split(|&byte| byte == b'\n').find_map(|line| {
        let record = serde_json::from_slice::<serde_json::Value>(line).ok()?;
        if record["reason"] != "compiler-artifact" || record["target"]["name"] != "documented" {
            return None;
        }
        record["filenames"].as_array()?.iter().filter_map(|path| path.as_str())
            .find(|path| path.ends_with(".rmeta")).map(PathBuf::from)
    }).expect("actual documented library metadata");
    let app = f.succeeds("native-app", f.command("cargo").args(["run", "--frozen", "--quiet"]));
    assert_eq!(app.stdout, b"43\n");

    let exported = f.source("reexport.rs", "pub use documented::flip;\n");
    let oracle = std::env::var_os("LUSTR_TEST_ORACLE").expect("independent LUSTR_TEST_ORACLE");
    let docs = f.root.join("rendered");
    f.succeeds("original-rustdoc-render", Command::new(PathBuf::from(oracle).with_file_name("rustdoc"))
        .current_dir(&f.root).env_remove("LD_LIBRARY_PATH")
        .args(["--edition=2024", "--crate-name", "reexporter", "--extern"])
        .arg(format!("documented={}", metadata_path.display())).arg("--out-dir").arg(&docs).arg(exported));
    let html = std::fs::read_to_string(docs.join("reexporter/fn.flip.html")).unwrap();
    assert!(html.contains("Line documentation from original Rust contains π and 雪."));
    assert!(html.contains("Block documentation from original Rust contains 🦀."));
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT, LUSTR_TEST_ORACLE and Clang"]
fn cargo_documentation_tests_use_native_link_and_check_requests() {
    let f = Fixture::new("cargo-standalone-doctests");
    f.source("Cargo.toml", "[package]\nname=\"doc_consumer\"\nversion=\"0.1.0\"\nedition=\"2024\"\n");
    f.source("src/lib.rs", r#"
#![no_std]

/// Test the linked library.
///
/// ```standalone_crate
/// assert_eq!(doc_consumer::flip(42), 43);
/// ```
///
/// ```no_run,standalone_crate
/// let value = doc_consumer::flip(42);
/// panic!("no_run executed: {value}");
/// ```
pub fn flip(value: u64) -> u64 { value ^ 1 }
"#);
    let oracle = PathBuf::from(std::env::var_os("LUSTR_TEST_ORACLE").expect("independent LUSTR_TEST_ORACLE"));
    let mut flags = std::ffi::OsString::from("-Zunstable-options\x1f--test-builder\x1f");
    flags.push(f.package.join("bin/rustc"));
    f.succeeds("lockfile", f.command("cargo").args(["generate-lockfile", "--offline"]));
    let installed = f.package.join("bin/rustdoc").is_file();
    let test_doc = || {
        let mut command = f.command("cargo");
        command.env_remove("RUSTDOCFLAGS").env_remove("CARGO_ENCODED_RUSTDOCFLAGS")
            .args(["test", "--doc", "--frozen"]);
        if !installed {
            command.env("RUSTDOC", oracle.with_file_name("rustdoc"))
                .env("CARGO_ENCODED_RUSTDOCFLAGS", &flags);
        }
        command
    };
    let run = f.succeeds("cargo-test-doc", &mut test_doc());
    let output = String::from_utf8(run.stdout).unwrap();
    assert!(output.contains("2 passed; 0 failed"), "{output}");
    let trace = std::fs::read_to_string(f.root.join("trace.jsonl")).unwrap();
    assert_eq!(trace.lines().filter(|line| {
        serde_json::from_str::<serde_json::Value>(line).is_ok_and(|record|
            record["engine"] == "lust" && record["entry"] == "stdin")
    }).count(), 2, "{trace}");

    let build = f.succeeds("cargo-artifacts", f.command("cargo").args([
        "build", "--frozen", "--message-format=json",
    ]));
    let metadata = build.stdout.split(|&byte| byte == b'\n').find_map(|line| {
        let record = serde_json::from_slice::<serde_json::Value>(line).ok()?;
        if record["reason"] != "compiler-artifact" || record["target"]["name"] != "doc_consumer" {
            return None;
        }
        record["filenames"].as_array()?.iter().filter_map(|path| path.as_str())
            .find(|path| path.ends_with(".rmeta")).map(PathBuf::from)
    }).expect("Cargo documentation library metadata");
    let archive = f.root.join("unused").join(metadata.file_name().unwrap()).with_extension("rlib");
    std::fs::create_dir(archive.parent().unwrap()).unwrap();
    std::fs::write(&archive, b"metadata-only requests do not read this archive").unwrap();
    let artifact = f.source("probe.rs", "fn main() { assert_eq!(doc_consumer::flip(42), 43); }\n");
    let request = |upstream: bool, metadata_only: bool, output: &Path| {
        let mut command = if upstream {
            let mut command = Command::new(&oracle);
            command.current_dir(&f.root).env_remove("LD_LIBRARY_PATH");
            command
        } else {
            f.command("rustc")
        };
        command.arg("--edition=2024");
        if metadata_only {
            command.arg("--emit=metadata");
        }
        command.arg("--extern").arg(format!("doc_consumer={}", metadata.display())).arg("--extern")
            .arg(format!("doc_consumer={}", archive.display())).arg(&artifact).arg("-o").arg(output);
        command
    };
    for (name, upstream) in [("native", false), ("original", true)] {
        let output = f.root.join(format!("{name}-checked"));
        f.succeeds(&format!("{name}-unused-archive"), &mut request(upstream, true, &output));
        assert_eq!(std::fs::metadata(output).unwrap().len(), 0);
    }
    std::fs::remove_file(&archive).unwrap();
    for (name, upstream) in [("native", false), ("original", true)] {
        let output = f.root.join(format!("{name}-missing"));
        let observed = f.invoke(&format!("{name}-missing-archive"), &mut request(upstream, true, &output));
        assert!(!observed.status.success());
        assert!(!output.exists());
    }

    // Use the same compiler session and paths when moving from a metadata-only
    // request to a linked executable, and then back to checking.
    std::fs::copy(metadata.with_extension("rlib"), &archive).unwrap();
    let metadata_only = f.root.join("checked");
    f.succeeds("native-check-before-link", &mut request(false, true, &metadata_only));
    let binary = f.root.join("linked");
    f.succeeds("native-link-after-check", &mut request(false, false, &binary));
    f.succeeds("native-run-after-check", &mut Command::new(binary));
    std::fs::write(&archive, b"metadata-only requests do not read this archive").unwrap();
    f.succeeds("native-check-after-link", &mut request(false, true, &metadata_only));

    if installed {
        let source = r#"
#![no_std]
/// ```compile_fail,standalone_crate
/// let _: u8 = doc_consumer::flip(42);
/// ```
pub fn flip(value: u64) -> u64 { value ^ 1 }
"#;
        f.source("src/lib.rs", source);
        let invalid = f.succeeds("installed-rustdoc-invalid-example", &mut test_doc());
        assert!(String::from_utf8_lossy(&invalid.stdout).contains("1 passed; 0 failed"));

        // This is valid Rust outside the initial native subset. Its tag must
        // fail the documentation test, even if Lust would reject the body.
        f.source("src/lib.rs", &source.replace("let _: u8 = doc_consumer::flip(42);",
            "let value = unsafe { std::ptr::read(&42_u64) }; assert_eq!(doc_consumer::flip(value), 43);"));
        let valid = f.invoke("installed-rustdoc-valid-marked-invalid", &mut test_doc());
        assert_eq!(valid.status.code(), Some(101));
        assert!(String::from_utf8_lossy(&valid.stdout).contains("Test compiled successfully"));
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn cargo_builds_a_host_proc_macro_with_the_pinned_compiler() {
    let f = Fixture::new("cargo-host-proc-macro");
    f.source("Cargo.toml", "[workspace]\nresolver=\"3\"\nmembers=[\"provider\"]\n");
    f.source("provider/Cargo.toml", "[package]\nname=\"host_macro\"\nversion=\"0.1.0\"\nedition=\"2024\"\n[lib]\nproc-macro=true\n");
    f.source("provider/src/lib.rs", r#"
use proc_macro::TokenStream;
#[proc_macro]
pub fn add_one(mut input: TokenStream) -> TokenStream {
    input.extend("+ 1".parse::<TokenStream>().unwrap());
    input
}
"#);
    f.succeeds("lockfile", f.command("cargo").args(["generate-lockfile", "--offline"]));
    let build = f.succeeds("cargo-host-macro", f.command("cargo").args([
        "build", "--frozen", "-p", "host_macro", "--message-format=json",
    ]));
    let dylib = build.stdout.split(|&byte| byte == b'\n').find_map(|line| {
        let record = serde_json::from_slice::<serde_json::Value>(line).ok()?;
        if record["reason"] != "compiler-artifact" || record["target"]["name"] != "host_macro" {
            return None;
        }
        record["filenames"].as_array()?.iter().filter_map(|path| path.as_str())
            .find(|path| path.ends_with(".so")).map(PathBuf::from)
    }).expect("actual Cargo proc-macro artifact");
    let trace = std::fs::read_to_string(f.root.join("trace.jsonl")).unwrap();
    assert!(trace.lines().any(|line| serde_json::from_str::<serde_json::Value>(line).is_ok_and(|record|
        record["engine"] == "pinned-rust" && record["entry"] == "host-proc-macro")), "{trace}");

    let consumer = f.source("consumer.rs", "fn main() { println!(\"{}\", host_macro::add_one!(41)); }\n");
    let oracle = std::env::var_os("LUSTR_TEST_ORACLE").expect("independent LUSTR_TEST_ORACLE");
    let executable = f.root.join("original-consumer");
    f.succeeds("original-macro-consumer", Command::new(oracle).current_dir(&f.root)
        .env_remove("LD_LIBRARY_PATH").args(["--edition=2024", "--extern"])
        .arg(format!("host_macro={}", dylib.display())).arg(&consumer).arg("-o").arg(&executable));
    assert_eq!(f.succeeds("original-consumer-run", &mut Command::new(executable)).stdout, b"42\n");

    let compiler = f.package.join("libexec/lustr-host-proc-macro/bin/lustr-rustc-host-proc-macro");
    let regular = f.source("regular.rs", "fn main() {}\n");
    let output = f.root.join("non-macro");
    let refused = f.invoke("host-role-refuses-binary", Command::new(compiler).env_remove("LD_LIBRARY_PATH")
        .args(["--edition=2024", "--crate-type=bin"]).arg(regular).arg("-o").arg(&output));
    assert_eq!(refused.status.code(), Some(1));
    assert!(!output.exists());
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires a package built with --proc-macro-source"]
fn cargo_native_consumer_tracks_a_host_proc_macro() {
    let f = Fixture::new("cargo-native-proc-macro");
    // Exercise Cargo even when the package lacks a macro worker.
    // A missing expansion route is a qualification failure.
    f.source("Cargo.toml", r#"
[package]
name = "macro_consumer"
version = "0.1.0"
edition = "2024"

[dependencies]
host_macro = { path = "provider" }
"#);
    f.source("provider/Cargo.toml", r#"
[package]
name = "host_macro"
version = "0.1.0"
edition = "2024"

[lib]
proc-macro = true
"#);
    f.source("provider/src/lib.rs", r##"
#![feature(proc_macro_diagnostic, proc_macro_tracked_env, proc_macro_tracked_path)]

use proc_macro::{Diagnostic, Ident, Level, Span, TokenStream, TokenTree, tracked};
use std::sync::atomic::{AtomicU32, Ordering};

static NEXT: AtomicU32 = AtomicU32::new(1);

#[proc_macro]
pub fn step(_: TokenStream) -> TokenStream {
    NEXT.fetch_add(1, Ordering::Relaxed).to_string().parse().unwrap()
}

#[proc_macro]
pub fn call_site(_: TokenStream) -> TokenStream {
    "answer + 1".parse().unwrap()
}

#[proc_macro]
pub fn mixed_site(_: TokenStream) -> TokenStream {
    std::iter::once(TokenTree::Ident(Ident::new("answer", Span::mixed_site()))).collect()
}

#[proc_macro]
pub fn explicit_error(_: TokenStream) -> TokenStream {
    Diagnostic::new(Level::Error, "explicit compiler macro diagnostic").emit();
    "42".parse().unwrap()
}

#[proc_macro]
pub fn increment(mut input: TokenStream) -> TokenStream {
    input.extend("+ 1".parse::<TokenStream>().unwrap());
    input
}

#[proc_macro]
pub fn structured(_: TokenStream) -> TokenStream {
    r#"((168u32 >> 2), { [0, 42][1] }, "macro output")"#.parse().unwrap()
}

#[proc_macro]
pub fn value(input: TokenStream) -> TokenStream {
    let Some(TokenTree::Group(group)) = input.into_iter().next() else { panic!("expected a group") };
    assert_eq!(group.span_open().source_text().as_deref(), Some("("));
    assert_eq!(group.span_close().source_text().as_deref(), Some(")"));
    let token = group.stream().into_iter().next().unwrap();
    assert_eq!(token.span().source_text().as_deref(), Some("0x2a"));
    assert!(token.span().file().ends_with("src/main.rs"));
    assert!(std::env::var_os("RUST_ANALYZER_USE_POSTCARD").is_none());
    assert!(std::env::var_os("RUST_ANALYZER_INTERNALS_DO_NOT_USE").is_none());
    let offset = tracked::env_var("LUSTR_TEST_MACRO_OFFSET").unwrap().parse::<u32>().unwrap();
    tracked::path("asset.txt");
    let asset = std::fs::read_to_string("asset.txt").unwrap().trim().parse::<u32>().unwrap();
    (42 + offset + asset).to_string().parse().unwrap()
}
"##);
    f.source("src/main.rs", r#"
fn independent() -> u32 {
    let answer = 16u32;
    assert_eq!(host_macro::call_site!(), 17);
    assert_eq!(host_macro::step!(), 1);
    assert_eq!(host_macro::step!(), 2);
    let (shifted, indexed, text) = host_macro::structured!();
    assert_eq!(shifted, 42);
    assert_eq!(indexed, 42);
    assert_eq!(text, "macro output");
    host_macro::increment!(16)
}
fn expanded() -> u32 { host_macro::value!((0x2a)) }
fn main() { println!("{} {}", independent(), expanded()); }
"#);
    f.source("asset.txt", "1\n");
    f.succeeds("lockfile", f.command("cargo").args(["generate-lockfile", "--offline"]));
    let cargo = |operation: &str, offset: &str| {
        let mut command = f.command("cargo");
        command.env("LUSTR_TEST_MACRO_OFFSET", offset)
            .env_remove("RUST_ANALYZER_USE_POSTCARD")
            .env_remove("RUST_ANALYZER_INTERNALS_DO_NOT_USE")
            .args([operation, "--frozen", "--jobs", "2"]);
        command
    };
    f.succeeds("check", &mut cargo("check", "0"));
    assert_eq!(f.succeeds("initial", &mut cargo("run", "0")).stdout, b"17 43\n");
    f.source("asset.txt", "2\n");
    assert_eq!(f.succeeds("asset-change", &mut cargo("run", "0")).stdout, b"17 44\n");
    assert_eq!(f.succeeds("environment-change", &mut cargo("run", "3")).stdout, b"17 47\n");
    let binary = f.root.join("target/debug/macro_consumer");
    let original = std::fs::read(&binary).unwrap();
    f.source("asset.txt", "invalid\n");
    let refused = f.invoke("invalid", &mut cargo("build", "3"));
    assert_eq!(refused.status.code(), Some(101));
    assert!(String::from_utf8_lossy(&refused.stderr).contains("cannot expand procedural macro"));
    assert_eq!(std::fs::read(&binary).unwrap(), original);
    f.source("asset.txt", "4\n");
    assert_eq!(f.succeeds("repair", &mut cargo("run", "3")).stdout, b"17 49\n");
    let trace = std::fs::read_to_string(f.root.join("trace.jsonl")).unwrap();
    assert!(trace.contains("\"entry\":\"host-proc-macro\""), "{trace}");
    assert!(trace.contains("\"engine\":\"lust\""), "{trace}");

    let reports = f.root.join("unused-macro-reports");
    std::fs::create_dir(&reports).unwrap();
    f.source("src/main.rs", "fn main() {}\n");
    f.succeeds("unused-host-macro", cargo("check", "3").env("LUSTR_LIBRARY_REPORT_DIR", &reports));
    let report = std::fs::read_dir(&reports).unwrap().next().unwrap().unwrap().path().join("report.json");
    let report: serde_json::Value = serde_json::from_slice(&std::fs::read(report).unwrap()).unwrap();
    assert_eq!(report["unused_extern_names"], serde_json::json!(["host_macro"]));

    let repaired = std::fs::read(&binary).unwrap();
    f.source("src/main.rs", "fn main() { let _ = host_macro::explicit_error!(); }\n");
    let diagnosed = f.invoke("emitted-macro-error", &mut cargo("build", "3"));
    assert_eq!(diagnosed.status.code(), Some(101));
    assert!(String::from_utf8_lossy(&diagnosed.stderr).contains("explicit compiler macro diagnostic"));
    assert_eq!(std::fs::read(&binary).unwrap(), repaired);
    f.source("src/main.rs", "fn main() { let answer = 42; let _ = host_macro::mixed_site!(); }\n");
    let refused = f.invoke("non-call-site-macro-output", &mut cargo("build", "3"));
    assert_eq!(refused.status.code(), Some(101));
    assert!(String::from_utf8_lossy(&refused.stderr).contains("unrepresented returned span"));
    assert_eq!(std::fs::read(&binary).unwrap(), repaired);
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and Clang"]
fn ordinary_cargo_resolves_a_renamed_dependency_feature() {
    let f = Fixture::new("cargo-dependency-feature");
    f.source("Cargo.toml", "[workspace]\nmembers = [\"provider\", \"app\"]\nresolver = \"3\"\n");
    f.source("provider/Cargo.toml", r#"
[package]
name = "profile-codec"
version = "0.1.0"
edition = "2024"

[features]
shifted = []
"#);
    f.source("provider/src/lib.rs", r#"
#![no_std]
#[cfg(feature = "shifted")]
pub fn transform(value: u32) -> u32 { value ^ 15 }
#[cfg(not(feature = "shifted"))]
pub fn transform(value: u32) -> u32 { value ^ 9 }
"#);
    f.source("app/Cargo.toml", r#"
[package]
name = "profile-reader"
version = "0.1.0"
edition = "2024"

[dependencies]
codec = { package = "profile-codec", path = "../provider" }

[features]
shifted = ["codec/shifted"]
"#);
    f.source("app/src/main.rs", "fn main() { let value = codec::transform(12); println!(\"{value}\"); }\n");
    let run = ["run", "--offline", "--quiet", "-p", "profile-reader"];
    let base = f.succeeds("default", f.command("cargo").args(run));
    assert_eq!(base.stdout, b"5\n");
    let shifted = f.succeeds("shifted", f.command("cargo").args(run).args(["--features", "shifted"]));
    assert_eq!(shifted.stdout, b"3\n");
    let reverted = f.succeeds("reverted", f.command("cargo").args(run));
    assert_eq!(reverted.stdout, base.stdout);
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and Clang"]
fn ordinary_cargo_preserves_resolved_features() {
    let f = Fixture::new("resolved-cargo-features");
    f.source("Cargo.toml", r#"
[package]
name = "resolved-cargo-features"
version = "0.1.0"
edition = "2024"

[features]
default = ["shifted"]
shifted = []
"#);
    let source = r#"
#[cfg(feature = "shifted")]
fn result() -> u32 { 9 }
#[cfg(not(feature = "shifted"))]
fn result() -> u32 { 7 }
fn main() { println!("{}", result()); }
"#;
    f.source("src/main.rs", source);
    let run = ["run", "--offline", "--quiet"];
    let defaults = f.succeeds("default", f.command("cargo").args(run));
    assert_eq!(defaults.stdout, b"9\n");
    let disabled = f.succeeds("no-default", f.command("cargo").args(run).arg("--no-default-features"));
    assert_eq!(disabled.stdout, b"7\n");
    let selected = f.succeeds("explicit", f.command("cargo").args(run).args(["--no-default-features", "--features", "shifted"]));
    assert_eq!(selected.stdout, b"9\n");

    f.source("src/main.rs", &source.replace("{ 9 }", "{ \"invalid\" }"));
    let rejected = f.invoke("invalid-feature", f.command("cargo").args(run));
    assert_eq!(rejected.status.code(), Some(101));
    assert!(rejected.stdout.is_empty());
    assert!(String::from_utf8_lossy(&rejected.stderr).contains("u32"));
    let unaffected = f.succeeds("disabled-feature", f.command("cargo").args(run).arg("--no-default-features"));
    assert_eq!(unaffected.stdout, b"7\n");

    f.source("src/main.rs", source);
    let repaired = f.succeeds("feature-repair", f.command("cargo").args(run));
    assert_eq!(repaired.stdout, b"9\n");
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and Clang"]
fn ordinary_cargo_checks_release_profile_cfg() {
    let f = Fixture::new("cargo-release-check");
    f.source("Cargo.toml", "[package]\nname = \"release-check\"\nedition = \"2024\"\nversion = \"0.1.0\"\n");
    let source = r#"
#[cfg(debug_assertions)]
fn value() -> u32 { "debug-only invalid type" }
#[cfg(not(debug_assertions))]
fn value() -> u32 { 7 }
fn main() { println!("{}", value()); }
"#;
    f.source("src/main.rs", source);
    let release = ["check", "--offline", "--release"];
    f.succeeds("release-check", f.command("cargo").args(release));
    assert!(!f.root.join("target/release/release-check").exists());

    for (label, args) in [
        ("dev", &["check", "--offline"][..]),
        ("forced-debug", &["check", "--offline", "--release", "--config", "profile.release.debug-assertions=true"][..]),
    ] {
        let rejected = f.invoke(label, f.command("cargo").args(args));
        assert_eq!(rejected.status.code(), Some(101));
        assert!(String::from_utf8_lossy(&rejected.stderr).contains("mismatched types"));
    }
    f.source("src/main.rs", &source.replace("{ 7 }", "{ \"release-only invalid type\" }"));
    let rejected = f.invoke("invalid-release", f.command("cargo").args(release));
    assert_eq!(rejected.status.code(), Some(101));
    assert!(String::from_utf8_lossy(&rejected.stderr).contains("mismatched types"));
    f.source("src/main.rs", source);
    f.succeeds("release-repair", f.command("cargo").args(release));

    let run = ["run", "--offline", "--release", "--quiet"];
    let optimized = f.succeeds("optimized-run", f.command("cargo").args(run));
    assert_eq!(optimized.stdout, b"7\n");
    let no_op = f.succeeds("optimized-noop", f.command("cargo").args(run));
    assert_eq!(no_op.stdout, optimized.stdout);
    let binary = f.root.join("target/release/release-check");
    let prior = std::fs::read(&binary).unwrap();
    f.source("src/main.rs", &source.replace("{ 7 }", "{ \"release-only invalid type\" }"));
    let invalid = f.invoke("invalid-optimized", f.command("cargo").args(run));
    assert_eq!(invalid.status.code(), Some(101));
    assert!(invalid.stdout.is_empty());
    assert_eq!(std::fs::read(binary).unwrap(), prior);
    f.source("src/main.rs", source);
    let smaller = f.succeeds(
        "size-optimized-run",
        f.command("cargo").args(run).args(["--config", "profile.release.opt-level=\"s\""]),
    );
    assert_eq!(smaller.stdout, optimized.stdout);
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and Clang"]
fn default_debug_cargo_preserves_unwind_behavior() {
    let f = Fixture::new("debug-panic");
    f.source("Cargo.toml", "[package]\nname = \"debug-panic\"\nversion = \"0.1.0\"\nedition = \"2024\"\n");
    f.source("src/main.rs", r#"
struct Mark(&'static str);
impl Drop for Mark {
    fn drop(&mut self) { println!("drop:{}", self.0); }
}
fn leaf() {
    let _frame = Mark("leaf");
    panic!("original payload");
}
fn main() {
    std::panic::set_hook(Box::new(|_| {}));
    let _outer = Mark("outer");
    let recovered = std::panic::catch_unwind(|| {
        let _middle = Mark("middle");
        leaf();
    });
    let payload = recovered.unwrap_err();
    let resumed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| std::panic::resume_unwind(payload)));
    assert_eq!(resumed.unwrap_err().downcast_ref::<&'static str>(), Some(&"original payload"));
    let joined = std::thread::spawn(|| panic!("thread payload")).join();
    assert_eq!(joined.unwrap_err().downcast_ref::<&'static str>(), Some(&"thread payload"));
    println!("caught, resumed, joined");
}
"#);
    let ran = f.succeeds("runtime", f.command("cargo").args(["run", "--offline", "--quiet"]));
    assert_eq!(ran.stdout, b"drop:leaf\ndrop:middle\ncaught, resumed, joined\ndrop:outer\n");
    let optimized = f.succeeds("runtime-release", f.command("cargo").args(["run", "--offline", "--release", "--quiet"]));
    assert_eq!(optimized.stdout, ran.stdout);
    f.source("src/main.rs", "fn main() { panic!(\"uncaught native default debug\"); }\n");
    let failed = f.invoke("uncaught", f.command("cargo").args(["run", "--offline", "--quiet"]));
    assert_eq!(failed.status.code(), Some(101));
    let stderr = String::from_utf8_lossy(&failed.stderr);
    assert!(stderr.contains("panicked at") && stderr.contains("uncaught native default debug"), "{stderr}");
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and Clang"]
fn ordinary_cargo_executes_native_tests_with_libtest() {
    let f = Fixture::new("rust-test");
    f.source("Cargo.toml", "[package]\nname = \"test-leaf\"\nversion = \"0.1.0\"\nedition = \"2024\"\n");
    f.source("src/main.rs", r#"
fn main() { panic!("ordinary entry was called"); }

#[cfg(test)]
mod tests {
    #[test]
    fn arithmetic() {
        println!("native print is captured");
        assert_eq!(21_u32 * 2, 42);
    }
    #[test]
    #[should_panic(expected = "native panic text")]
    fn expected() { panic!("native panic text"); }
    #[test]
    #[ignore = "negative control"]
    #[should_panic(expected = "wrong text")]
    fn wrong() { panic!("native panic text"); }
}
"#);
    let no_run = f.succeeds("compile", f.command("cargo").args(["test", "--offline", "--no-run"]));
    assert!(no_run.stdout.is_empty());
    let listed = f.succeeds("list", f.command("cargo").args(["test", "--offline", "--", "--list"]));
    for name in ["tests::arithmetic: test", "tests::expected: test", "tests::wrong: test"] {
        assert!(String::from_utf8_lossy(&listed.stdout).contains(name));
    }
    let ran = f.succeeds("run", f.command("cargo").args(["test", "--offline", "--", "--test-threads=2"]));
    let stdout = String::from_utf8_lossy(&ran.stdout);
    assert!(stdout.contains("2 passed; 0 failed; 1 ignored"));
    assert!(stdout.contains("ignored, negative control"));
    assert!(!stdout.contains("native print is captured"));
    assert!(!String::from_utf8_lossy(&ran.stderr).contains("native panic text"));
    let shown = f.succeeds("show-output", f.command("cargo").args(["test", "--offline", "--", "--show-output", "tests::arithmetic"]));
    assert!(String::from_utf8_lossy(&shown.stdout).contains("native print is captured"));

    let wrong = f.invoke("wrong", f.command("cargo").args(["test", "--offline", "--", "--ignored", "tests::wrong"]));
    assert_eq!(wrong.status.code(), Some(101));
    let stdout = String::from_utf8_lossy(&wrong.stdout);
    assert!(stdout.contains("panic did not contain expected string"));
    assert!(stdout.contains("thread 'tests::wrong'"));
    assert!(!stdout.contains("ordinary entry was called"));
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and Clang"]
fn default_cargo_test_reports_native_termination() {
    let f = Fixture::new("test-result");
    f.source("Cargo.toml", "[package]\nname = \"test-result\"\nversion = \"0.1.0\"\nedition = \"2024\"\n");
    f.source("src/main.rs", r#"
#[test]
fn result_passes() -> Result<(), &'static str> { Ok(()) }

#[test]
fn exit_code_passes() -> std::process::ExitCode { std::process::ExitCode::SUCCESS }

#[test]
#[ignore]
fn result_fails() -> Result<(), &'static str> { Err("native returned error") }

#[test]
#[ignore]
fn exit_code() -> std::process::ExitCode { std::process::ExitCode::from(17) }
"#);
    let pass = f.succeeds("pass", f.command("cargo").args(["test", "--offline"]));
    let stdout = String::from_utf8_lossy(&pass.stdout);
    assert!(stdout.contains("result_passes ... ok"), "{stdout}");
    assert!(stdout.contains("exit_code_passes ... ok"), "{stdout}");
    let failure = f.invoke("failed-result", f.command("cargo").args(["test", "--offline", "--", "--ignored", "result_fails"]));
    assert_eq!(failure.status.code(), Some(101));
    let stdout = String::from_utf8_lossy(&failure.stdout);
    assert!(stdout.contains("Error: \"native returned error\""), "{stdout}");
    assert!(stdout.contains("result_fails ... FAILED"), "{stdout}");
    let exit = f.invoke("failed-exit-code", f.command("cargo").args(["test", "--offline", "--", "--ignored", "exit_code"]));
    assert_eq!(exit.status.code(), Some(101));
    let stdout = String::from_utf8_lossy(&exit.stdout);
    assert!(stdout.contains("exit_code ... FAILED"), "{stdout}");
}

#[test]
#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and Clang"]
fn cargo_selects_library_unit_test_source() {
    let f = Fixture::new("library-unit-test");
    f.source("Cargo.toml", "[package]\nname = \"library-unit-test\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[lib]\nname = \"selected_library\"\npath = \"lib/entry.rs\"\n");
    f.source("lib/entry.rs", r#"
fn calculate(input: u32) -> u32 { input + 9 }

#[cfg(test)]
mod tests {
    #[test]
    fn calls_library_code() { assert_eq!(super::calculate(4), 13); }
}
"#);
    let compiled = f.succeeds("compile", f.command("cargo").args(["test", "--offline", "--lib", "--no-run"]));
    assert!(compiled.stdout.is_empty());
    let ran = f.succeeds("run", f.command("cargo").args(["test", "--offline", "--lib"]));
    let stdout = String::from_utf8_lossy(&ran.stdout);
    assert!(stdout.contains("tests::calls_library_code ... ok"), "{stdout}");
    assert!(stdout.contains("1 passed; 0 failed"), "{stdout}");
}

#[test]
#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and Clang"]
fn cargo_runs_a_selected_integration_test_target() {
    let f = Fixture::new("integration-test-target");
    f.source("Cargo.toml", "[package]\nname = \"integration-test-target\"\nversion = \"0.1.0\"\nedition = \"2024\"\n");
    f.source("src/main.rs", "fn main() { println!(\"original application\"); }\n");
    f.source("tests/behavior.rs", r#"
#[test]
fn checks_application() {
    let application = env!("CARGO_BIN_EXE_integration-test-target");
    assert!(!application.is_empty());
    assert_eq!(4_u32 * 9, 36);
}
"#);
    let compiled = f.succeeds("compile", f.command("cargo").args(["test", "--offline", "--test", "behavior", "--no-run"]));
    assert!(compiled.stdout.is_empty());
    let tested = f.succeeds("run", f.command("cargo").args(["test", "--offline", "--test", "behavior"]));
    let stdout = String::from_utf8_lossy(&tested.stdout);
    assert!(stdout.contains("checks_application ... ok"), "{stdout}");
    assert!(stdout.contains("1 passed; 0 failed"), "{stdout}");
    let binary = f.root.join("target/debug/integration-test-target");
    assert_eq!(f.succeeds("application", &mut Command::new(binary)).stdout, b"original application\n");
}

#[test]
#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and Clang"]
fn cargo_runs_the_crates_custom_test_main() {
    let f = Fixture::new("custom-test-harness");
    f.source("Cargo.toml", "[package]\nname = \"custom-harness\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[[test]]\nname = \"behavior\"\nharness = false\n");
    f.source("src/main.rs", "fn main() { println!(\"ordinary application\"); }\n");
    f.source("tests/behavior.rs", r#"
#[cfg(test)]
fn main() {
    assert!(!env!("CARGO_BIN_EXE_custom-harness").is_empty());
    assert!(!env!("CARGO_TARGET_TMPDIR").is_empty());
    println!("custom harness uses cfg(test)");
}

#[cfg(not(test))]
fn main() { panic!("test entry compiled with the normal cfg"); }
"#);
    let args = ["test", "--offline", "--test", "behavior"];
    let compiled = f.succeeds("compile", f.command("cargo").args(args).arg("--no-run"));
    assert!(compiled.stdout.is_empty());
    let ran = f.succeeds("run", f.command("cargo").args(args));
    assert_eq!(ran.stdout, b"custom harness uses cfg(test)\n");
    let binary = f.root.join("target/debug/custom-harness");
    assert_eq!(f.succeeds("application", &mut Command::new(binary)).stdout, b"ordinary application\n");
}

#[test]
#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and Clang"]
fn cargo_test_links_a_native_dev_dependency() {
    let f = Fixture::new("integration-dev-dep");
    f.source("Cargo.toml", "[workspace]\nmembers = [\"provider\", \"application\"]\nresolver = \"3\"\n");
    f.source("provider/Cargo.toml", "[package]\nname = \"test-provider\"\nversion = \"0.1.0\"\nedition = \"2024\"\n");
    f.source("provider/src/lib.rs", "#![no_std]\npub fn evaluate(input: u32) -> u32 { input ^ 9 }\n");
    f.source("application/Cargo.toml", "[package]\nname = \"with-dev-dep\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[dev-dependencies]\ntest-provider = { path = \"../provider\" }\n");
    f.source("application/src/main.rs", "fn main() { println!(\"ordinary executable\"); }\n");
    f.source("application/tests/behavior.rs", r#"
#[test]
fn crosses_a_native_crate_boundary() {
    assert_eq!(test_provider::evaluate(12), 5);
    assert!(!env!("CARGO_BIN_EXE_with-dev-dep").is_empty());
    assert!(!env!("CARGO_TARGET_TMPDIR").is_empty());
}
"#);
    let args = ["test", "--offline", "-p", "with-dev-dep", "--test", "behavior"];
    let compiled = f.succeeds("compile", f.command("cargo").args(args).arg("--no-run"));
    assert!(compiled.stdout.is_empty());
    let tested = f.succeeds("run", f.command("cargo").args(args));
    let stdout = String::from_utf8_lossy(&tested.stdout);
    assert!(stdout.contains("crosses_a_native_crate_boundary ... ok"), "{stdout}");
    assert!(stdout.contains("1 passed; 0 failed"), "{stdout}");
    let binary = f.root.join("target/debug/with-dev-dep");
    assert_eq!(f.succeeds("application", &mut Command::new(binary)).stdout, b"ordinary executable\n");
}

#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE and LUSTR_TEST_OUTPUT"]
fn native_output_failure_does_not_become_success() {
    use std::os::fd::OwnedFd;
    use std::os::unix::net::UnixStream;
    use std::process::Stdio;
    let f = Fixture::new("native-output-failure");
    let source = f.source("main.rs", "fn main(){}\n");
    let output = f.root.join("application");
    let normal = f.succeeds(
        "timings",
        f.command("lustr").arg("build").arg(&source).arg("--timings").arg("-o").arg(&output).env("LUST_NO_DAEMON", "1"),
    );
    assert!(!normal.stderr.is_empty());
    let (write, read) = UnixStream::pair().unwrap();
    drop(read);
    let broken = f.invoke(
        "broken-stderr",
        f.command("lustr")
            .arg("build")
            .arg(source)
            .arg("--timings")
            .arg("-o")
            .arg(output)
            .env("LUST_NO_DAEMON", "1")
            .stderr(Stdio::from(OwnedFd::from(write))),
    );
    assert_eq!(broken.status.code(), Some(101));
}

#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE and LUSTR_TEST_OUTPUT"]
fn large_valid_native_argument_lists_use_the_original_process() {
    let f = Fixture::new("large-native-arguments");
    let source = f.source("main.rs", "fn main(){}\n");
    let mut command = f.command("lustr");
    command.arg("build").arg(source).arg("-o").arg(f.root.join("application")).env("LUST_NO_DAEMON", "1");
    for _ in 0..2050 {
        command.args(["-C", "debug-assertions=on"]);
    }
    f.succeeds("large-argument-build", &mut command);
    assert_eq!(f.engine(), "lust");
    let trace = std::fs::read_to_string(f.root.join("trace.jsonl")).unwrap();
    assert_eq!(serde_json::from_str::<serde_json::Value>(trace.lines().last().unwrap()).unwrap()["entry"], "upstream-process");
}

#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn native_library_selection_survives_process_startup() {
    let f = Fixture::new("native-library-selection");
    for (directory, package, library, kind) in [
        ("hyphen", "hyphen-lib", None, None),
        ("renamed", "app", Some("app_library"), None),
        ("rlib", "library_kind_rlib", None, Some("rlib")),
        ("staticlib", "library_kind_staticlib", None, Some("staticlib")),
        ("cdylib", "library_kind_cdylib", None, Some("cdylib")),
        ("dylib", "library_kind_dylib", None, Some("dylib")),
    ] {
        let mut library_config = if library.is_some() || kind.is_some() { "\n[lib]\n".to_owned() } else { String::new() };
        if let Some(name) = library {
            library_config.push_str(&format!("name={name:?}\n"));
        }
        if let Some(kind) = kind {
            library_config.push_str(&format!("crate-type=[{kind:?}]\n"));
        }
        let valid = "pub fn answer()->u32{42}\n".to_owned();
        let invalid = "pub fn answer()->u32{\"wrong library\"}\n".to_owned();
        let manifest = f.source(
            &format!("{directory}/Cargo.toml"),
            &format!("[package]\nname={package:?}\nversion=\"0.1.0\"\nedition=\"2024\"\n[workspace]\n{library_config}"),
        );
        let source = f.source(&format!("{directory}/src/lib.rs"), &valid);
        if library.is_some() {
            // A mistaken fallback to the package-named binary must fail this
            // positive library check, even though both targets exist.
            f.source(&format!("{directory}/src/main.rs"), "fn main(){let _:u32=\"wrong bin\";}\n");
        }
        f.succeeds(
            &format!("{directory}-cargo-library"),
            f.command("cargo")
                .args(["check", "--offline", "--lib", "--manifest-path"])
                .arg(&manifest)
                .env("RUSTC", std::env::var_os("LUSTR_TEST_ORACLE").expect("independent LUSTR_TEST_ORACLE")),
        );
        for tool in ["lust", "lustr"] {
            f.succeeds(
                &format!("{directory}-{tool}-library"),
                f.command(tool)
                    .arg("check")
                    .arg(&source)
                    .arg("--manifest-path")
                    .arg(&manifest)
                    .args(["--lib", "--offline"])
                    .env("LUST_NO_DAEMON", "1")
                    .env("LUST_NO_CACHE", "1"),
            );
            if tool == "lustr" {
                assert_eq!(f.engine(), "lust", "valid library must use native checking");
                assert_eq!(f.entry(), "upstream-process", "the process must reparse the original library selection");
            }
        }
        // The same selection must reject an invalid library even when a
        // package-named binary is valid; accepted-to-rejected edits stay real.
        f.source(&format!("{directory}/src/lib.rs"), &invalid);
        if library.is_some() {
            f.source(&format!("{directory}/src/main.rs"), "fn main(){}\n");
        }
        for tool in ["lust", "lustr"] {
            let rejected = f.invoke(
                &format!("{directory}-{tool}-rejected-library"),
                f.command(tool)
                    .arg("check")
                    .arg(&source)
                    .arg("--manifest-path")
                    .arg(&manifest)
                    .args(["--lib", "--offline"])
                    .env("LUST_NO_DAEMON", "1")
                    .env("LUST_NO_CACHE", "1"),
            );
            assert!(!rejected.status.success(), "{tool} accepted the invalid {directory} library");
            assert!(!rejected.stderr.is_empty(), "{tool} lost the library diagnostic");
        }
        f.source(&format!("{directory}/src/lib.rs"), &valid);
        if library.is_some() {
            f.source(&format!("{directory}/src/main.rs"), "fn main(){let _:u32=\"wrong bin\";}\n");
        }
        for tool in ["lust", "lustr"] {
            f.succeeds(
                &format!("{directory}-{tool}-recovered-library"),
                f.command(tool)
                    .arg("check")
                    .arg(&source)
                    .arg("--manifest-path")
                    .arg(&manifest)
                    .args(["--lib", "--offline"])
                    .env("LUST_NO_DAEMON", "1")
                    .env("LUST_NO_CACHE", "1"),
            );
            if tool == "lustr" {
                assert_eq!(f.engine(), "lust", "recovered library must return to native checking");
                assert_eq!(f.entry(), "upstream-process");
            }
        }
    }
    let manifest = f.source("bin-only/Cargo.toml", "[package]\nname=\"binary_only\"\nversion=\"0.1.0\"\nedition=\"2024\"\n[workspace]\n");
    let source = f.source("bin-only/src/main.rs", "fn main(){}\n");
    let oracle = f.invoke(
        "bin-only-cargo-library",
        f.command("cargo")
            .args(["check", "--offline", "--lib", "--manifest-path"])
            .arg(&manifest)
            .env("RUSTC", std::env::var_os("LUSTR_TEST_ORACLE").expect("independent LUSTR_TEST_ORACLE")),
    );
    assert!(!oracle.status.success(), "Cargo unexpectedly found a library in the bin-only fixture");
    for tool in ["lust", "lustr"] {
        let rejected = f.invoke(
            &format!("bin-only-{tool}-library"),
            f.command(tool)
                .arg("check")
                .arg(&source)
                .arg("--manifest-path")
                .arg(&manifest)
                .args(["--lib", "--offline"])
                .env("LUST_NO_DAEMON", "1")
                .env("LUST_NO_CACHE", "1"),
        );
        assert_eq!(rejected.status.code(), Some(2), "{tool} substituted a binary for the absent library");
        assert!(!rejected.stderr.is_empty(), "{tool} lost the target-selection diagnostic");
    }
}

// The original free functions and Ready awaits now compile natively.
// Preserve their exact inputs, then exercise the mixed ABI and retained
// link contracts with a generic async method at the same call site.
#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
const MASK_ASYNC: &str = r#"
use std::{future::Future, pin::pin, task::{Context, Poll, Waker}};

fn apply_mask(input: u64) -> u64 { input ^ 19 }

async fn compute(input: u64) -> u64 {
    let apply = std::hint::black_box(apply_mask as fn(u64) -> u64);
    apply(std::future::ready(input).await)
}

fn main() {
    let mut task = pin!(compute(57));
    let mut context = Context::from_waker(Waker::noop());
    let Poll::Ready(value) = task.as_mut().poll(&mut context) else { unreachable!() };
    println!("{value}");
}

#[cfg(test)]
mod tests {
    #[test]
    fn native_value_in_the_rust_test_harness() {
        assert_eq!(super::apply_mask(57), 42);
    }
}
"#;

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
const INTEGER_ASYNC: &str = r#"
use std::future::Future;
use std::pin::pin;
use std::task::{Context, Poll, Waker};

fn signed8(a: i8, b: i8) -> i8 { a ^ b }
fn narrow8(a: u8, b: u8) -> u8 { a ^ b }
fn signed16(a: i16, b: i16) -> i16 { a ^ b }
fn narrow16(a: u16, b: u16) -> u16 { a ^ b }
fn signed_word(a: isize, b: isize) -> isize { a ^ b }
fn unsigned_word(a: usize, b: usize) -> usize { a ^ b }

async fn calculate() {
    let a = std::future::ready(core::hint::black_box(-128i8)).await;
    println!("{} {} {} {} {} {}",
        signed8(a, 15), narrow8(129, 63),
        signed16(-32768, 15), narrow16(32769, 65535),
        signed_word(42, 58), unsigned_word(29, 58));
}

fn main() {
    let mut task = pin!(calculate());
    let mut cx = Context::from_waker(Waker::noop());
    assert!(matches!(task.as_mut().poll(&mut cx), Poll::Ready(())));
}
"#;

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
const ALIAS_ASYNC: &str = r#"
use std::future::Future;
use std::pin::pin;
use std::task::{Context, Poll, Waker};

fn mask(input: Word) -> Word { input ^ 19 }
type Word = u64;

async fn calculate() -> Word {
    mask(std::future::ready(257).await)
}

fn main() {
    let mut task = pin!(calculate());
    let mut cx = Context::from_waker(Waker::noop());
    let Poll::Ready(value) = task.as_mut().poll(&mut cx) else { unreachable!() };
    println!("{value}");
}
"#;

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
const BRANCH_ASYNC: &str = r#"
use std::future::Future;
use std::pin::pin;
use std::task::{Context, Poll, Waker};

fn select(left: i16, right: i16) -> i16 {
    if left < right && left != right { left ^ 3 } else { !right }
}

async fn evaluate() -> (i16, i16) {
    let value = std::future::ready(-4).await;
    (select(value, 2), select(8, 2))
}

fn main() {
    let mut task = pin!(evaluate());
    let mut context = Context::from_waker(Waker::noop());
    let Poll::Ready((first, second)) = task.as_mut().poll(&mut context) else { unreachable!() };
    println!("{first} {second}");
}
"#;

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
// A linked native runtime contributes hundreds of unrelated symbols. Tie
// source names to the actual text addresses recorded by Lustr instead.
fn native_debug_functions(f: &Fixture, label: &str, exe: &Path, names: &[&str]) {
    let debug = f.succeeds(&format!("{label}-debug-records"),
        Command::new("readelf").args(["--debug-dump=info", "--wide"]).arg(exe));
    let listing = f.succeeds(&format!("{label}-text"), Command::new("nm").arg(exe));
    let symbols = String::from_utf8(listing.stdout).unwrap();
    let info = String::from_utf8(debug.stdout).unwrap();
    for name in names {
        let unit = info.split("Compilation Unit @").find(|unit| {
            unit.lines().any(|line| line.contains("DW_AT_producer") && line.ends_with(" Lustr"))
                && unit.contains("src/main.rs")
                && unit.lines().any(|line| line.contains("DW_AT_language") && line.contains("(Rust)"))
                && unit.split("(DW_TAG_subprogram)").skip(1).any(|entry| {
                    let field = |key: &str| entry.lines().take_while(|line| !line.contains("Abbrev Number:"))
                        .find(|line| line.contains(key)).and_then(|line| line.split_whitespace().last());
                    if field("DW_AT_name") != Some(*name) { return false; }
                    let linkage = field("DW_AT_linkage_name").unwrap();
                    let id = linkage.strip_prefix("fl_").unwrap();
                    assert_eq!(id.len(), 16);
                    assert!(id.bytes().all(|b| b.is_ascii_hexdigit()));
                    // Optimized code may put the name in a separate abstract
                    // declaration. The compilation unit still owns the PC.
                    let address = field("DW_AT_low_pc").or_else(|| unit.split("(DW_TAG_subprogram)").next()?
                        .lines().find(|line| line.contains("DW_AT_low_pc"))?.split_whitespace().last());
                    let pc = u64::from_str_radix(address.unwrap().trim_start_matches("0x"), 16).unwrap();
                    symbols.lines().any(|line| {
                        let mut fields = line.split_whitespace();
                        fields.next().and_then(|a| u64::from_str_radix(a, 16).ok()) == Some(pc)
                            && matches!(fields.next(), Some("T" | "t")) && fields.next() == Some(linkage)
                    })
                })
        });
        assert!(unit.is_some(), "{label}: missing native code for {name}");
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
fn retained_cargo(f: &Fixture) -> Command {
    let mut command = f.native_cargo();
    command.env("LUSTR_WORK_PATH", f.root.join("work.jsonl")).env("LUST_DAEMON_IDLE", "120");
    command
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
fn native_work(f: &Fixture, name: &str) -> Vec<serde_json::Value> {
    let text = std::fs::read_to_string(f.root.join("work.jsonl")).unwrap();
    let events: Vec<_> = text.lines().map(|s| serde_json::from_str::<serde_json::Value>(s).unwrap())
        .inspect(|e| assert_eq!(e["event"], "native", "{e}"))
        .filter(|e| e["crate"] == name).collect();
    assert!(!events.is_empty(), "{text}");
    let owner = events[0]["pid"].as_u64().unwrap();
    assert!(events.iter().all(|e| e["pid"] == owner), "{events:?}");
    events
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
fn async_method(source: &str) -> String {
    assert_eq!(source.matches("std::future::ready(").count(), 1);
    let mut mixed = source.replace("std::future::ready(", "Reply::ready(");
    let at = mixed.find("async fn ").unwrap();
    mixed.insert_str(at, r#"struct Reply;
impl Reply {
    async fn ready<T>(value: T) -> T { std::future::ready(value).await }
}

"#);
    mixed
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn cargo_compiles_the_original_async_callers_without_the_rust_driver() {
    let f = Fixture::new("native-async-callers");
    f.source("Cargo.toml", "[package]\nname='callers'\nversion='0.1.0'\nedition='2024'\n[workspace]\n");
    let rust = std::env::var_os("LUSTR_TEST_ORACLE").expect("independent LUSTR_TEST_ORACLE");
    for (case, input, output, before, after, changed) in [
        ("mask", MASK_ASYNC, "42\n", "input ^ 19", "input ^ 18", "43\n"),
        ("integer", INTEGER_ASYNC, "-113 190 -32753 32766 16 39\n",
         "signed8(a, 15)", "signed8(a, 14)", "-114 190 -32753 32766 16 39\n"),
        ("alias", ALIAS_ASYNC, "274\n", "input ^ 19", "input ^ 18", "275\n"),
        ("branch", BRANCH_ASYNC, "-1 -3\n", "left ^ 3", "left ^ 2", "-2 -3\n"),
    ] {
        let run = |label: &str, source: &str, expected: &str| {
            f.source("src/main.rs", source);
            let mut original = f.command("cargo");
            original.env("CARGO_TARGET_DIR", f.root.join("original")).env("RUSTC", &rust);
            let args = ["run", "--offline"];
            let reference = f.succeeds(&format!("{case}-{label}-original"), original.args(args));
            assert_eq!(reference.stdout, expected.as_bytes());
            let native = f.succeeds(&format!("{case}-{label}"), f.native_cargo().args(args));
            assert_eq!(native.stdout, reference.stdout);
            assert_eq!(f.engine(), "lust");
            assert_eq!(f.entry(), "daemon");
        };
        run("before", input, output);
        run("after", &input.replace(before, after), changed);
        let generic = async_method(input);
        run("method", &generic, output);
        run("method-edit", &generic.replace(before, after), changed);
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT, LUSTR_TEST_ORACLE and binutils"]
fn cargo_dep_info_checksums_match_the_sdk_for_changed_inputs() {
    let f = Fixture::new("native-dependency-checksums");
    f.source("Cargo.toml", "[package]\nname='checksums'\nversion='0.1.0'\nedition='2024'\n[workspace]\n");
    let rust = std::env::var_os("LUSTR_TEST_ORACLE").expect("independent LUSTR_TEST_ORACLE");
    let flags = "-Zchecksum-hash-algorithm=blake3";
    let checksums = |text: &str| {
        text.lines().filter(|line| line.starts_with("# checksum:") && line.contains(" src/"))
            .map(str::to_owned).collect::<std::collections::BTreeSet<_>>()
    };
    let compare = |label: &str, kind: &str, path: &str, count: usize| {
        f.succeeds(label, retained_cargo(&f).env_remove("CARGO_ENCODED_RUSTFLAGS")
            .env("RUSTFLAGS", flags).args(["build", "--offline"])
            .arg(if kind == "lib" { "--lib" } else { "--bin=checksums" }));
        let sdk = f.root.join("expected.d");
        f.succeeds(&format!("{label}-oracle"), Command::new(&rust).current_dir(&f.root)
            .env_remove("LD_LIBRARY_PATH").args(["--edition=2024", "--crate-type", kind, flags,
                "--emit=dep-info=expected.d", path]));
        let expected = checksums(&std::fs::read_to_string(sdk).unwrap());
        assert_eq!(expected.len(), count);
        let units = f.root.join("target/debug/build/checksums");
        let actual = std::fs::read_dir(units).unwrap().filter_map(Result::ok).flat_map(|unit| {
            std::fs::read_dir(unit.path().join("out")).into_iter().flatten().filter_map(Result::ok)
        }).filter(|file| file.path().extension().is_some_and(|ext| ext == "d"))
          .map(|file| checksums(&std::fs::read_to_string(file.path()).unwrap()))
          .find(|lines| lines.iter().any(|line| line.ends_with(path))).expect("Cargo dependency checksums");
        assert_eq!(actual, expected, "{label}");
    };
    f.source("src/main.rs", "fn main() { println!(\"{}\", include_str!(\"value.txt\")); }\n");
    f.source("src/value.txt", "first\n");
    compare("include", "bin", "src/main.rs", 2);
    f.source("src/value.txt", "second\n");
    compare("include-edit", "bin", "src/main.rs", 2);
    f.source("src/lib.rs", "#![no_std]\npub fn get() -> u64 { 42 }\n");
    compare("library", "lib", "src/lib.rs", 1);
    f.source("src/lib.rs", "#![no_std]\npub fn get() -> u64 { 43 }\n");
    compare("library-edit", "lib", "src/lib.rs", 1);
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT, LUSTR_TEST_ORACLE and binutils"]
fn ordinary_cargo_compiles_a_native_function_with_rust_async_code() {
    let f = Fixture::new("cargo-async-composition");
    f.source("Cargo.toml", "[package]\nname=\"async_program\"\nversion=\"0.1.0\"\nedition=\"2024\"\n");
    let mixed = async_method(MASK_ASYNC);
    let source = mixed.as_str();
    let path = f.source("src/main.rs", source);
    let rust = std::env::var_os("LUSTR_TEST_ORACLE").expect("independent LUSTR_TEST_ORACLE");
    let cargo = |name: &str, original: bool, mixed: bool| {
        let mut command = retained_cargo(&f);
        command.env("CARGO_TARGET_DIR", f.root.join(name));
        if mixed {
            command.env("CARGO_PROFILE_DEV_DEBUG", "0");
        }
        if original {
            command.env("RUSTC", &rust);
        }
        command
    };
    f.succeeds("lockfile", cargo("default", false, false).args(["generate-lockfile", "--offline"]));
    f.succeeds("default-check", cargo("default", false, false).args(["check", "--frozen"]));
    for (name, original, debug_zero) in [
        ("default", false, false), ("mixed", false, true), ("release", false, false),
        ("optimized-debug", false, false), ("original", true, true),
    ] {
        let mut command = cargo(name, original, debug_zero);
        command.args(["run", "--frozen"]);
        if name == "optimized-debug" {
            command.env("CARGO_PROFILE_RELEASE_DEBUG", "2");
        }
        let profile = if matches!(name, "release" | "optimized-debug") {
            command.arg("--release");
            "release"
        } else {
            "debug"
        };
        let result = f.succeeds(&format!("{name}-run"), &mut command);
        assert_eq!(result.stdout, b"42\n");
        let exe = f.root.join(name).join(profile).join("async_program");
        let symbols = f.succeeds(&format!("{name}-symbols"), Command::new("nm").arg(&exe));
        let symbols = String::from_utf8(symbols.stdout).unwrap();
        let native: Vec<_> = symbols.lines().filter(|line| line.split_whitespace().last()
            .and_then(|name| name.strip_prefix("f_")).is_some_and(|suffix| {
                suffix.len() == 16 && suffix.bytes().all(|byte| byte.is_ascii_hexdigit())
            })).collect();
        assert_eq!(native.is_empty(), original, "{name}");
        if matches!(name, "default" | "optimized-debug") {
            native_debug_functions(&f, name, &exe, &["apply_mask"]);
        }
    }
    let artifact = f.succeeds("test-build", cargo("tests", false, false)
        .args(["test", "--no-run", "--frozen", "--message-format=json"]));
    let test = artifact.stdout.split(|&byte| byte == b'\n').find_map(|line| {
        let record: serde_json::Value = serde_json::from_slice(line).ok()?;
        if record["reason"] != "compiler-artifact" || record["profile"]["test"] != true {
            return None;
        }
        record["executable"].as_str().map(PathBuf::from)
    }).expect("Cargo reported the real test executable");
    let symbols = f.succeeds("test-symbols", Command::new("nm").arg(&test));
    assert!(String::from_utf8_lossy(&symbols.stdout).lines().any(|line| {
        line.split_whitespace().last().and_then(|name| name.strip_prefix("f_"))
            .is_some_and(|name| name.len() == 16 && name.bytes().all(|byte| byte.is_ascii_hexdigit()))
    }));
    let result = f.succeeds("test-run", cargo("tests", false, false).args(["test", "--frozen",
        "--", "--exact", "tests::native_value_in_the_rust_test_harness"]));
    assert!(String::from_utf8_lossy(&result.stdout).contains("tests::native_value_in_the_rust_test_harness ... ok"));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), source);
    let trace = std::fs::read_to_string(f.root.join("trace.jsonl")).unwrap();
    assert!(trace.lines().all(|row| row == r#"{"engine":"lust","entry":"daemon"}"#), "{trace}");

    for (name, edit, diagnostic) in [
        ("bad-native", source.replace("input ^ 19", "input ^ false"), "L0113"),
        ("bad-rust", source.replace("async fn compute(input: u64) -> u64", "async fn compute(input: u64) -> u32"), "E0308"),
    ] {
        f.source("src/main.rs", &edit);
        let result = f.invoke(name, cargo(name, false, true).args(["build", "--frozen"]));
        assert_eq!(result.status.code(), Some(101));
        assert!(String::from_utf8_lossy(&result.stderr).contains(diagnostic),
            "{}", String::from_utf8_lossy(&result.stderr));
        assert!(!f.root.join(name).join("debug/async_program").exists());
    }
    let traces = std::fs::read_to_string(f.root.join("trace.jsonl")).unwrap();
    f.source("src/main.rs", "fn main() { let value: u64 = false; println!(\"{value}\"); }\n");
    let result = f.invoke("ordinary-invalid", cargo("ordinary-invalid", false, true).args(["check", "--frozen"]));
    assert_eq!(result.status.code(), Some(101));
    let later = std::fs::read_to_string(f.root.join("trace.jsonl")).unwrap();
    assert!(!later[traces.len()..].contains("\"entry\":\"rust-complement\""), "{later}");

    for (name, encoded) in [
        ("crlf", source.replace('\n', "\r\n")),
        ("bom", format!("\u{feff}{source}")),
    ] {
        let path = f.source("src/main.rs", &encoded);
        let result = f.succeeds(name, cargo(name, false, false).args(["run", "--frozen"]));
        assert_eq!(result.stdout, b"42\n");
        let exe = f.root.join(name).join("debug/async_program");
        let debug = f.succeeds(&format!("{name}-debug"),
            Command::new("readelf").args(["--debug-dump=info", "--wide"]).arg(exe));
        let info = String::from_utf8_lossy(&debug.stdout);
        let native_unit = info.split("Compilation Unit @").find(|unit|
            unit.lines().any(|line| line.contains("DW_AT_producer") && line.contains("Lustr")))
            .expect("Lust owns the function in normalized Rust source");
        assert!(native_unit.contains("apply_mask") && native_unit.contains("src/main.rs"), "{native_unit}");
        assert_eq!(std::fs::read_to_string(path).unwrap(), encoded);
    }

    let root_test = source.split_once("#[cfg(test)]").unwrap().0.to_owned() + r#"
#[test]
fn native_value_in_the_rust_test_harness() {
    assert_eq!(apply_mask(57), 42);
}
"#;
    f.source("src/main.rs", &root_test);
    let ran = f.succeeds("root-test", cargo("root-test", false, false)
        .args(["test", "--frozen", "--", "--exact", "native_value_in_the_rust_test_harness"]));
    assert!(String::from_utf8_lossy(&ran.stdout).contains("native_value_in_the_rust_test_harness ... ok"));
    let artifacts = f.succeeds("root-test-artifact", cargo("root-test", false, false)
        .args(["test", "--no-run", "--frozen", "--message-format=json"]));
    let artifact = artifacts.stdout.split(|&byte| byte == b'\n').find_map(|line| {
        let record: serde_json::Value = serde_json::from_slice(line).ok()?;
        (record["reason"] == "compiler-artifact" && record["profile"]["test"] == true)
            .then(|| record["executable"].as_str().map(PathBuf::from)).flatten()
    }).expect("Cargo reported the root test executable");
    let debug = f.succeeds("root-test-debug", Command::new("readelf")
        .args(["--debug-dump=info", "--wide"]).arg(artifact));
    assert!(String::from_utf8_lossy(&debug.stdout).lines().any(|line| line.contains("DW_AT_producer") && line.contains("Lustr")));

    let trace_path = f.root.join("trace.jsonl");
    let edited = source.replace("input ^ 19", "input ^ 18");
    for (name, optimized) in [("default", false), ("optimized-debug", true)] {
        let run = || {
            let mut command = cargo(name, false, false);
            command.args(["run", "--frozen"]);
            if optimized {
                command.env("CARGO_PROFILE_RELEASE_DEBUG", "2").arg("--release");
            }
            command
        };
        f.source("src/main.rs", source);
        assert_eq!(f.succeeds(&format!("{name}-before-debug-edit"), &mut run()).stdout, b"42\n");
        let start = native_work(&f, "async_program").len();
        f.source("src/main.rs", &edited);
        assert_eq!(f.succeeds(&format!("{name}-debug-edit"), &mut run()).stdout, b"43\n");
        let after = native_work(&f, "async_program");
        assert_eq!(after.len(), start + 1);
        native_debug_functions(&f, &format!("{name}-edited"), &f.root.join(name)
            .join(if optimized { "release" } else { "debug" }).join("async_program"), &["apply_mask"]);
    }

    let checksum_run = || {
        let mut command = cargo("checksum-dep-info", false, false);
        command.env_remove("CARGO_ENCODED_RUSTFLAGS").env("RUSTFLAGS", "-Zchecksum-hash-algorithm=blake3")
            .args(["run", "--release", "--frozen"]);
        command
    };
    {
        let deps = || {
            let root = f.root.join("checksum-dep-info/release/build/async_program");
            std::fs::read_dir(root).unwrap().find_map(|unit| {
                let dep_info = std::fs::read_to_string(unit.ok()?.path().join("out/async_program.d")).ok()?;
                dep_info.lines().find(|line| line.starts_with("# checksum:") && line.ends_with("src/main.rs")).map(str::to_owned)
            }).expect("Rust recorded the requested source checksum")
        };
        let start = std::fs::metadata(&trace_path).unwrap().len() as usize;
        f.source("src/main.rs", source);
        assert_eq!(f.succeeds("checksum-before-edit", &mut checksum_run()).stdout, b"42\n");
        let oracle_checksum = |label: &str| {
            f.succeeds(label, Command::new(&rust).current_dir(&f.root).env_remove("LD_LIBRARY_PATH")
                .args(["--edition=2024", "-Zchecksum-hash-algorithm=blake3", "--emit=dep-info=oracle.d", "src/main.rs"]));
            std::fs::read_to_string(f.root.join("oracle.d")).unwrap().lines()
                .find(|line| line.starts_with("# checksum:") && line.ends_with("src/main.rs")).unwrap().to_owned()
        };
        let original_checksum = deps();
        assert_eq!(original_checksum, oracle_checksum("source-checksum"));
        f.source("src/main.rs", &edited);
        assert_eq!(f.succeeds("checksum-edit", &mut checksum_run()).stdout, b"43\n");
        assert_ne!(deps(), original_checksum);
        assert_eq!(deps(), oracle_checksum("edited-checksum"));
        let after = std::fs::read_to_string(&trace_path).unwrap();
        assert_eq!(after[start..].lines().count(), 2);
        assert!(after[start..].lines().all(|row| row == r#"{"engine":"lust","entry":"daemon"}"#), "{after}");
        let executable = f.root.join("checksum-dep-info/release/async_program");
        let symbols = f.succeeds("checksum-native-symbols", Command::new("nm").arg(executable));
        assert!(String::from_utf8_lossy(&symbols.stdout).lines().any(|line| {
            line.split_whitespace().last().and_then(|name| name.strip_prefix("f_"))
                .is_some_and(|name| name.len() == 16 && name.bytes().all(|byte| byte.is_ascii_hexdigit()))
        }));
    }

    f.source("src/main.rs", source);
    let before = native_work(&f, "async_program").len();
    f.source("src/main.rs", &edited);
    let release = || {
        let mut command = cargo("release", false, false);
        command.args(["run", "--release", "--frozen"]);
        command
    };
    assert_eq!(f.succeeds("release-body-edit", &mut release()).stdout, b"43\n");
    assert_eq!(native_work(&f, "async_program").len(), before + 1);
    f.source("src/main.rs", &edited.replace("compute(57)", "compute(58)"));
    assert_eq!(f.succeeds("release-caller-edit", &mut release()).stdout, b"40\n");
    assert_eq!(native_work(&f, "async_program").len(), before + 2);

    // The retained owner caches individual objects, not a mixed link
    // record. Evict cached objects and require a real rebuild on edit.
    let mut evicted = 0;
    for file in std::fs::read_dir(f.root.join("native-cache")).unwrap() {
        let path = file.unwrap().path();
        if path.extension().is_some_and(|ext| ext == "o") {
            std::fs::remove_file(path).unwrap();
            evicted += 1;
        }
    }
    assert!(evicted > 0);
    f.source("src/main.rs", &edited.replace("compute(57)", "compute(59)"));
    assert_eq!(f.succeeds("release-native-object-repair", &mut release()).stdout, b"41\n");
    assert_eq!(native_work(&f, "async_program").len(), before + 3);

    let release_artifact = f.root.join("release/release/async_program");
    let existing = std::fs::read(&release_artifact).unwrap();
    f.source("src/main.rs", &edited.replace("input ^ 18", "input ^ false"));
    let rejected = f.invoke("release-invalid", &mut release());
    assert_eq!(rejected.status.code(), Some(101));
    assert!(rejected.stdout.is_empty());
    assert_eq!(std::fs::read(release_artifact).unwrap(), existing);
    f.source("src/main.rs", &root_test);
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT, LUSTR_TEST_ORACLE and binutils"]
fn mixed_cargo_keeps_native_integer_signatures_across_rust_async_calls() {
    let f = Fixture::new("mixed-integer-abi");
    f.source("Cargo.toml", "[package]\nname='mixed_integer'\nversion='0.1.0'\nedition='2024'\n");
    let mixed = async_method(INTEGER_ASYNC);
    let source = mixed.as_str();
    f.source("src/main.rs", source);
    f.succeeds("lockfile", f.command("cargo").args(["generate-lockfile", "--offline"]));
    let rust = std::env::var_os("LUSTR_TEST_ORACLE").expect("independent LUSTR_TEST_ORACLE");
    let assert_run = |label: &str, release: bool, oracle: bool, wanted: &[u8]| {
        let mut cargo = retained_cargo(&f);
        cargo.env("CARGO_TARGET_DIR", f.root.join(label)).env("CARGO_PROFILE_DEV_DEBUG", "0");
        if oracle { cargo.env("RUSTC", &rust); }
        cargo.args(["run", "--frozen"]);
        let profile = if release {
            cargo.env("CARGO_PROFILE_RELEASE_DEBUG", "2").arg("--release");
            "release"
        } else {
            "debug"
        };
        assert_eq!(f.succeeds(label, &mut cargo).stdout, wanted);
        let exe = f.root.join(label).join(profile).join("mixed_integer");
        let symbols = f.succeeds(&format!("{label}-symbols"), Command::new("nm").arg(&exe));
        let native = String::from_utf8_lossy(&symbols.stdout).lines().filter(|line|
            line.split_whitespace().last().and_then(|name| name.strip_prefix("f_"))
                .is_some_and(|suffix| suffix.len() == 16 && suffix.bytes().all(|byte| byte.is_ascii_hexdigit()))
        ).count();
        assert_eq!(native == 0, oracle, "{label}");
        if release && !oracle {
            native_debug_functions(&f, label, &exe, &[
                "signed8", "narrow8", "signed16", "narrow16", "signed_word", "unsigned_word",
            ]);
        }
    };
    let expected = b"-113 190 -32753 32766 16 39\n";
    for (label, release, oracle) in [
        ("debug-off", false, false), ("optimized-debug", true, false), ("original", true, true),
    ] {
        assert_run(label, release, oracle, expected);
    }
    let shadowed = format!("#[allow(non_camel_case_types)]\ntype u8 = u16;\n{}", source.replace("narrow8(129", "narrow8(512"));
    f.source("src/main.rs", &shadowed);
    assert_run("shadowed", true, false, b"-113 575 -32753 32766 16 39\n");
    assert_run("original-shadowed", true, true, b"-113 575 -32753 32766 16 39\n");
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT, LUSTR_TEST_ORACLE and binutils"]
fn mixed_native_function_retains_original_rust_type_alias() {
    let f = Fixture::new("mixed-native-type-alias");
    f.source("Cargo.toml", "[package]\nname='alias_program'\nversion='0.1.0'\nedition='2024'\n");
    let mixed = async_method(ALIAS_ASYNC);
    let source = mixed.as_str();
    f.source("src/main.rs", source);
    f.succeeds("lockfile", f.command("cargo").args(["generate-lockfile", "--offline"]));
    let rust = std::env::var_os("LUSTR_TEST_ORACLE").expect("independent LUSTR_TEST_ORACLE");
    let run = || {
        let mut command = retained_cargo(&f);
        command.args(["run", "--frozen"]);
        command
    };
    assert_eq!(f.succeeds("native-first", &mut run()).stdout, b"274\n");
    let binary = f.root.join("target/debug/alias_program");
    let has_native_body = |label: &str| {
        let symbols = f.succeeds(label, Command::new("nm").arg(&binary));
        assert!(String::from_utf8_lossy(&symbols.stdout).lines().any(|line| {
            line.split_whitespace().last().and_then(|name| name.strip_prefix("f_"))
                .is_some_and(|suffix| suffix.len() == 16 && suffix.bytes().all(|b| b.is_ascii_hexdigit()))
        }), "{label}");
    };
    has_native_body("initial-symbols");
    let oracle = || {
        let mut command = f.command("cargo");
        command.env("RUSTC", &rust).env("CARGO_TARGET_DIR", f.root.join("oracle")).args(["run", "--frozen"]);
        command
    };
    let original = f.succeeds("original", &mut oracle());
    assert_eq!(original.stdout, b"274\n");

    assert_eq!(native_work(&f, "alias_program").len(), 1);
    let edited = source.replace("input ^ 19", "input ^ 18");
    f.source("src/main.rs", &edited);
    assert_eq!(f.succeeds("native-edit", &mut run()).stdout, b"275\n");
    let edited_work = native_work(&f, "alias_program");
    assert_eq!(edited_work.len(), 2);
    assert_eq!(edited_work[1]["mode"], "bodies");
    assert_eq!(edited_work[1]["checked"], 1);
    assert_eq!(f.succeeds("original-edit", &mut oracle()).stdout, b"275\n");

    let narrow = edited.replace("type Word = u64", "type Word = u16");
    f.source("src/main.rs", &narrow);
    assert_eq!(f.succeeds("alias-edit", &mut run()).stdout, b"275\n");
    has_native_body("changed-alias-symbols");
    let narrowed = native_work(&f, "alias_program");
    assert_eq!(narrowed.len(), 3);
    assert_eq!(narrowed[2]["mode"], "full");
    assert!(narrowed[2]["invalidated"].as_u64().unwrap() > 0);
    assert_eq!(f.succeeds("original-narrow", &mut oracle()).stdout, b"275\n");

    let previous = std::fs::read(&binary).unwrap();
    f.source("src/main.rs", &narrow.replace("type Word = u16", "type Word = u8"));
    let invalid = f.invoke("bad-alias", &mut run());
    assert_eq!(invalid.status.code(), Some(101));
    assert!(invalid.stdout.is_empty());
    assert!(String::from_utf8_lossy(&invalid.stderr).contains("literal out of range"));
    let rejected_by_rust = f.invoke("original-bad-alias", &mut oracle());
    assert_eq!(rejected_by_rust.status.code(), Some(101));
    assert!(rejected_by_rust.stdout.is_empty());
    assert!(String::from_utf8_lossy(&rejected_by_rust.stderr).contains("literal out of range"));
    assert_eq!(std::fs::read(&binary).unwrap(), previous);
    f.source("src/main.rs", &narrow);
    assert_eq!(f.succeeds("repaired", &mut run()).stdout, b"275\n");
    has_native_body("repaired-symbols");
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT, LUSTR_TEST_ORACLE and binutils"]
fn ordinary_cargo_retains_native_conditional_bodies_in_a_mixed_program() {
    let f = Fixture::new("mixed-native-control-flow");
    f.source("Cargo.toml", "[package]\nname='branch_program'\nversion='0.1.0'\nedition='2024'\n");
    let mixed = async_method(BRANCH_ASYNC);
    let source = mixed.as_str();
    f.source("src/main.rs", source);
    f.succeeds("lockfile", f.command("cargo").args(["generate-lockfile", "--offline"]));
    let original = std::env::var_os("LUSTR_TEST_ORACLE").expect("independent LUSTR_TEST_ORACLE");
    let run = |oracle: bool| {
        let mut command = retained_cargo(&f);
        if oracle {
            command.env("RUSTC", &original).env("CARGO_TARGET_DIR", f.root.join("oracle"));
        }
        command.args(["run", "--frozen"]);
        command
    };
    assert_eq!(f.succeeds("original", &mut run(true)).stdout, b"-1 -3\n");
    assert_eq!(f.succeeds("native", &mut run(false)).stdout, b"-1 -3\n");
    let executable = f.root.join("target/debug/branch_program");
    let symbols = f.succeeds("native-symbols", Command::new("nm").arg(&executable));
    assert!(String::from_utf8_lossy(&symbols.stdout).lines().any(|line| {
        line.split_whitespace().last().and_then(|name| name.strip_prefix("f_"))
            .is_some_and(|suffix| suffix.len() == 16 && suffix.bytes().all(|byte| byte.is_ascii_hexdigit()))
    }));

    assert_eq!(native_work(&f, "branch_program").len(), 1);
    let edited = source.replace("left ^ 3", "left ^ 2");
    f.source("src/main.rs", &edited);
    assert_eq!(f.succeeds("native-edit", &mut run(false)).stdout, b"-2 -3\n");
    assert_eq!(f.succeeds("original-edit", &mut run(true)).stdout, b"-2 -3\n");
    let branches = native_work(&f, "branch_program");
    assert_eq!(branches.len(), 2);
    assert_eq!(branches[1]["mode"], "bodies");
    assert_eq!(branches[1]["checked"], 1);

    let valid = std::fs::read(&executable).unwrap();
    f.source("src/main.rs", &edited.replace("left ^ 2", "false"));
    for is_oracle in [false, true] {
        let label = if is_oracle { "original-invalid" } else { "native-invalid" };
        let failure = f.invoke(label, &mut run(is_oracle));
        assert_eq!(failure.status.code(), Some(101));
        assert!(failure.stdout.is_empty());
    }
    assert_eq!(std::fs::read(&executable).unwrap(), valid);
    f.source("src/main.rs", &edited);
    assert_eq!(f.succeeds("repaired", &mut run(false)).stdout, b"-2 -3\n");
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT, LUSTR_TEST_ORACLE and binutils"]
fn mixed_cargo_link_reuse_tracks_transitive_rust_archives() {
    let f = Fixture::new("mixed-cargo-dependency-reuse");
    f.source("Cargo.toml", r#"
[package]
name = "dep_program"
version = "0.1.0"
edition = "2024"
[dependencies]
provider = { path = "provider" }
"#);
    f.source("provider/Cargo.toml", r#"
[package]
name = "provider"
version = "0.1.0"
edition = "2024"
[dependencies]
value = { path = "../value" }
"#);
    f.source("provider/src/lib.rs", "#![no_std]\npub use value::OFFSET;\n");
    f.source("value/Cargo.toml", "[package]\nname='value'\nversion='0.1.0'\nedition='2024'\n");
    let original_value = "#![no_std]\npub const OFFSET: u16 = 13;\n";
    f.source("value/src/lib.rs", original_value);
    let source = r#"
use std::future::Future;
use std::pin::pin;
use std::task::{Context, Poll, Waker};

fn mask(input: u16) -> u16 { input ^ 19 }

async fn evaluate() -> u16 {
    let input = std::future::ready(42).await;
    mask(input) ^ provider::OFFSET
}

fn main() {
    let mut task = pin!(evaluate());
    let mut context = Context::from_waker(Waker::noop());
    let Poll::Ready(value) = task.as_mut().poll(&mut context) else { unreachable!() };
    println!("{value}");
}
"#;
    f.source("src/main.rs", source);
    f.succeeds("lockfile", f.command("cargo").args(["generate-lockfile", "--offline"]));
    let matching_rust = std::env::var_os("LUSTR_TEST_ORACLE").expect("independent LUSTR_TEST_ORACLE");
    let run = |oracle: bool| {
        let mut command = retained_cargo(&f);
        if oracle {
            command.env("RUSTC", &matching_rust).env("CARGO_TARGET_DIR", f.root.join("oracle"));
        }
        command.args(["run", "--frozen"]);
        command
    };
    let builds = |app, dep| {
        let history = native_work(&f, "dep_program");
        assert_eq!(history.len(), app);
        assert_eq!(native_work(&f, "value").len(), dep);
        assert_eq!(native_work(&f, "provider").len(), dep);
        let latest = history.last().unwrap();
        if app == 2 || app == 4 {
            assert_eq!(latest["mode"], "bodies");
            assert_eq!(latest["checked"], 1);
            assert_eq!(latest["direct_metadata_reused"], 1);
        } else {
            assert_eq!(latest["mode"], "full");
            assert_eq!(latest["direct_metadata_opened"], 1);
            if app == 3 { assert!(latest["invalidated"].as_u64().unwrap() > 0); }
        }
    };
    assert_eq!(f.succeeds("cold", &mut run(false)).stdout, b"52\n");
    assert_eq!(f.succeeds("original-cold", &mut run(true)).stdout, b"52\n");
    builds(1, 1);

    let changed = source.replace("input ^ 19", "input ^ 18");
    f.source("src/main.rs", &changed);
    assert_eq!(f.succeeds("body-edit", &mut run(false)).stdout, b"53\n");
    assert_eq!(f.succeeds("original-edit", &mut run(true)).stdout, b"53\n");
    builds(2, 1);

    f.source("value/src/lib.rs", &original_value.replace("13", "14"));
    assert_eq!(f.succeeds("dependency-edit", &mut run(false)).stdout, b"54\n");
    assert_eq!(f.succeeds("original-dependency-edit", &mut run(true)).stdout, b"54\n");
    builds(3, 2);

    f.source("src/main.rs", source);
    assert_eq!(f.succeeds("second-body-edit", &mut run(false)).stdout, b"55\n");
    builds(4, 2);
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT, LUSTR_TEST_ORACLE and binutils"]
fn rust_attribute_named_test_can_change_the_mixed_crate_namespace() {
    let f = Fixture::new("mixed-test-macro-shadow");
    f.source("Cargo.toml", r#"
[package]
name = "shadowed_test"
version = "0.1.0"
edition = "2024"
[dependencies]
test_attr = { path = "attr" }
"#);
    f.source("attr/Cargo.toml", r#"
[package]
name = "test_attr"
version = "0.1.0"
edition = "2024"
[lib]
proc-macro = true
"#);
    f.source("attr/src/lib.rs", r##"
use proc_macro::TokenStream;
#[proc_macro_attribute]
pub fn test(_: TokenStream, _: TokenStream) -> TokenStream {
    r#"
#[allow(non_camel_case_types)]
struct u64(::core::primitive::u64);

impl ::core::ops::BitXor<::core::primitive::u64> for u64 {
    type Output = Self;
    fn bitxor(self, rhs: ::core::primitive::u64) -> Self {
        Self(self.0 ^ (rhs << 1))
    }
}
"#.parse().unwrap()
}
"##);
    f.source("src/main.rs", r#"
use test_attr::test;

#[test]
fn generates_a_type() {}

fn apply_mask(input: u64) -> u64 { input ^ 19 }
fn main() { println!("{}", apply_mask(u64(57)).0); }
"#);
    f.succeeds("lockfile", f.command("cargo").args(["generate-lockfile", "--offline"]));
    let lustr = f.succeeds("lustr-run", f.command("cargo").args(["run", "--frozen"]));
    let original = f.succeeds("original-run", f.command("cargo")
        .env("CARGO_TARGET_DIR", f.root.join("original"))
        .env("RUSTC", std::env::var_os("LUSTR_TEST_ORACLE").unwrap())
        .args(["run", "--frozen"]));
    assert_eq!(lustr.stdout, b"31\n");
    assert_eq!(lustr.stdout, original.stdout);
    let symbols = f.succeeds("symbols", Command::new("nm").arg(f.root.join("target/debug/shadowed_test")));
    assert!(!String::from_utf8_lossy(&symbols.stdout).lines().any(|line|
        line.split_whitespace().last().is_some_and(|name|
            name.len() == 18 && name.strip_prefix("f_").is_some_and(|suffix| suffix.bytes().all(|byte| byte.is_ascii_hexdigit())))));
    let trace = f.root.join("trace.jsonl");
    let original_trace = std::fs::read_to_string(&trace).unwrap();
    assert!(original_trace.contains("\"entry\":\"rust-complement\""));
    let path = f.root.join("src/main.rs");
    let original_source = std::fs::read_to_string(&path).unwrap();
    f.source("src/main.rs", &original_source.replace("test_attr::test", "test_attr::missing"));
    let refused = f.invoke("missing", f.command("cargo").args(["check", "--frozen"]));
    assert_eq!(refused.status.code(), Some(101));
    assert!(String::from_utf8_lossy(&refused.stderr).contains("unresolved import"));
    let later = std::fs::read_to_string(trace).unwrap();
    let native_expansion = f.package.join("libexec/lustr-macro-expansion/bin/lustr-expand-proc-macro").is_file();
    assert_eq!(later[original_trace.len()..].contains("\"entry\":\"rust-complement\""), !native_expansion, "{later}");
    f.source("src/main.rs", &original_source);
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and LUSTR_TEST_ORACLE"]
fn ordinary_cargo_runs_mixed_procedural_macros_once() {
    let f = Fixture::new("cargo-procedural-macro-effects");
    f.source("Cargo.toml", r#"
[package]
name = "macro_effects"
version = "0.1.0"
edition = "2024"
[dependencies]
trace_macros = { path = "macros" }
"#);
    f.source("macros/Cargo.toml", r#"
[package]
name = "trace_macros"
version = "0.1.0"
edition = "2024"
[lib]
proc-macro = true
"#);
    f.source("macros/src/lib.rs", r#"
use proc_macro::TokenStream;
use std::{fs::OpenOptions, io::Write};

fn record(marker: &[u8]) {
    let path = std::env::var_os("MACRO_ONCE_RECORD").unwrap();
    OpenOptions::new().create(true).append(true).open(path).unwrap().write_all(marker).unwrap();
}

#[proc_macro]
pub fn mark(_: TokenStream) -> TokenStream {
    record(b"function-like\n");
    "7u64".parse().unwrap()
}

#[proc_macro_attribute]
pub fn test(_: TokenStream, item: TokenStream) -> TokenStream {
    record(b"attribute\n");
    item
}
"#);
    f.source("src/main.rs", "fn main() {}\n");
    f.succeeds("lockfile", f.command("cargo").args(["generate-lockfile", "--offline"]));
    let rust = std::env::var_os("LUSTR_TEST_ORACLE").expect("independent LUSTR_TEST_ORACLE");
    for (form, attribute, expected) in [
        ("imported", "use trace_macros::test;\n#[test]", &["attribute", "function-like"][..]),
        ("grouped", "use trace_macros::{test};\n#[test]", &["attribute", "function-like"][..]),
        ("qualified", "#[trace_macros::test]", &["attribute", "function-like"][..]),
        ("disabled", "#[cfg(any())]\n#[trace_macros::test]", &["function-like"][..]),
    ] {
        f.source("src/main.rs", &format!(
            "{attribute}\nfn annotated() {{}}\nfn main() {{ println!(\"{{}}\", trace_macros::mark!()); }}\n"
        ));
        for (engine, oracle) in [("lustr", false), ("rust", true)] {
            let label = format!("{form}-{engine}");
            let record = f.root.join(format!("{label}.effects"));
            let mut cargo = f.command("cargo");
            cargo.env("CARGO_TARGET_DIR", f.root.join(&label)).env("MACRO_ONCE_RECORD", &record);
            if oracle {
                cargo.env("RUSTC", &rust);
            }
            assert_eq!(f.succeeds(&label, cargo.args(["run", "--frozen"])).stdout, b"7\n");
            let effects = std::fs::read_to_string(record).unwrap();
            let mut effects = effects.lines().collect::<Vec<_>>();
            effects.sort_unstable();
            assert_eq!(effects, expected, "{label}");
        }
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT, LUSTR_TEST_ORACLE and binutils"]
fn ordinary_cargo_uses_the_rust_context_for_unrepresented_dependencies() {
    let f = Fixture::new("cargo-rust-dependency-context");
    f.source("Cargo.toml", "[workspace]\nmembers=[\"producer\",\"app\"]\nresolver=\"3\"\n");
    f.source("producer/Cargo.toml", "[package]\nname=\"producer\"\nversion=\"0.1.0\"\nedition=\"2024\"\n");
    f.source("app/Cargo.toml", "[package]\nname=\"app\"\nversion=\"0.1.0\"\nedition=\"2024\"\n\n[dependencies]\nproducer={path=\"../producer\"}\n");
    f.source("producer/src/lib.rs", r#"
pub struct Counter(pub u64);
pub trait Value { fn value(&self) -> u64; }
impl Value for Counter { fn value(&self) -> u64 { self.0 } }
pub async fn preserve(input: Counter) -> u64 { input.value() }
"#);
    let program = r#"
use producer::{Counter, Value};

fn mask(input: u64) -> u64 { input ^ 19 }

fn main() { println!("{}", mask(Counter(57).value())); }
"#;
    let source = f.source("app/src/main.rs", program);
    let rust = std::env::var_os("LUSTR_TEST_ORACLE").expect("independent LUSTR_TEST_ORACLE");
    for (name, original) in [("mixed", false), ("original", true)] {
        let cargo = || {
            let mut command = f.command("cargo");
            command.env("CARGO_TARGET_DIR", f.root.join(name)).env("CARGO_PROFILE_DEV_DEBUG", "0");
            if original { command.env("RUSTC", &rust); }
            command
        };
        if !original {
            f.succeeds("lockfile", cargo().args(["generate-lockfile", "--offline"]));
        }
        f.succeeds(&format!("{name}-check"), cargo().args(["check", "--workspace", "--frozen"]));
        let run = f.succeeds(&format!("{name}-run"), cargo().args(["run", "-p", "app", "--frozen"]));
        assert_eq!(run.stdout, b"42\n");
        let exe = f.root.join(name).join("debug/app");
        let symbols = f.succeeds(&format!("{name}-symbols"), Command::new("nm").arg(exe));
        let symbols = String::from_utf8(symbols.stdout).unwrap();
        let native = symbols.lines().filter(|line| line.split_whitespace().last()
            .and_then(|name| name.strip_prefix("f_")).is_some_and(|suffix| {
                suffix.len() == 16 && suffix.bytes().all(|byte| byte.is_ascii_hexdigit())
            })).count();
        assert_eq!(native, usize::from(!original));
    }
    assert_eq!(std::fs::read_to_string(&source).unwrap(), program);
    let trace = std::fs::read_to_string(f.root.join("trace.jsonl")).unwrap();
    assert!(trace.matches("\"entry\":\"rust-complement\"").count() >= 4, "{trace}");

    let invalid = f.source("libbroken.rmeta", "invalid Rust metadata\n");
    let simple = f.source("invalid-import.rs", "extern crate broken; fn main() {}\n");
    let response = f.invoke("malformed-metadata", f.command("rustc").args([
        "--crate-name", "invalid_import", "--edition=2024", "--emit=metadata", "--extern",
    ]).arg(format!("broken={}", invalid.display())).arg(simple).arg("-o").arg(f.root.join("failed.rmeta")));
    assert!(!response.status.success());
    assert!(!f.root.join("failed.rmeta").exists());
    let after = std::fs::read_to_string(f.root.join("trace.jsonl")).unwrap();
    assert!(!after[trace.len()..].contains("\"entry\":\"rust-complement\""));
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
fn native_binary_edition_and_object_survive_the_wire() {
    use transport_protocol::{Cmd, Edition, Invocation, encode, parse_args, read_request};
    let parse = |args: &[&str]| lustr_compiler::native_request(
        &args.iter().map(std::ffi::OsString::from).collect::<Vec<_>>());
    let decode = |args: &[&str]| {
        let native = parse(args).unwrap();
        let Some(Invocation::Compile { req, .. }) = parse_args(&native.args) else { panic!("{:?}", native.args) };
        let decoded = read_request(&mut std::io::Cursor::new(encode(&req))).unwrap();
        assert_eq!(req.session, decoded.session);
        assert_eq!(req.out, decoded.out);
        decoded
    };
    let mut obj = decode(&["--edition=2021", "--emit=obj", "src/main.rs", "-o", "result.o"]);
    let key = obj.session.library.as_ref().unwrap();
    assert_eq!(key.edition, Edition::Rust2021);
    assert!(key.standalone && key.emit_object && key.is_executable());
    assert_ne!(obj.session, decode(&["--edition=2021", "--emit=link", "src/main.rs", "-o", "result.o"]).session);
    let other = decode(&["--edition", "2024", "--emit", "obj", "src/main.rs", "-o", "result.o"]);
    assert_ne!(obj.session, other.session);
    assert_eq!(other.session.library.as_ref().unwrap().edition, Edition::Rust2024);
    obj.cmd = Cmd::Check;
    assert!(read_request(&mut std::io::Cursor::new(encode(&obj))).is_err());
    let implicit = decode(&["--edition=2021", "--emit=obj", "some-unit.rs", "--out-dir=artifacts", "-Cextra-filename=-a"]);
    assert!(implicit.out.ends_with("artifacts/some_unit-a.o"));
    let custom = decode(&["--edition=2021", "--emit=obj=custom name.o", "main.rs"]);
    assert!(custom.out.ends_with("custom name.o"));
    for args in [
        &["--edition=2021", "--emit=obj", "--crate-type=lib", "main.rs", "-Cembed-bitcode=no"][..],
        &["--edition=2018", "--emit=obj", "main.rs"],
        &["--edition=2021", "--emit=obj,link", "main.rs"],
        &["--edition=2021", "--emit=obj", "main.rs", "-o", "main.rs"],
        &["--edition=2024", "--emit=obj", "main.rs", "--extern", "dep=libdep.rlib"],
    ] {
        assert!(parse(args).is_none(), "{args:?}");
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn native_cargo_edition_2021_checks_runs_and_emits_a_relocatable_object() {
    let f = Fixture::new("native-cargo-edition");
    f.source("Cargo.toml", "[package]\nname=\"edition_fixture\"\nversion=\"0.1.0\"\nedition=\"2021\"\n");
    let source = f.source("src/main.rs", r#"
fn main() {
    let answer = [1, 2, 3].into_iter().map(|n| n * 7).sum::<u32>();
    println!("{answer}");
}
"#);
    let oracle = std::env::var_os("LUSTR_TEST_ORACLE").expect("independent LUSTR_TEST_ORACLE");
    f.succeeds("lockfile", f.native_cargo().args(["generate-lockfile", "--offline"]));
    for original in [true, false] {
        let label = if original { "sdk" } else { "native" };
        let cargo = || {
            let mut c = f.native_cargo();
            c.env_remove("CARGO_PROFILE_DEV_DEBUG").env("CARGO_TARGET_DIR", f.root.join(label));
            if original { c.env("RUSTC", &oracle); }
            c
        };
        f.succeeds(&format!("{label}-check"), cargo().args(["check", "--frozen"]));
        let run = f.succeeds(&format!("{label}-run"), cargo().args(["run", "--frozen"]));
        assert_eq!(run.stdout, b"42\n");
    }
    assert_eq!(f.engine(), "lust");
    let object = f.root.join("result.o");
    f.succeeds("object", f.command("rustc").env("LUSTR_DENY_RUST_DRIVER", "1")
        .args(["--edition=2021", "--emit=obj"]).arg(&source).arg("-o").arg(&object));
    let bytes = std::fs::read(&object).unwrap();
    assert_eq!(&bytes[..7], b"\x7fELF\x02\x01\x01");
    assert_eq!(&bytes[16..20], &[1, 0, 62, 0]);
    let exe = f.root.join("from-object");
    f.succeeds("link", Command::new("clang++").arg(&object).args(["-lm", "-pthread", "-o"]).arg(&exe));
    assert_eq!(f.succeeds("run-object", &mut Command::new(&exe)).stdout, b"42\n");
    f.source("src/main.rs", "fn main() { let _: u64 = false; }\n");
    let invalid = f.invoke("invalid", f.native_cargo().args(["check", "--frozen"])
        .env_remove("CARGO_PROFILE_DEV_DEBUG").env("CARGO_TARGET_DIR", f.root.join("invalid")));
    assert_eq!(invalid.status.code(), Some(101));
    assert!(String::from_utf8_lossy(&invalid.stderr).contains("E0308"));
    assert!(!f.root.join("invalid/debug/edition_fixture").exists());
    let trace = std::fs::read_to_string(f.root.join("trace.jsonl")).unwrap();
    assert!(trace.lines().all(|line| line.contains("\"engine\":\"lust\"") || line.contains("\"engine\":\"lust-failed\"")), "{trace}");
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn native_binary_editions_keep_distinct_expansions_bindings_and_temporary_scopes() {
    let f = Fixture::new("native-binary-editions");
    let oracle = std::env::var_os("LUSTR_TEST_ORACLE").expect("independent LUSTR_TEST_ORACLE");
    let program = r#"
macro_rules! which {
    ($e:expr) => { 24 };
    (const $e:expr) => { 21 };
}
struct D(u32);
impl Drop for D { fn drop(&mut self) { println!("{}", self.0); } }
fn inspect(_: &D) -> u32 { 3 }
fn main() {
    println!("{}", which!(const { 0 }));
    let n = { let _a = D(1); inspect(&D(2)) };
    println!("{}", n);
    if let None = Some(D(4)) { println!("bad"); } else { println!("else"); }
}
"#;
    let modes = r#"
fn main() {
    let gen = [40u32, 7];
    let [mut x, _] = &gen;
    x += 2;
    println!("{}", x);
}
"#;
    let boxed = r#"
fn main() {
    let b = vec![42u32].into_boxed_slice();
    let mut it = b.into_iter();
    println!("{} {}", *it.next().unwrap(), b[0]);
}
"#;
    let chain = "fn main() { if let Some(n) = Some(7) && n > 3 { println!(\"{}\", n); } }";
    for (index, (text, edition, expected)) in [
        (program, "2021", Some("21\n1\n2\n3\nelse\n4\n")),
        (program, "2024", Some("24\n2\n1\n3\n4\nelse\n")),
        (program, "2021", Some("21\n1\n2\n3\nelse\n4\n")),
        (modes, "2021", Some("42\n")), (modes, "2024", None),
        (boxed, "2021", Some("42 42\n")), (boxed, "2024", None),
        (chain, "2021", None), (chain, "2024", Some("7\n")),
    ].into_iter().enumerate() {
        let source = f.source("main.rs", text);
        for original in [true, false] {
            let label = format!("{}-{index}", if original { "sdk" } else { "native" });
            let mut command = if original { Command::new(&oracle) } else { f.command("rustc") };
            let output = f.root.join(&label);
            let build = f.invoke(&format!("build-{label}"), command.current_dir(&f.root)
                .env("LUSTR_DENY_RUST_DRIVER", "1").args(["--crate-name=edition_fixture", "--edition", edition, "-Cdebuginfo=2"])
                .arg(&source).arg("-o").arg(&output));
            if let Some(expected) = expected {
                assert!(build.status.success(), "{label} {}", String::from_utf8_lossy(&build.stderr));
                assert_eq!(f.succeeds(&label, &mut Command::new(&output)).stdout, expected.as_bytes());
            } else {
                assert_eq!(build.status.code(), Some(1), "{label} {}", String::from_utf8_lossy(&build.stderr));
                assert!(!output.exists());
            }
        }
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn installed_cargo_routes_ordinary_options_to_the_retained_compiler() {
    let f = Fixture::new("cargo-ordinary-rust-options");
    f.source("Cargo.toml", "[package]\nname=\"edition_fixture\"\nversion=\"0.1.0\"\nedition=\"2021\"\n");
    let source = f.source("src/main.rs", r#"
fn main() {
    let answer = [1, 2, 3].into_iter().map(|n| n * 7).sum::<u32>();
    println!("{answer}");
}
"#);
    let original = std::env::var_os("LUSTR_TEST_ORACLE").expect("independent LUSTR_TEST_ORACLE");
    f.succeeds("lockfile", f.command("cargo").args(["generate-lockfile", "--offline"]));
    for (name, oracle) in [("lustr", false), ("original", true)] {
        let cargo = || {
            let mut command = f.command("cargo");
            command.env("CARGO_TARGET_DIR", f.root.join(name));
            if oracle { command.env("RUSTC", &original); }
            command
        };
        f.succeeds(&format!("{name}-check"), cargo().args(["check", "--frozen"]));
        let response = f.succeeds(&format!("{name}-run"), cargo().args(["run", "--frozen"]));
        assert_eq!(response.stdout, b"42\n");
    }
    let trace = std::fs::read_to_string(f.root.join("trace.jsonl")).unwrap();
    assert!(!trace.is_empty() && trace.lines().all(|row| row == r#"{"engine":"lust","entry":"daemon"}"#), "{trace}");

    let object = f.root.join("result.o");
    f.succeeds("object", f.command("rustc").args(["--edition=2021", "--emit=obj"])
        .arg(&source).arg("-o").arg(&object));
    assert_eq!(&std::fs::read(object).unwrap()[..4], b"\x7fELF");
    f.source("src/main.rs", "fn main() { let _: u64 = false; }\n");
    let response = f.invoke("invalid", f.command("cargo").args(["check", "--frozen"])
        .env("CARGO_TARGET_DIR", f.root.join("invalid")));
    assert_eq!(response.status.code(), Some(101));
    assert!(String::from_utf8_lossy(&response.stderr).contains("E0308"));
    assert!(!f.root.join("invalid/debug/edition_fixture").exists());
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn ordinary_cargo_resolves_transitive_rust_metadata() {
    let f = Fixture::new("cargo-rust-transitive-context");
    f.source("Cargo.toml", "[workspace]\nmembers=[\"app\",\"bridge\",\"provider\"]\nresolver=\"3\"\n");
    for (name, versioned) in [
        ("app", "[dependencies]\nbridge={path=\"../bridge\"}\n"),
        ("bridge", "[dependencies]\nprovider={path=\"../provider\"}\n"),
        ("provider", ""),
    ] {
        f.source(&format!("{name}/Cargo.toml"), &format!(
            "[package]\nname=\"{name}\"\nversion=\"0.1.0\"\nedition=\"2024\"\n{versioned}"));
    }
    f.source("provider/src/lib.rs", r#"
pub struct Counter(pub u64);
pub trait Value { fn value(self) -> u64; }
impl Value for Counter { fn value(self) -> u64 { self.0 } }
pub async fn value(counter: Counter) -> u64 { counter.value() }
"#);
    f.source("bridge/src/lib.rs", r#"
pub use provider::Value;
pub fn convert(value: u64) -> provider::Counter { provider::Counter(value) }
"#);
    f.source("app/src/main.rs", r#"
use bridge::Value;
fn mask(value: u64) -> u64 { value ^ 19 }
fn main() { println!("{}", mask(bridge::convert(57).value())); }
"#);
    let oracle = std::env::var_os("LUSTR_TEST_ORACLE").expect("independent LUSTR_TEST_ORACLE");
    f.succeeds("lockfile", f.command("cargo").args(["generate-lockfile", "--offline"]));
    let cargo = |name: &str, original: bool| {
        let mut command = f.command("cargo");
        command.env("CARGO_TARGET_DIR", f.root.join(name)).env("CARGO_PROFILE_DEV_DEBUG", "0");
        if original { command.env("RUSTC", &oracle); }
        command
    };
    for (name, original) in [("lustr", false), ("original", true)] {
        f.succeeds(&format!("{name}-check"), cargo(name, original).args(["check", "--workspace", "--frozen"]));
        let result = f.succeeds(&format!("{name}-run"), cargo(name, original).args(["run", "-p", "app", "--frozen"]));
        assert_eq!(result.stdout, b"42\n");
    }
    f.source("bridge/src/lib.rs", "pub fn convert(value: u64) -> provider::Counter { provider::Counter(value == 0) }\n");
    for (name, original) in [("lustr-invalid", false), ("original-invalid", true)] {
        let result = f.invoke(name, cargo(name, original).args(["check", "--workspace", "--frozen"]));
        assert_eq!(result.status.code(), Some(101));
        assert!(String::from_utf8_lossy(&result.stderr).contains("E0308"));
        assert!(!f.root.join(name).join("debug/app").exists());
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn installed_rust_reports_the_requested_non_host_target() {
    let f = Fixture::new("cargo-cross-target-discovery");
    let original = std::env::var_os("LUSTR_TEST_ORACLE").expect("independent LUSTR_TEST_ORACLE");
    for target in [vec!["--target", "wasm32-unknown-unknown"], vec!["--target=wasm32-unknown-unknown"]] {
        let query = [
            "-", "--crate-name", "probe", "--crate-type=cdylib",
            "--print=file-names", "--print=cfg", "--print=split-debuginfo",
        ];
        let expected = f.succeeds("original-wasm-discovery",
            Command::new(&original).current_dir(&f.root).env_remove("LD_LIBRARY_PATH").args(query).args(&target));
        let answer = f.succeeds("lustr-wasm-discovery", f.command("rustc").args(query).args(&target));
        assert_eq!(answer.stdout, expected.stdout);
        assert!(String::from_utf8_lossy(&answer.stdout).contains("target_arch=\"wasm32\""));
    }
    let original = f.succeeds("original-target-list",
        Command::new(&original).current_dir(&f.root).env_remove("LD_LIBRARY_PATH").arg("--print=target-list"));
    let answer = f.succeeds("lustr-target-list", f.command("rustc").args(["--print", "target-list"]));
    assert_eq!(answer.stdout, original.stdout);
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT, LUSTR_TEST_ORACLE and binutils"]
fn ordinary_cargo_checks_unsafe_in_the_pinned_rust_compiler() {
    let f = Fixture::new("cargo-unsafe-composition");
    f.source("Cargo.toml", "[package]\nname=\"unsafe_composition\"\nversion=\"0.1.0\"\nedition=\"2024\"\n");
    let source = r#"
fn mask(value: u64) -> u64 { value ^ 19 }
unsafe fn load(pointer: *const u64) -> u64 { unsafe { *pointer } }
fn main() {
    let value = unsafe { load(&57) };
    println!("{}", mask(value));
}
"#;
    let path = f.source("src/main.rs", source);
    let original = std::env::var_os("LUSTR_TEST_ORACLE").expect("independent LUSTR_TEST_ORACLE");
    f.succeeds("lockfile", f.command("cargo").args(["generate-lockfile", "--offline"]));
    let cargo = |lane: &str, oracle: bool| {
        let mut command = f.command("cargo");
        command.env("CARGO_PROFILE_DEV_DEBUG", "0").env("CARGO_TARGET_DIR", f.root.join(lane));
        if oracle { command.env("RUSTC", &original); }
        command
    };
    for (lane, oracle) in [("lustr", false), ("original", true)] {
        f.succeeds(&format!("{lane}-check"), cargo(lane, oracle).args(["check", "--frozen"]));
        let run = f.succeeds(&format!("{lane}-run"), cargo(lane, oracle).args(["run", "--frozen"]));
        assert_eq!(run.stdout, b"42\n");
    }
    assert_eq!(std::fs::read_to_string(path).unwrap(), source);
    let binary = f.root.join("lustr/debug/unsafe_composition");
    let symbols = f.succeeds("native-symbols", Command::new("nm").arg(binary));
    assert!(String::from_utf8_lossy(&symbols.stdout).lines().any(|line|
        line.split_whitespace().last().and_then(|name| name.strip_prefix("f_"))
            .is_some_and(|id| id.len() == 16 && id.bytes().all(|byte| byte.is_ascii_hexdigit()))));

    f.source("src/main.rs", &source.replace("unsafe { load(&57) }", "load(&57)"));
    for (lane, oracle) in [("lustr-invalid", false), ("original-invalid", true)] {
        let response = f.invoke(lane, cargo(lane, oracle).args(["build", "--frozen"]));
        assert_eq!(response.status.code(), Some(101));
        assert!(String::from_utf8_lossy(&response.stderr).contains("E0133"));
        assert!(!f.root.join(lane).join("debug/unsafe_composition").exists());
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn cargo_runs_proc_macro_unit_tests_with_the_matching_rust_runtime() {
    let f = Fixture::new("cargo-proc-macro-test-runtime");
    f.source("Cargo.toml", "[package]\nname=\"macro_unit_test\"\nversion=\"0.1.0\"\nedition=\"2024\"\n\n[lib]\nproc-macro=true\n");
    f.source("src/lib.rs", r#"
extern crate proc_macro;
use proc_macro::TokenStream;

#[proc_macro]
pub fn preserve(input: TokenStream) -> TokenStream { input }

#[test]
fn observed_test_body() { assert_eq!(6 * 7, 42); }
"#);
    let original = std::env::var_os("LUSTR_TEST_ORACLE").expect("independent LUSTR_TEST_ORACLE");
    f.succeeds("lockfile", f.command("cargo").args(["generate-lockfile", "--offline"]));
    for (lane, oracle) in [("lustr", false), ("original", true)] {
        let mut cargo = f.command("cargo");
        cargo.args(["test", "--frozen", "--lib"]).env("CARGO_TARGET_DIR", f.root.join(lane));
        if oracle { cargo.env("RUSTC", &original); }
        let result = f.succeeds(lane, &mut cargo);
        assert!(String::from_utf8_lossy(&result.stdout).contains("test observed_test_body ... ok"));
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn cargo_native_library_keeps_crlf_source_and_rust_metadata() {
    let f = Fixture::new("cargo-native-crlf-library");
    f.source("Cargo.toml", "[package]\nname=\"native_crlf\"\nversion=\"0.1.0\"\nedition=\"2024\"\n");
    let source = "#![no_std]\n\n/// Identity.\n/** More\n * information. */\npub fn identity(value: u64) -> u64 {\n    value\n}\n";
    let source_path = f.source("src/lib.rs", source);
    let consumer = f.source("consumer.rs", "fn main() { assert_eq!(native_crlf::identity(42), 42); }\n");
    let original = std::env::var_os("LUSTR_TEST_ORACLE").expect("independent LUSTR_TEST_ORACLE");
    f.succeeds("lockfile", f.command("cargo").args(["generate-lockfile", "--offline"]));
    for (label, text) in [
        ("lf", source.to_owned()),
        ("crlf", source.replace('\n', "\r\n")),
        ("bom", format!("\u{feff}{source}")),
        ("bom-crlf", format!("\u{feff}{}", source.replace('\n', "\r\n"))),
    ] {
        f.source("src/lib.rs", &text);
        for (operation, extension) in [("check", ".rmeta"), ("build", ".rlib")] {
            let stage = format!("{label}-{operation}");
            let output = f.succeeds(&stage, f.command("cargo").args([operation, "--frozen", "--message-format=json"]));
            assert_eq!(f.engine(), "lust");
            let artifact = output.stdout.split(|&byte| byte == b'\n').find_map(|line| {
                let record: serde_json::Value = serde_json::from_slice(line).ok()?;
                if record["reason"] != "compiler-artifact" || record["target"]["name"] != "native_crlf" {
                    return None;
                }
                record["filenames"].as_array()?.iter().filter_map(|filename| filename.as_str())
                    .find(|path| path.ends_with(extension)).map(PathBuf::from)
            }).expect("Cargo reported the native library artifact");
            let program = f.root.join(format!("{stage}-consumer"));
            let mut command = Command::new(&original);
            command.current_dir(&f.root).env_remove("LD_LIBRARY_PATH")
                .arg("--edition=2024").arg(&consumer)
                .arg("--extern").arg(format!("native_crlf={}", artifact.display())).arg("-o").arg(&program);
            if operation == "check" {
                command.arg("--emit=metadata");
            } else if artifact.with_extension("rmeta").is_file() {
                command.arg("--extern").arg(format!("native_crlf={}", artifact.with_extension("rmeta").display()));
            }
            f.succeeds(&format!("{stage}-original-reader"), &mut command);
            if operation == "build" {
                f.succeeds(&format!("{stage}-original-run"), &mut Command::new(program));
            }
        }
        assert_eq!(std::fs::read_to_string(&source_path).unwrap(), text);
    }
}

fn cargo_library_archive(output: &Output, name: &str) -> PathBuf {
    cargo_library_artifact(output, name, ".rlib")
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
fn cargo_library_artifact(output: &Output, name: &str, suffix: &str) -> PathBuf {
    output.stdout.split(|&byte| byte == b'\n').find_map(|line| {
        let record: serde_json::Value = serde_json::from_slice(line).ok()?;
        if record["reason"] != "compiler-artifact" || record["target"]["name"] != name {
            return None;
        }
        record["filenames"].as_array()?.iter().filter_map(|filename| filename.as_str())
            .find(|path| path.ends_with(suffix)).map(PathBuf::from)
    }).unwrap_or_else(|| panic!("missing Cargo artifact for {name} with suffix {suffix}"))
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn cargo_native_bool_char_signatures_are_distinct_from_same_width_integers() {
    let f = Fixture::new("bool-char-signatures");
    f.source("Cargo.toml", "[package]\nname=\"decisions\"\nversion=\"0.1.0\"\nedition=\"2024\"\n");
    let provider = r#"#![no_std]
fn enabled(active: bool, ch: char) -> bool { active && ch != 'x' }
pub fn decide(active: bool, ch: char) -> bool { !enabled(!active, ch) }
pub fn choose(active: bool, ch: char) -> char { if enabled(active, ch) { ch } else { 'z' } }
pub fn rank(ch: char, n: u32) -> u32 { if ch > 'x' { n } else { !n } }
pub fn all(a: bool, b: bool, c: bool, d: bool, e: bool, f: bool, g: bool, h: bool) -> bool {
    a && b && c && d && e && f && g && h
}
"#;
    f.source("src/lib.rs", provider);
    let main = r#"fn main() {
    for active in [false, true] {
        for ch in ['x', 'a', 'λ', '🦀'] {
            let flag = decisions::decide(active, ch);
            let selected = decisions::choose(active, ch);
            let rank = decisions::rank(ch, 3);
            let combined = decisions::all(true, true, true, true, true, true, true, active);
            println!("{flag} {selected} {rank} {combined}");
        }
    }
}
"#;
    let source = f.source("src/main.rs", main);
    let sdk = std::env::var_os("LUSTR_TEST_ORACLE").expect("independent SDK");
    let mut oracle = f.command("cargo");
    oracle.env("RUSTC", &sdk).env("CARGO_TARGET_DIR", f.root.join("oracle"));
    let expected = f.succeeds("oracle", oracle.args(["run", "--offline", "--quiet"])).stdout;
    assert!(String::from_utf8_lossy(&expected).contains("true 🦀 3 true"));
    for lane in ["debug", "release", "abort", "abort-incremental"] {
        let target = f.root.join(lane);
        let mut cargo = f.native_cargo();
        cargo.args(["build", "--frozen", "--message-format=json"]).env("CARGO_TARGET_DIR", &target)
            .env_remove("CARGO_PROFILE_DEV_DEBUG");
        if lane == "release" { cargo.arg("--release"); }
        if lane.starts_with("abort") {
            cargo.env("CARGO_PROFILE_DEV_DEBUG", "0").env("CARGO_PROFILE_DEV_PANIC", "abort")
                .env("CARGO_INCREMENTAL", if lane == "abort" { "0" } else { "1" });
        }
        let output = f.succeeds(lane, &mut cargo);
        let archive = cargo_library_archive(&output, "decisions");
        let profile = if lane == "release" { "release" } else { "debug" };
        let mut native = Command::new(target.join(profile).join("decisions"));
        assert_eq!(f.succeeds(&format!("run-{lane}"), &mut native).stdout, expected);
        if lane == "abort-incremental" {
            f.source("src/main.rs", &main.replace("fn main() {", "fn main() { println!(\"edited\");"));
            f.succeeds("rebuild-abort", &mut cargo);
            assert_eq!(f.succeeds("run-edited", &mut native).stdout, [b"edited\n".as_slice(), &expected].concat());
            f.source("src/main.rs", main);
        }
        let binary = f.root.join(format!("reader-{lane}"));
        let mut original = Command::new(&sdk);
        original.env_remove("LD_LIBRARY_PATH").args(["--edition=2024", "-O", "--extern"])
            .arg(format!("decisions={}", archive.display())).arg(&source).arg("-o").arg(&binary);
        if archive.with_extension("rmeta").is_file() {
            original.arg("--extern").arg(format!("decisions={}", archive.with_extension("rmeta").display()));
        }
        if lane.starts_with("abort") { original.arg("-Cpanic=abort"); }
        f.succeeds(&format!("compile-{lane}"), &mut original);
        assert_eq!(f.succeeds(&format!("read-{lane}"), &mut Command::new(binary)).stdout, expected);
    }
    let checked = |name: &str, text: &str, valid: bool| {
        f.source("src/main.rs", text);
        let result = f.invoke(name, f.native_cargo().args(["check", "--frozen"]));
        let diagnostic = String::from_utf8_lossy(&result.stderr);
        assert_eq!(result.status.code(), Some(if valid { 0 } else { 101 }), "{diagnostic}");
        if !valid { assert!(diagnostic.contains(name), "{diagnostic}"); }
    };
    checked("start", main, true);
    checked("bool", &main.replace("decide(active, ch)", "decide(1u8, ch)"), false);
    checked("char", &main.replace("rank(ch, 3)", "rank(120u32, 3)"), false);
    checked("repair", main, true);
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn cargo_native_library_exports_narrow_rust_integers() {
    let f = Fixture::new("cargo-native-narrow-library");
    f.source("Cargo.toml", "[package]\nname=\"native_narrow\"\nversion=\"0.1.0\"\nedition=\"2024\"\n");
    f.source("src/lib.rs", r#"#![no_std]

fn flip(value: u8) -> u8 { value ^ 7 }
pub fn identity(value: u8) -> u8 { flip(value) ^ 7 }
pub fn signed_byte(value: i8) -> i8 { value ^ -7 }
pub fn signed_word(value: i16) -> i16 { value ^ -7 }
pub fn unsigned_word(value: u16) -> u16 { value ^ 7 }
pub fn wide(value: u64) -> u64 {
    let _small = flip(255);
    value ^ 7
}
pub fn byte_at(x: i8, n: u32) -> i8 { x.wrapping_shr(n) }
pub fn rotate(x: u16, n: u32) -> u16 { x.rotate_left(n) }
pub fn shift(x: u32, n: u32) -> u32 { x.wrapping_shl(n) }
pub fn high(x: u64, n: u32) -> u64 { x.rotate_right(n) }
pub fn negative(x: i64) -> i64 { x.wrapping_neg() }
pub fn logical(x: u64, n: u32) -> u64 { x.wrapping_shr(n) }
pub fn choose(left: i16, right: i16) -> i16 {
    if left >= right { left } else { right }
}
pub fn stack(a: u8, b: u8, c: u8, d: u8, e: u8, f: u8, g: u8, h: u8) -> u8 {
    a ^ b ^ c ^ d ^ e ^ f ^ g ^ h
}
"#);
    let reader = f.source("consumer.rs", r#"use native_narrow::*;
use std::hint::black_box;

fn main() {
    assert_eq!(negative(i64::MIN), i64::MIN);
    for bits in 0..=u16::MAX {
        let bits = black_box(bits);
        assert_eq!(identity(bits as u8), bits as u8);
        assert_eq!(signed_byte(bits as i8), (bits as i8) ^ -7);
        assert_eq!(signed_word(bits as i16), (bits as i16) ^ -7);
        assert_eq!(unsigned_word(bits), bits ^ 7);
        assert_eq!(wide(u64::from(bits)), u64::from(bits) ^ 7);
        let n = u32::from(bits).wrapping_mul(0x10001);
        let big = u64::from(bits) << 48 | 1;
        assert_eq!(byte_at(bits as i8, n), (bits as i8).wrapping_shr(n));
        assert_eq!(rotate(bits, n), bits.rotate_left(n));
        assert_eq!(shift(u32::from(bits), n), u32::from(bits).wrapping_shl(n));
        assert_eq!(high(big, n), big.rotate_right(n));
        assert_eq!(negative(big as i64), (big as i64).wrapping_neg());
        assert_eq!(logical(big, n), big.wrapping_shr(n));
        assert_eq!(choose(bits as i16, !bits as i16), (bits as i16).max(!bits as i16));
        let byte = bits as u8;
        assert_eq!(stack(2, 3, 4, 5, 6, 7, byte, 255), 2 ^ 3 ^ 4 ^ 5 ^ 6 ^ 7 ^ byte ^ 255);
    }
}
"#);
    let original = std::env::var_os("LUSTR_TEST_ORACLE").expect("independent LUSTR_TEST_ORACLE");
    f.succeeds("lockfile", f.command("cargo").args(["generate-lockfile", "--offline"]));
    for lane in ["dev", "dev-abort", "release"] {
        let mut command = f.native_cargo();
        command.args(["build", "--frozen", "--message-format=json"])
            .env("CARGO_TARGET_DIR", f.root.join(lane));
        match lane {
            "release" => { command.arg("--release"); }
            "dev-abort" => { command.env("CARGO_PROFILE_DEV_DEBUG", "0").env("CARGO_PROFILE_DEV_PANIC", "abort"); }
            _ => {}
        }
        let output = f.succeeds(lane, &mut command);
        assert_eq!(f.engine(), "lust");
        let archive = cargo_library_archive(&output, "native_narrow");
        let program = f.root.join(format!("{lane}-reader"));
        let mut command = Command::new(&original);
        command.current_dir(&f.root).env_remove("LD_LIBRARY_PATH")
            .args(["--edition=2024", "-O", "--extern"])
            .arg(format!("native_narrow={}", archive.display())).arg(&reader).arg("-o").arg(&program);
        if archive.with_extension("rmeta").is_file() {
            command.arg("--extern").arg(format!("native_narrow={}", archive.with_extension("rmeta").display()));
        }
        if lane == "dev-abort" {
            command.arg("-Cpanic=abort");
        }
        f.succeeds(&format!("{lane}-original-reader"), &mut command);
        f.succeeds(&format!("{lane}-original-run"), &mut Command::new(program));
    }
    f.source("src/main.rs", r#"fn main() {
    let a = native_narrow::signed_byte(-1i8);
    let b = native_narrow::signed_word(32767i16);
    let c = native_narrow::unsigned_word(65535u16);
    let d = native_narrow::stack(255, 2, 3, 4, 5, 6, 7, 128);
    println!("{a} {b} {c} {d}");
}
"#);
    let mut oracle = f.command("cargo");
    oracle.env("RUSTC", std::env::var_os("LUSTR_TEST_ORACLE").unwrap())
        .env("CARGO_TARGET_DIR", f.root.join("oracle"));
    let expected = f.succeeds("imported-sdk", oracle.args(["run", "--offline", "--quiet"]));
    let mut native = f.native_cargo();
    native.env_remove("CARGO_PROFILE_DEV_DEBUG").env("CARGO_TARGET_DIR", f.root.join("imported"));
    let actual = f.succeeds("imported-native", native.args(["run", "--offline", "--quiet"]));
    assert_eq!(actual.stdout, expected.stdout);
    assert_eq!(f.engine(), "lust");
    for profile in ["no-debug", "abort", "release"] {
        let mut direct = f.native_cargo();
        direct.env("CARGO_PROFILE_DEV_DEBUG", "0").env("CARGO_TARGET_DIR", f.root.join("imported"))
            .args(["run", "--offline", "--quiet"]);
        if profile == "abort" { direct.env("CARGO_PROFILE_DEV_PANIC", "abort"); }
        if profile == "release" { direct.arg("--release"); }
        let output = f.succeeds(&format!("imported-{profile}"), &mut direct);
        assert_eq!(output.stdout, expected.stdout);
        assert_eq!(f.engine(), "lust");
    }
    // Keep the exact provider, then turn off direct Rust calls in a
    // separate consumer worker. A C call would silently change the ABI.
    let target = f.root.join("no-direct");
    let mut library = f.native_cargo();
    library.env("CARGO_PROFILE_DEV_DEBUG", "0").env("CARGO_TARGET_DIR", &target);
    f.succeeds("no-direct-lib", library.args(["build", "--lib", "--offline"]));
    let mut disabled = f.native_cargo();
    disabled.env("CARGO_PROFILE_DEV_DEBUG", "0").env("CARGO_TARGET_DIR", &target)
        .env("LUST_LL_NATIVE", "0").env("LUST_DAEMON_SOCKET", f.root.join("disabled.sock"));
    let rejected = f.invoke("no-direct", disabled.args(["build", "--offline"]));
    assert_eq!(rejected.status.code(), Some(101));
    assert!(String::from_utf8_lossy(&rejected.stderr).contains("narrow Rust import through the C adapter"));
    assert!(!target.join("debug/native_narrow").exists());
    let mut repaired = f.native_cargo();
    repaired.env_remove("CARGO_PROFILE_DEV_DEBUG").env("CARGO_TARGET_DIR", f.root.join("imported"));
    let output = f.succeeds("imported-repair", repaired.args(["run", "--offline", "--quiet"]));
    assert_eq!(output.stdout, expected.stdout);
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn cargo_library_accepts_an_explicit_rust_archive() {
    let f = Fixture::new("cargo-explicit-rust-archive");
    let original = std::env::var_os("LUSTR_TEST_ORACLE").expect("independent LUSTR_TEST_ORACLE");
    let provider = f.source("provider.rs", "#![no_std]\npub fn twice(value: u64) -> u64 { value.wrapping_mul(2) }\n");
    let archive = f.root.join("libprovider.rlib");
    f.succeeds("lustr-provider", f.command("rustc").args([
        "--crate-name", "provider", "--crate-type=rlib", "--edition=2024",
        "-Zembed-metadata=yes", "-Cembed-bitcode=no", "--emit=link",
    ]).arg(&provider).arg("-o").arg(&archive));
    let published = std::fs::read(&archive).unwrap();
    assert!(!f.root.join("libprovider.rmeta").exists());

    f.source("Cargo.toml", "[package]\nname=\"archive_consumer\"\nversion=\"0.1.0\"\nedition=\"2024\"\n");
    f.source("src/lib.rs", "#![no_std]\npub fn run(value: u64) -> u64 { external::twice(value) }\n");
    let main = f.source("main.rs", "fn main() { println!(\"{}\", archive_consumer::run(21)); }\n");
    f.succeeds("lockfile", f.command("cargo").args(["generate-lockfile", "--offline"]));
    let dependency = format!("external={}", archive.display());
    for (lane, oracle) in [("lustr", false), ("original", true)] {
        let output = f.root.join(lane);
        let mut cargo = f.command("cargo");
        cargo.args(["rustc", "--lib", "--frozen", "--message-format=json", "--", "--extern", &dependency, "-Zembed-metadata=yes"])
            .env("CARGO_TARGET_DIR", &output);
        if oracle { cargo.env("RUSTC", &original); }
        let compiled = f.succeeds(&format!("{lane}-consumer"), &mut cargo);
        let library = compiled.stdout.split(|&byte| byte == b'\n').find_map(|line| {
            let record: serde_json::Value = serde_json::from_slice(line).ok()?;
            if record["reason"] != "compiler-artifact" || record["target"]["name"] != "archive_consumer" {
                return None;
            }
            record["filenames"].as_array()?.iter().filter_map(|filename| filename.as_str())
                .find(|path| path.ends_with(".rlib")).map(PathBuf::from)
        }).expect("Cargo reported the archive consumer's actual library");
        assert!(library.is_file());
        let application = output.join("application");
        f.succeeds(&format!("{lane}-app-link"), Command::new(&original)
            .current_dir(&f.root).env_remove("LD_LIBRARY_PATH")
            .arg("--edition=2024").arg(&main).arg("--extern")
            .arg(format!("archive_consumer={}", library.display()))
            .arg("-L").arg(format!("dependency={}", f.root.display()))
            .arg("-o").arg(&application));
        assert_eq!(f.succeeds(&format!("{lane}-app"), &mut Command::new(application)).stdout, b"42\n");
        assert_eq!(std::fs::read(&archive).unwrap(), published);
    }
    let trace = std::fs::read_to_string(f.root.join("trace.jsonl")).unwrap();
    assert!(!trace.is_empty() && trace.lines().all(|row| row == r#"{"engine":"lust","entry":"daemon"}"#), "{trace}");
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn cargo_std_library_retains_a_native_no_std_dependency() {
    let f = Fixture::new("cargo-std-library-dependency");
    f.source("Cargo.toml", "[workspace]\nmembers=[\"app\",\"relay\",\"provider\"]\nresolver=\"3\"\n");
    for (name, dependencies) in [
        ("app", "[dependencies]\nrelay={path=\"../relay\"}\n"),
        ("relay", "[dependencies]\nprovider={path=\"../provider\"}\n"),
        ("provider", ""),
    ] {
        f.source(&format!("{name}/Cargo.toml"), &format!(
            "[package]\nname=\"{name}\"\nversion=\"0.1.0\"\nedition=\"2024\"\n{dependencies}"));
    }
    let provider = "#![no_std]\npub fn mask(value: u64) -> u64 { value ^ 19 }\n";
    f.source("provider/src/lib.rs", provider);
    f.source("relay/src/lib.rs", "pub fn evaluate(value: u64) -> u64 { provider::mask(value) }\n");
    f.source("app/src/main.rs", "fn main() { println!(\"{}\", relay::evaluate(57)); }\n");
    f.succeeds("lockfile", f.native_cargo().args(["generate-lockfile", "--offline"]));
    let original = std::env::var_os("LUSTR_TEST_ORACLE").expect("independent LUSTR_TEST_ORACLE");
    let mut previous = None;
    for (step, source, expected) in [
        ("initial", provider.to_owned(), b"42\n".as_slice()),
        ("provider-body-edit", provider.replace("19", "18"), b"43\n".as_slice()),
    ] {
        f.source("provider/src/lib.rs", &source);
        let check = f.succeeds(&format!("{step}-check"), f.native_cargo().args([
            "check", "--workspace", "--frozen", "--message-format=json",
        ]));
        let metadata = check.stdout.split(|&byte| byte == b'\n').find_map(|line| {
            let record: serde_json::Value = serde_json::from_slice(line).ok()?;
            if record["reason"] != "compiler-artifact" || record["target"]["name"] != "relay" {
                return None;
            }
            record["filenames"].as_array()?.iter().filter_map(|filename| filename.as_str())
                .find(|path| path.ends_with(".rmeta")).map(PathBuf::from)
        }).expect("Cargo reported relay's metadata");
        let facts = f.succeeds(&format!("{step}-original-reader"), Command::new(&original)
            .env_remove("LD_LIBRARY_PATH").arg("-Zls=root").arg(&metadata));
        let text = String::from_utf8(facts.stdout).unwrap();
        assert!(text.lines().any(|line| line.starts_with("20 provider-")), "{text}");
        let bytes = std::fs::read(metadata).unwrap();
        let hash = <[u8; 16]>::try_from(&bytes[24..40]).unwrap();
        if let Some(prior) = previous { assert_ne!(hash, prior); }
        previous = Some(hash);
        let run = f.succeeds(&format!("{step}-run"), f.native_cargo().args(["run", "-p", "app", "--frozen"]));
        assert_eq!(run.stdout, expected);
        let oracle = f.succeeds(&format!("{step}-original-run"), f.native_cargo()
            .args(["run", "-p", "app", "--frozen"]).env("RUSTC", &original)
            .env("CARGO_TARGET_DIR", f.root.join("original-target")));
        assert_eq!(oracle.stdout, expected);
    }
    let trace = std::fs::read_to_string(f.root.join("trace.jsonl")).unwrap();
    assert!(!trace.contains("\"entry\":\"rust-complement\""), "{trace}");
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT, LUSTR_TEST_ORACLE and binutils"]
fn cargo_generic_library_uses_rust_metadata_and_lust_scalar_code() {
    let f = Fixture::new("cargo-generic-library");
    f.source("Cargo.toml", "[workspace]\nmembers=[\"app\",\"provider\"]\nresolver=\"3\"\n");
    f.source("app/Cargo.toml", "[package]\nname=\"app\"\nversion=\"0.1.0\"\nedition=\"2024\"\n\n[dependencies]\nprovider={path=\"../provider\"}\n");
    f.source("provider/Cargo.toml", "[package]\nname=\"provider\"\nversion=\"0.1.0\"\nedition=\"2024\"\n");
    let provider = r#"
#![no_std]
pub struct Pair<T> { pub left: T, pub right: T }
pub fn pair<T>(left: T, right: T) -> Pair<T> { Pair { left, right } }
pub fn mask(value: u64) -> u64 { value ^ 19 }
"#;
    f.source("provider/src/lib.rs", provider);
    f.source("app/src/main.rs", "fn main() { let pair = provider::pair(57_u64, 2); println!(\"{}\", provider::mask(pair.left)); }\n");
    let oracle = std::env::var_os("LUSTR_TEST_ORACLE").expect("independent LUSTR_TEST_ORACLE");
    f.succeeds("lockfile", f.command("cargo").args(["generate-lockfile", "--offline"]));
    let cargo = |lane: &str, original: bool| {
        let mut command = f.command("cargo");
        command.env("CARGO_TARGET_DIR", f.root.join(lane)).env("CARGO_PROFILE_DEV_DEBUG", "0");
        if original { command.env("RUSTC", &oracle); }
        command
    };
    for (lane, original) in [("lustr", false), ("original", true)] {
        f.succeeds(&format!("{lane}-check"), cargo(lane, original).args(["check", "--workspace", "--frozen"]));
        let run = f.succeeds(&format!("{lane}-run"), cargo(lane, original).args(["run", "-p", "app", "--frozen"]));
        assert_eq!(run.stdout, b"42\n");
        let symbols = f.succeeds(&format!("{lane}-symbols"),
            Command::new("nm").arg(f.root.join(lane).join("debug/app")));
        let native = String::from_utf8_lossy(&symbols.stdout).lines().filter(|line|
            line.split_whitespace().last().and_then(|name| name.strip_prefix("f_"))
                .is_some_and(|id| id.len() == 16 && id.bytes().all(|byte| byte.is_ascii_hexdigit()))).count();
        assert_eq!(native, usize::from(!original));
    }
    f.source("provider/src/lib.rs", &provider.replace("Pair { left, right }", "Pair { left: 0, right }"));
    for (lane, original) in [("lustr-invalid", false), ("original-invalid", true)] {
        let rejected = f.invoke(lane, cargo(lane, original).args(["build", "--workspace", "--frozen"]));
        assert_eq!(rejected.status.code(), Some(101));
        assert!(String::from_utf8_lossy(&rejected.stderr).contains("E0308"));
        assert!(!f.root.join(lane).join("debug/app").exists());
    }
    f.source("app/src/main.rs", "fn main() { let pair = provider::pair(57_u32, 2); println!(\"{}\", provider::mask(pair.left)); }\n");
    for (name, alias) in [
        ("alias", "#[allow(non_camel_case_types)] type u64 = u32;"),
        ("import", "type Word = u32; use crate::{Word as u64};"),
        ("macro", "macro_rules! word { () => { #[allow(non_camel_case_types)] type u64 = u32; }; } word!();"),
    ] {
        f.source("provider/src/lib.rs", &format!("{provider}\n{alias}\n"));
        for (lane, original) in [(format!("lustr-{name}"), false), (format!("original-{name}"), true)] {
            let run = f.succeeds(&lane, cargo(&lane, original).args(["run", "-p", "app", "--frozen"]));
            assert_eq!(run.stdout, b"42\n");
            let symbols = f.succeeds(&format!("{lane}-symbols"),
                Command::new("nm").arg(f.root.join(&lane).join("debug/app")));
            let count = String::from_utf8_lossy(&symbols.stdout).lines().filter(|line|
                line.split_whitespace().last().and_then(|name| name.strip_prefix("f_"))
                    .is_some_and(|id| id.len() == 16 && id.bytes().all(|byte| byte.is_ascii_hexdigit()))).count();
            assert_eq!(count, usize::from(!original), "{lane}");
        }
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn cargo_libraries_with_unrepresented_native_metadata_keep_default_profiles() {
    let f = Fixture::new("cargo-library-metadata-shapes");
    f.source("Cargo.toml", "[workspace]\nmembers=[\"app\",\"nominal\",\"borrowed\",\"constant\",\"implementation\"]\nresolver=\"3\"\n");
    for (name, source) in [
        ("nominal", "#![no_std]\npub struct Number(pub u64);\n"),
        ("borrowed", "#![no_std]\npub fn read(value: &u64) -> u64 { *value }\n"),
        ("constant", "#![no_std]\npub const VALUES: [u64; 2] = [19, 23];\n"),
        ("implementation", "#![no_std]\npub trait Count { fn count(self) -> u64; }\nimpl Count for u64 { fn count(self) -> u64 { self + 1 } }\n"),
    ] {
        f.source(&format!("{name}/Cargo.toml"), &format!(
            "[package]\nname=\"{name}\"\nversion=\"0.1.0\"\nedition=\"2024\"\n"));
        f.source(&format!("{name}/src/lib.rs"), source);
    }
    f.source("app/Cargo.toml", "[package]\nname=\"app\"\nversion=\"0.1.0\"\nedition=\"2024\"\n\n[dependencies]\nnominal={path=\"../nominal\"}\nborrowed={path=\"../borrowed\"}\nconstant={path=\"../constant\"}\nimplementation={path=\"../implementation\"}\n");
    f.source("app/src/main.rs", r#"
use implementation::Count;
fn main() {
    let total = nominal::Number(borrowed::read(&constant::VALUES[0]) + constant::VALUES[1]);
    println!("{}", (total.0 - 1).count());
}
"#);
    f.succeeds("lockfile", f.command("cargo").args(["generate-lockfile", "--offline"]));
    let oracle = std::env::var_os("LUSTR_TEST_ORACLE").expect("independent LUSTR_TEST_ORACLE");
    let cargo = |lane: &str, original: bool| {
        let mut command = f.command("cargo");
        command.env("CARGO_TARGET_DIR", f.root.join(lane));
        if original { command.env("RUSTC", &oracle); }
        command
    };
    for (lane, original) in [("lustr", false), ("original", true)] {
        f.succeeds(&format!("{lane}-check"), cargo(lane, original).args(["check", "--workspace", "--frozen"]));
        let run = f.succeeds(&format!("{lane}-run"), cargo(lane, original).args(["run", "-p", "app", "--frozen"]));
        assert_eq!(run.stdout, b"42\n");
    }
    f.source("borrowed/src/lib.rs", "#![no_std]\npub fn read(value: &u64) -> u64 { true }\n");
    let trace_path = f.root.join("trace.jsonl");
    let trace = std::fs::read(&trace_path).unwrap();
    let rejected = f.invoke("native-body-error", cargo("lustr", false).args(["check", "--workspace", "--frozen"]));
    assert_eq!(rejected.status.code(), Some(101));
    assert!(String::from_utf8_lossy(&rejected.stderr).contains("expected `u64`, found `bool`"));
    let updated = std::fs::read(trace_path).unwrap();
    assert!(updated.starts_with(&trace));
    assert_eq!(&updated[trace.len()..], b"{\"engine\":\"lust-failed\",\"entry\":\"daemon\"}\n");
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn cargo_preserves_unions_crate_policies_and_target_features() {
    let f = Fixture::new("cargo-original-rust-capabilities");
    f.source("Cargo.toml", "[package]\nname=\"capabilities\"\nversion=\"0.1.0\"\nedition=\"2024\"\n");
    f.source(".cargo/config.toml", "[build]\nrustflags = [\"-C\", \"target-feature=+aes\"]\n");
    f.source("src/main.rs", "fn main() { assert!(cfg!(target_feature = \"aes\")); println!(\"{}\", capabilities::size()); }\n");
    let declaration = "#[repr(C)]\npub union Word { pub bytes: [u8; 8], pub integer: u64 }\n";
    let source = format!("{declaration}pub fn size() -> usize {{ core::mem::size_of::<Word>() }}\n");
    f.source("src/lib.rs", &source);
    f.succeeds("lockfile", f.command("cargo").args(["generate-lockfile", "--offline"]));
    let oracle = std::env::var_os("LUSTR_TEST_ORACLE").expect("independent LUSTR_TEST_ORACLE");
    let cargo = |lane: &str, original: bool| {
        let mut command = f.command("cargo");
        command.env("CARGO_TARGET_DIR", f.root.join(lane));
        if original { command.env("RUSTC", &oracle); }
        command
    };
    for (lane, original) in [("lustr", false), ("original", true)] {
        let run = f.succeeds(&format!("{lane}-target-features"), cargo(lane, original).args(["run", "--frozen"]));
        assert_eq!(run.stdout, b"8\n");
    }

    std::fs::remove_file(f.root.join(".cargo/config.toml")).unwrap();
    for (phase, policy) in [
        ("union", "#![no_std]\n"),
        ("initial-lint", "#![forbid(unsafe_code)]\n#![no_std]\n"),
        ("later-lint", "#![no_std]\n#![forbid(unsafe_code)]\n"),
    ] {
        f.source("src/lib.rs", &format!("{policy}{source}"));
        for (lane, original) in [("lustr", false), ("original", true)] {
            f.succeeds(&format!("{lane}-{phase}"), cargo(lane, original).args(["check", "--lib", "--frozen"]));
        }
    }
    f.source("src/lib.rs", &format!("#![no_std]\n#![forbid(unsafe_code)]\n{declaration}pub fn size() -> usize {{ unsafe {{ core::ptr::read(&8) }} }}\n"));
    for (lane, original) in [("lustr-invalid", false), ("original-invalid", true)] {
        let rejected = f.invoke(lane, cargo(lane, original).args(["build", "--lib", "--frozen"]));
        assert_eq!(rejected.status.code(), Some(101));
        assert!(String::from_utf8_lossy(&rejected.stderr).contains("usage of an `unsafe` block"));
        assert!(!f.root.join(lane).join("debug/libcapabilities.rlib").exists());
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn cargo_compiles_foreign_functions_attributes_strings_and_callbacks() {
    let f = Fixture::new("cargo-foreign-rust");
    f.source("Cargo.toml", r#"
[workspace]
members = ["app", "abi", "export", "text", "callback"]
resolver = "3"
"#);
    for (name, source) in [
        ("abi", "#![no_std]\npub extern \"C\" fn mask(n: u64) -> u64 { n ^ 19 }\n"),
        ("export", "#![no_std]\n#[unsafe(no_mangle)]\npub fn lustr_exported_mask(n: u64) -> u64 { n ^ 19 }\n"),
        ("text", "#![no_std]\npub fn count() -> usize { c\"abc\".to_bytes().len() }\n"),
        ("callback", "#![no_std]\npub fn apply(call: extern \"C\" fn(u64) -> u64, value: u64) -> u64 { call(value) }\n"),
    ] {
        f.source(&format!("{name}/Cargo.toml"), &format!(
            "[package]\nname=\"{name}\"\nversion=\"0.1.0\"\nedition=\"2024\"\n"));
        f.source(&format!("{name}/src/lib.rs"), source);
    }
    f.source("app/Cargo.toml", r#"
[package]
name = "app"
version = "0.1.0"
edition = "2024"

[dependencies]
abi = { path = "../abi" }
export = { path = "../export" }
text = { path = "../text" }
callback = { path = "../callback" }
"#);
    f.source("app/src/main.rs", r#"
fn main() {
    println!("{} {} {}", callback::apply(abi::mask, 57), export::lustr_exported_mask(57), text::count());
}
"#);
    f.succeeds("lockfile", f.command("cargo").args(["generate-lockfile", "--offline"]));
    let oracle = std::env::var_os("LUSTR_TEST_ORACLE").expect("independent LUSTR_TEST_ORACLE");
    let cargo = |lane: &str, original: bool| {
        let mut command = f.command("cargo");
        command.env("CARGO_TARGET_DIR", f.root.join(lane));
        if original { command.env("RUSTC", &oracle); }
        command
    };
    for (lane, original) in [("lustr", false), ("original", true)] {
        f.succeeds(&format!("{lane}-check"), cargo(lane, original).args(["check", "--workspace", "--frozen", "--jobs", "2"]));
        let run = f.succeeds(&format!("{lane}-run"), cargo(lane, original).args(["run", "-p", "app", "--frozen", "--jobs", "2"]));
        assert_eq!(run.stdout, b"42 42 3\n");
    }

    f.source("abi/src/lib.rs", "#![no_std]\npub extern \"C\" fn mask(_: u64) -> u64 { true }\n");
    for (lane, original) in [("lustr-invalid", false), ("original-invalid", true)] {
        let rejected = f.invoke(lane, cargo(lane, original).args(["build", "--workspace", "--frozen", "--jobs", "2"]));
        assert_eq!(rejected.status.code(), Some(101));
        assert!(String::from_utf8_lossy(&rejected.stderr).contains("E0308"));
        assert!(!f.root.join(lane).join("debug/app").exists());
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn cargo_library_retains_multiple_renamed_dependencies() {
    let f = Fixture::new("cargo-library-multiple-dependencies");
    f.source("Cargo.toml", "[workspace]\nmembers=[\"consumer\",\"left\",\"right\"]\nresolver=\"3\"\n");
    for name in ["left", "right", "consumer"] {
        let dependencies = if name == "consumer" {
            "[dependencies]\nzebra={package=\"left\",path=\"../left\"}\nalpha={package=\"right\",path=\"../right\"}\n"
        } else { "" };
        f.source(&format!("{name}/Cargo.toml"), &format!(
            "[package]\nname=\"{name}\"\nversion=\"0.1.0\"\nedition=\"2024\"\n{dependencies}"));
    }
    let source = "#![no_std]\npub fn mask(value: u64) -> u64 { value ^ 19 }\n";
    f.source("left/src/lib.rs", source);
    f.source("right/src/lib.rs", &source.replace("19", "7"));
    f.source("consumer/src/lib.rs", "#![no_std]\npub fn evaluate(value: u64) -> u64 { zebra::mask(value) ^ alpha::mask(value) }\n");
    f.succeeds("lockfile", f.native_cargo().args(["generate-lockfile", "--offline"]));
    let original = std::env::var_os("LUSTR_TEST_ORACLE").expect("independent LUSTR_TEST_ORACLE");
    for (stage, changed, expected) in [
        ("initial", source.to_owned(), b"20\n".as_slice()),
        ("left-edit", source.replace("19", "18"), b"21\n".as_slice()),
        ("repair", source.to_owned(), b"20\n".as_slice()),
        ("one-used", source.to_owned(), b"42\n".as_slice()),
        ("unused-edit", source.to_owned(), b"42\n".as_slice()),
        ("both-used", source.to_owned(), b"27\n".as_slice()),
    ] {
        if stage == "repair" {
            f.source("left/src/lib.rs", "#![no_std]\npub fn mask(value: u64) -> u64 { true }\n");
            let invalid = f.invoke("invalid-provider", f.native_cargo().args([
                "check", "-p", "consumer", "--frozen",
            ]));
            assert!(!invalid.status.success());
            assert!(String::from_utf8_lossy(&invalid.stderr).contains("bool"));
        }
        match stage {
            "one-used" => {
                f.source("consumer/src/lib.rs", "#![no_std]\npub fn evaluate(value: u64) -> u64 { zebra::mask(value) }\n");
            }
            "unused-edit" => { f.source("right/src/lib.rs", &source.replace("19", "8")); }
            "both-used" => {
                f.source("consumer/src/lib.rs", "#![no_std]\npub fn evaluate(value: u64) -> u64 { zebra::mask(value) ^ alpha::mask(value) }\n");
            }
            _ => {}
        }
        if matches!(stage, "left-edit" | "repair") { f.source("left/src/lib.rs", &changed); }
        let output = f.succeeds(stage, f.native_cargo().args([
            "build", "-p", "consumer", "--frozen", "--message-format=json",
        ]));
        let mut search = std::collections::BTreeSet::new();
        let mut externs = Vec::new();
        for line in output.stdout.split(|&b| b == b'\n') {
            let Ok(record) = serde_json::from_slice::<serde_json::Value>(line) else { continue };
            if record["reason"] != "compiler-artifact" { continue; }
            for file in record["filenames"].as_array().unwrap().iter().filter_map(|p| p.as_str()) {
                let path = PathBuf::from(file);
                search.insert(path.parent().unwrap().to_owned());
                if record["target"]["name"] == "consumer" {
                    externs.push(path);
                }
            }
        }
        let metadata = externs.iter().find(|path| path.extension().is_some_and(|ext| ext == "rmeta")).unwrap();
        let facts = f.succeeds(&format!("{stage}-dependencies"), Command::new(&original)
            .env_remove("LD_LIBRARY_PATH").arg("-Zls=root").arg(metadata));
        let facts = String::from_utf8(facts.stdout).unwrap();
        assert!(facts.contains(" left-"), "{facts}");
        assert_eq!(facts.contains(" right-"), !matches!(stage, "one-used" | "unused-edit"), "{facts}");
        let reader = f.source("reader.rs", "fn main() { println!(\"{}\", consumer::evaluate(57)); }\n");
        let binary = f.root.join(format!("reader-{stage}"));
        let mut link = Command::new(&original);
        link.env_remove("LD_LIBRARY_PATH").arg("--edition=2024").arg(reader);
        // Cargo can use a different output directory for each unit. A stub
        // archive and its full sidecar metadata form one Rust dependency.
        for extension in ["rlib", "rmeta"] {
            let artifact = externs.iter().find(|p| p.extension().is_some_and(|ext| ext == extension)).unwrap();
            link.arg("--extern").arg(format!("consumer={}", artifact.display()));
        }
        for directory in search {
            link.arg("-L").arg(format!("dependency={}", directory.display()));
        }
        f.succeeds(&format!("{stage}-reader-build"), link.arg("-o").arg(&binary));
        assert_eq!(f.succeeds(&format!("{stage}-run"), &mut Command::new(binary)).stdout, expected);
    }
    let trace = std::fs::read_to_string(f.root.join("trace.jsonl")).unwrap();
    for route in ["rust-request", "rust-complement", "host-proc-macro"] {
        assert!(!trace.contains(route), "{trace}");
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE and LUSTR_TEST_OUTPUT"]
fn cargo_retains_only_proven_local_impl_facts_across_client_edits() {
    let f = Fixture::new("cargo-local-impl-fact");
    f.source("Cargo.toml", "[package]\nname='reader'\nversion='0.1.0'\nedition='2024'\n[workspace]\n[dependencies]\nschema={path='schema'}\n");
    f.source("schema/Cargo.toml", "[package]\nname='schema'\nversion='0.1.0'\nedition='2024'\n");
    let provider = "pub struct Token; pub trait Read {} impl Read for Token {}\npub fn mask(x: u64) -> u64 { x ^ 42 }\n";
    f.source("schema/src/lib.rs", provider);
    let check = |name: &str, n: u64| {
        f.source("src/main.rs", &format!("fn main() {{ println!(\"{{}}\", schema::mask({n})); }}\n"));
        let observed = f.root.join(format!("{name}.jsonl"));
        let cargo = f.succeeds(name, f.command("cargo").args(["check", "--offline", "-p", "reader", "--message-format=json"])
            .env("LUST_DAEMON_IDLE", "30").env("LUSTR_WORK_PATH", &observed));
        let metadata = cargo.stdout.split(|&b| b == b'\n').find_map(|line| {
            let row: serde_json::Value = serde_json::from_slice(line).ok()?;
            if row["reason"] != "compiler-artifact" || row["target"]["name"] != "schema" {
                return None;
            }
            row["filenames"].as_array()?.iter().filter_map(|v| v.as_str())
                .find(|name| name.ends_with(".rmeta")).map(|name| std::fs::read(name).unwrap())
        }).expect("schema check metadata");
        let events = std::fs::read_to_string(observed).unwrap().lines()
            .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap()).collect::<Vec<_>>();
        (events, metadata)
    };
    let reader = |events: &[serde_json::Value], reuse: bool| {
        assert!(events.iter().all(|e| e["event"] == "native"), "{events:?}");
        let mut readers = events.iter().filter(|e| e["crate"] == "reader");
        let read = readers.next().unwrap();
        assert!(readers.next().is_none());
        assert_eq!(read["direct_metadata_opened"], u64::from(!reuse), "{read}");
        assert_eq!(read["direct_metadata_reused"], u64::from(reuse), "{read}");
        read["pid"].as_u64().unwrap()
    };
    let (first, original) = check("prime", 1);
    let owner = reader(&first, false);
    let (next, unchanged) = check("edit", 2);
    assert_eq!(unchanged, original);
    assert_eq!(reader(&next, true), owner);
    f.source("schema/src/lib.rs", &provider.replace("42", "43"));
    // Cargo may keep byte-identical metadata for a non-inline body edit.
    let (body, edited) = check("provider-change", 3);
    assert_eq!(reader(&body, edited == original), owner);
    f.source("schema/src/lib.rs", &provider.replace("Read", "Load"));
    let (changed, impl_edit) = check("impl-change", 4);
    assert!(impl_edit != edited && impl_edit != original);
    assert_eq!(reader(&changed, false), owner);
    let (native, _) = check("native", 5);
    assert!(native.iter().any(|e| e["crate"] == "reader"));
    assert!(native.iter().all(|e| e["event"] == "native"), "{native:?}");
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn cargo_preserves_bool_and_char_associated_referents() {
    for (scope, initial, changed, argument, body) in [
        ("associated-bool", "bool", "char", "&true", "if *input { 17 } else { 19 }"),
        ("associated-char", "char", "bool", "&'λ'", "if *input == 'λ' { 17 } else { 19 }"),
    ] {
        let f = Fixture::new(scope);
        f.source("Cargo.toml", "[package]\nname = \"primitive-app\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[dependencies]\nschema = { path = \"schema\" }\n");
        f.source("schema/Cargo.toml", "[package]\nname = \"schema\"\nversion = \"0.1.0\"\nedition = \"2024\"\n");
        let provider = |pointee| format!("#![no_std]\npub struct Token;\npub trait Access {{ type Borrowed<'a> where Self: 'a; }}\nimpl Access for Token {{ type Borrowed<'r> = &'r {pointee} where Self: 'r; }}\n");
        let source = f.source("src/main.rs", &format!("use schema::{{Access, Token}};\nfn value(input: <Token as Access>::Borrowed<'_>) -> u32 {{ {body} }}\nfn main() {{ println!(\"{{}}\", value({argument})); }}\n"));
        f.source("schema/src/lib.rs", &provider(initial));
        let check_args = ["check", "--offline", "--message-format=json"];
        let checked = f.succeeds("initial-check", f.native_cargo().env_remove("CARGO_PROFILE_DEV_DEBUG").args(check_args));
        let metadata = checked.stdout.split(|&byte| byte == b'\n').find_map(|line| {
            let record = serde_json::from_slice::<serde_json::Value>(line).ok()?;
            if record["reason"] != "compiler-artifact" || record["target"]["name"] != "schema" { return None; }
            record["filenames"].as_array()?.iter().filter_map(|path| path.as_str())
                .find(|path| path.ends_with(".rmeta")).map(PathBuf::from)
        }).expect("native primitive provider metadata");
        let oracle = std::env::var_os("LUSTR_TEST_ORACLE").expect("independent LUSTR_TEST_ORACLE");
        let reader = |label| f.invoke(label, Command::new(&oracle).env_remove("LD_LIBRARY_PATH").current_dir(&f.root)
            .args(["--edition=2024", "--crate-name=primitive_reader", "--emit=metadata"])
            .arg(&source).arg("--extern").arg(format!("schema={}", metadata.display()))
            .arg("-o").arg(f.root.join("original.rmeta")));
        assert!(reader("initial-reader").status.success());
        f.source("schema/src/lib.rs", &provider(changed));
        let failed = f.invoke("changed-check", f.native_cargo().env_remove("CARGO_PROFILE_DEV_DEBUG").args(check_args));
        assert_eq!(failed.status.code(), Some(101));
        assert!(String::from_utf8_lossy(&failed.stdout).contains("L0110"));
        let failed = reader("changed-reader");
        assert_eq!(failed.status.code(), Some(1));
        assert!(String::from_utf8_lossy(&failed.stderr).contains("E0308"));
        f.source("schema/src/lib.rs", &provider(initial));
        f.succeeds("repair-check", f.native_cargo().env_remove("CARGO_PROFILE_DEV_DEBUG").args(check_args));
        assert!(reader("repair-reader").status.success());

        let linked = f.succeeds("initial-build", f.native_cargo().env_remove("CARGO_PROFILE_DEV_DEBUG").args(["build", "--offline", "--message-format=json"]));
        let artifacts = linked.stdout.split(|&byte| byte == b'\n').find_map(|line| {
            let record = serde_json::from_slice::<serde_json::Value>(line).ok()?;
            if record["reason"] != "compiler-artifact" || record["target"]["name"] != "schema" { return None; }
            Some(record["filenames"].as_array()?.iter().filter_map(|path| path.as_str()).map(PathBuf::from).collect::<Vec<_>>())
        }).expect("native primitive provider artifacts");
        let independent = f.root.join("original-reader");
        let mut link = Command::new(&oracle);
        link.env_remove("LD_LIBRARY_PATH").current_dir(&f.root)
            .args(["--edition=2024", "--crate-name=primitive_reader"]).arg(&source);
        // This Cargo profile emits full metadata beside its stub archive.
        for extension in ["rlib", "rmeta"] {
            let artifact = artifacts.iter().find(|path| path.extension().is_some_and(|ext| ext == extension)).unwrap();
            link.arg("--extern").arg(format!("schema={}", artifact.display()));
        }
        f.succeeds("reader-link", link.arg("-o").arg(&independent));
        assert_eq!(f.succeeds("reader-run", &mut Command::new(independent)).stdout, b"17\n");
        let run = ["run", "--offline", "--quiet"];
        assert_eq!(f.succeeds("initial-run", f.native_cargo().env_remove("CARGO_PROFILE_DEV_DEBUG").args(run)).stdout, b"17\n");
        let binary = f.root.join("target/debug/primitive-app");
        let valid = std::fs::read(&binary).unwrap();
        f.source("schema/src/lib.rs", &provider(changed));
        let failed = f.invoke("changed-run", f.native_cargo().env_remove("CARGO_PROFILE_DEV_DEBUG").args(run));
        assert_eq!(failed.status.code(), Some(101));
        assert!(failed.stdout.is_empty());
        assert!(String::from_utf8_lossy(&failed.stderr).contains("L0110"));
        assert_eq!(std::fs::read(&binary).unwrap(), valid);
        f.source("schema/src/lib.rs", &provider(initial));
        assert_eq!(f.succeeds("repair-run", f.native_cargo().env_remove("CARGO_PROFILE_DEV_DEBUG").args(run)).stdout, b"17\n");
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT, Clang and ELF tools"]
fn retained_debug_edits_restore_indirect_abi_edges() {
    let f = Fixture::new("indirect-edges");
    f.source("Cargo.toml", "[package]\nname=\"indirect\"\nversion=\"0.1.0\"\nedition=\"2024\"\n[workspace]\n");
    let work = f.root.join("work.jsonl");
    let binary = f.root.join("target/debug/indirect");
    let mut base_count = 0;
    for (stage, call, expected) in [
        ("direct", "step74(x)", "1\n"),
        ("pointer", "{ let target: fn(u64) -> u64 = step73; target(x) }", "2\n"),
        ("restored", "step74(x)", "1\n"),
    ] {
        let mut src = (0..160).map(|i| format!("fn step{i}(x: u64) -> u64 {{ x ^ {i} }}\n")).collect::<String>();
        src.push_str("fn main() {\n    let x = 1u64;\n");
        for i in 0..160 {
            let expr = if i == 74 { call.to_owned() } else { format!("step{i}(x)") };
            src.push_str(&format!("    let x = {expr};\n"));
        }
        src.push_str("    println!(\"{}\", x);\n}\n");
        f.source("src/main.rs", &src);
        let run = f.succeeds(stage, f.native_cargo().args(["run", "--offline", "--quiet"])
            .env_remove("CARGO_PROFILE_DEV_DEBUG").env("LUSTR_WORK_PATH", &work).env("LUST_DAEMON_IDLE", "30"));
        assert_eq!(run.stdout, expected.as_bytes());
        let nm = f.succeeds(&format!("{stage}-symbols"), Command::new("nm").arg("--defined-only").arg(&binary));
        let symbols = String::from_utf8_lossy(&nm.stdout);
        let count = |prefix| symbols.lines().filter_map(|line| line.split_whitespace().last()?.strip_prefix(prefix))
            .filter(|id| id.len() == 16 && id.bytes().all(|c| c.is_ascii_hexdigit())).count();
        assert_eq!(count("fl_"), 161, "{stage} lost native definitions");
        let wrappers = count("f_");
        match stage {
            "direct" => {
                assert!((1..161).contains(&wrappers));
                base_count = wrappers;
            }
            "pointer" => assert!(wrappers > base_count && count("tramp_") > base_count),
            _ => assert_eq!(wrappers, base_count),
        }
        let dwarf = f.succeeds(&format!("{stage}-debug"), Command::new("readelf").arg("--debug-dump=info").arg(&binary));
        let info = String::from_utf8_lossy(&dwarf.stdout);
        assert!(info.contains("(Rust)") && info.contains("): step73"));
    }
    let events = std::fs::read_to_string(work).unwrap().lines()
        .map(|row| serde_json::from_str::<serde_json::Value>(row).unwrap()).collect::<Vec<_>>();
    assert_eq!(events.len(), 3);
    for edit in &events[1..] {
        assert_eq!(edit["pid"], events[0]["pid"]);
        assert_eq!(edit["checked"], 1);
    }
}


#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE and LUSTR_TEST_OUTPUT"]
fn host_discovery_uses_the_installed_native_facts_without_a_child() {
    let f = Fixture::new("host-facts");
    let expected = f.succeeds("native-facts", f.command("lust-core").arg("--lustr-print-cfg"));
    assert!(!expected.stdout.is_empty());
    // Relocate just the entry so a process launch cannot accidentally succeed.
    let bin = f.root.join("bin");
    std::fs::create_dir(&bin).unwrap();
    let entry = bin.join("rustc");
    std::fs::copy(f.package.join("bin/lustr"), &entry).unwrap();
    let query = || {
        let mut command = Command::new(&entry);
        command.current_dir(&f.root).env_remove("LD_LIBRARY_PATH").env("LUSTR_DENY_RUST_DRIVER", "1");
        command
    };
    let plain = f.succeeds("plain", query().args(["--print=cfg"]));
    assert_eq!(plain.stdout, expected.stdout);
    let combined = f.succeeds("combined", query().args(["-", "--target=x86_64-unknown-linux-gnu", "--crate-name=sample",
        "--print=crate-name", "--print=cfg", "--print=split-debuginfo"]));
    assert_eq!(combined.stdout, [b"sample\n".as_slice(), expected.stdout.as_slice(), b"off\n"].concat());
    let custom = f.invoke("custom", query().args(["--print=crate-name", "--crate-name=sample", "--print=cfg", "--cfg=custom"]));
    assert!(!custom.status.success() && custom.stdout.is_empty());
    assert!(String::from_utf8_lossy(&custom.stderr).contains("cannot query native target facts"));
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn cargo_local_reference_family_preserves_lifetimes_and_definition_order() {
    let f = Fixture::new("local-family");
    f.source("Cargo.toml", "[package]\nname=\"associated\"\nversion=\"0.1.0\"\nedition=\"2024\"\n[workspace]\n");
    let oracle = std::env::var_os("LUSTR_TEST_ORACLE").expect("independent LUSTR_TEST_ORACLE");
    let declaration = "struct Token;\ntrait Access { type Borrowed<'a> where Self: 'a; }\n";
    let reader = "fn value<'a>(input: <Token as Access>::Borrowed<'a>) -> &'a u32 { input }\n";
    let main = "fn main() { let n = 17u32; println!(\"{}\", *value(&n)); }\n";
    let implementation = "impl Access for Token { type Borrowed<'r> = &'r u32 where Self: 'r; }\n";
    let base = format!("{declaration}{reader}{main}");
    let initial = format!("{base}{implementation}");
    let binary = f.root.join("target/debug/associated");
    let mut previous = Vec::new();
    for (stage, source, expected) in [
        ("forward", initial.clone(), Some("17\n")),
        ("changed", format!("{base}{}", implementation.replace("u32", "bool")), None),
        ("repair", initial.replace("17u32", "19u32"), Some("19\n")),
        ("escape", initial.replace("-> &'a", "-> &'static"), None),
        ("missing-impl", base.clone(), None),
        ("impl-first", format!("{implementation}{base}"), Some("17\n")),
        ("wrong-arity", initial.replace("Borrowed<'a>)", "Borrowed<'a, 'a>)"), None),
        ("wider", initial.replace("17u32", "217u32"), Some("217\n")),
    ] {
        let input = f.source("src/main.rs", &source);
        let control = f.invoke(&format!("{stage}-oracle"), Command::new(&oracle).env_remove("LD_LIBRARY_PATH")
            .current_dir(&f.root).args(["--edition=2024", "--emit=metadata"]).arg(&input));
        assert_eq!(control.status.code(), Some(if expected.is_some() { 0 } else { 1 }), "{stage}");
        for operation in ["check", "run"] {
            let run = f.invoke(&format!("{stage}-{operation}"), f.native_cargo().env_remove("CARGO_PROFILE_DEV_DEBUG")
                .args([operation, "--quiet", "--offline"]));
            if let Some(expected) = expected {
                assert!(run.status.success(), "{stage}-{operation}: {}", String::from_utf8_lossy(&run.stderr));
                if operation == "run" {
                    assert_eq!(run.stdout, expected.as_bytes());
                    previous = std::fs::read(&binary).unwrap();
                }
            } else {
                assert_eq!(run.status.code(), Some(101), "{stage}-{operation}");
                assert!(run.stdout.is_empty());
                let error = String::from_utf8_lossy(&run.stderr);
                let expected = if stage == "escape" { "L0733" } else { "L0110" };
                assert!(error.contains(expected), "{stage}-{operation}: {error}");
                assert_eq!(std::fs::read(&binary).unwrap(), previous);
            }
        }
    }
    let trace = std::fs::read_to_string(f.root.join("trace.jsonl")).unwrap();
    assert!(!trace.is_empty());
    for row in trace.lines() {
        let record = serde_json::from_str::<serde_json::Value>(row).unwrap();
        assert!(matches!(record["engine"].as_str(), Some("lust" | "lust-failed")), "{row}");
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn cargo_native_pure_library_checks_guards_before_emitting_division() {
    let f = Fixture::new("pure-library-guards");
    f.source("Cargo.toml", "[package]\nname=\"caller\"\nversion=\"0.1.0\"\nedition=\"2024\"\n[workspace]\n[dependencies]\nquotas={path=\"quotas\"}\n");
    f.source("quotas/Cargo.toml", "[package]\nname=\"quotas\"\nversion=\"0.1.0\"\nedition=\"2024\"\n");
    let policy = r#"#![no_std]
pub fn debit(balance: u8, charge: u8) -> u8 { if charge > balance { balance } else { balance - charge } }
pub fn share(n: u16) -> u16 { if n == 0 { 0 } else { 12345 / n } }
pub fn leftover(n: u16) -> u16 { if n != 0 { 12345 % n } else { 0 } }
pub fn ratio(a: i8, d: i8) -> i8 { if d > 0 { a / d } else { 0 } }
pub fn balance(a: i8, d: i8) -> i8 { if 0 >= d { 0 } else { a % d } }
"#;
    f.source("quotas/src/lib.rs", policy);
    f.source("src/main.rs", "fn main(){ let _budget = quotas::debit(4,2); let _n = quotas::share(0) ^ quotas::leftover(7); let _s = quotas::ratio(17,3) ^ quotas::balance(17,3); }\n");
    let proof_log = f.root.join("proofs");
    let compile = |op: &str| {
        let mut cmd = f.native_cargo();
        cmd.args([op, "--offline", "--message-format=json"])
            .env_remove("CARGO_PROFILE_DEV_DEBUG")
            .env("LUST_DAEMON_SOCKET", f.root.join("guard.sock"))
            .env("LUST_DAEMON_IDLE", "120")
            .env("LUSTR_PROOF_PATH", &proof_log)
            .env("CARGO_ENCODED_RUSTFLAGS", "--lustr-verify=pure");
        cmd
    };
    f.succeeds("check", &mut compile("check"));
    let built = f.succeeds("build", &mut compile("build"));
    let program = f.root.join("target/debug/caller");
    f.succeeds("run", &mut Command::new(&program));
    let archive = cargo_library_archive(&built, "quotas");
    let consumer = f.source("reader.rs", r#"fn main() {
    for balance in 0..=u8::MAX {
        for charge in 0..=u8::MAX {
            let remaining = quotas::debit(balance, charge);
            assert_eq!(remaining, balance.checked_sub(charge).unwrap_or(balance));
            if charge <= balance {
                assert_eq!(u16::from(remaining) + u16::from(charge), u16::from(balance));
            }
        }
    }
    for n in 0..=u16::MAX {
        assert_eq!(quotas::share(n), 12345u16.checked_div(n).unwrap_or(0));
        assert_eq!(quotas::leftover(n), 12345u16.checked_rem(n).unwrap_or(0));
    }
    for a in i8::MIN..=i8::MAX {
        for d in i8::MIN..=i8::MAX {
            assert_eq!(quotas::ratio(a, d), if d > 0 { a / d } else { 0 });
            assert_eq!(quotas::balance(a, d), if d > 0 { a % d } else { 0 });
        }
    }
}
"#);
    let reader = f.root.join("reader");
    let mut sdk = Command::new(std::env::var_os("LUSTR_TEST_ORACLE").unwrap());
    sdk.env_remove("LD_LIBRARY_PATH").args(["--edition=2024", "-O", "--extern"])
        .arg(format!("quotas={}", archive.display())).arg(consumer).arg("-o").arg(&reader);
    if archive.with_extension("rmeta").is_file() {
        sdk.arg("--extern").arg(format!("quotas={}", archive.with_extension("rmeta").display()));
    }
    f.succeeds("compile-reader", &mut sdk);
    f.succeeds("all-inputs", &mut Command::new(reader));
    let before = std::fs::read(&program).unwrap();
    let proofs = std::fs::read_to_string(&proof_log).unwrap();
    assert_eq!(proofs.lines().count(), 4);
    for (label, invalid) in [
        ("underfunded", policy.replace("charge > balance", "charge < balance")),
        ("wrong-debit", policy.replace("balance - charge", "charge - balance")),
        ("inverted", policy.replace("n == 0", "n != 0")),
        ("min-div", policy.replace("d > 0", "d != 0")),
        ("min-rem", policy.replace("0 >= d", "0 == d")),
        ("zero-div", policy.replace("d > 0", "d >= 0")),
        ("zero-rem", policy.replace("0 >= d", "0 > d")),
        ("unguarded", policy.replace("if n != 0 { 12345 % n } else { 0 }", "12345 % n")),
    ] {
        f.source("quotas/src/lib.rs", &invalid);
        for op in ["check", "build"] {
            let out = f.invoke(&format!("{label}-{op}"), &mut compile(op));
            assert_eq!(out.status.code(), Some(101));
            assert!(String::from_utf8_lossy(&out.stdout).contains("verification failed")
                || String::from_utf8_lossy(&out.stderr).contains("verification failed"));
            assert_eq!(std::fs::read(&program).unwrap(), before);
            assert_eq!(std::fs::read_to_string(&proof_log).unwrap(), proofs);
        }
    }
    f.source("quotas/src/lib.rs", &policy.replace("12345", "54321"));
    f.succeeds("repair", &mut compile("build"));
    f.succeeds("run-repaired", &mut Command::new(program));
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE and LUSTR_TEST_OUTPUT"]
fn cargo_native_pure_contract_tracks_artifacts_and_rejects_stale_proofs() {
    let f = Fixture::new("cargo-purity");
    f.source("Cargo.toml", "[package]\nname=\"client\"\nversion=\"0.0.0\"\nedition=\"2024\"\n[workspace]\n[dependencies]\npolicy={path=\"policy\"}\n");
    f.source("policy/Cargo.toml", "[package]\nname=\"policy\"\nversion=\"0.0.0\"\nedition=\"2024\"\n");
    let provider = "#![no_std]\npub fn accept(n: u32) -> bool { n < 100 }\n";
    f.source("policy/src/lib.rs", provider);
    let main = "fn main() { let _ok = policy::accept(42); }\n";
    f.source("src/main.rs", main);
    let record = f.root.join("proofs.jsonl");
    let binary = f.root.join("target/debug/client");
    let run = |stage: &str, op: &str, expected: Option<&str>, worker: &str| {
        let before = std::fs::read(&binary).ok();
        let output = f.invoke(&format!("{stage}-{op}"), f.native_cargo()
            .env("LUST_DAEMON_IDLE", "120")
            .env("LUST_DAEMON_SOCKET", f.root.join(worker))
            .env("LUSTR_PROOF_PATH", &record)
            .env("RUSTFLAGS", "--lustr-verify=pure")
            .args([op, "--offline"]));
        let errors = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(if expected.is_some() { 101 } else { 0 }), "{stage}-{op}: {errors}");
        assert!(!errors.contains("Rust driver requested"));
        if let Some(diagnostic) = expected {
            assert!(errors.contains(diagnostic), "{stage}-{op}: {errors}");
            assert_eq!(std::fs::read(&binary).ok(), before);
        }
    };
    let proofs = || std::fs::read_to_string(&record).unwrap().lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap()).collect::<Vec<_>>();
    for op in ["check", "build"] {
        run("prime", op, None, "worker.sock");
        let rows = proofs();
        assert_eq!(rows.len(), if op == "check" { 2 } else { 4 });
        for (row, name) in rows[rows.len()-2..].iter().zip(["policy", "client"]) {
            assert_eq!(row["schema"], "lustr-purity-v1");
            assert_eq!(row["crate"], name);
            assert_eq!(row["mode"], op);
            assert_eq!(row["functions"], 1);
            assert!(row["blocks"].as_u64().unwrap() >= 1);
            assert_eq!(row["backend_verified"], false);
            assert!(row["artifact_sha256"].as_array().unwrap().iter().all(|h| h.as_str().unwrap().len() == 64));
        }
        run("noop", op, None, "worker.sock");
        assert_eq!(proofs(), rows);
    }
    f.succeeds("execute", &mut Command::new(&binary));
    for (label, body) in [
        ("guard-zero", "if x == 0 { 0 } else { 84 / x }"),
        ("guard-inverse", "if 0 != x { 84 % x } else { 1 }"),
        ("constant", "x / 7"),
    ] {
        f.source("src/main.rs", &format!("fn ratio(x: u32) -> u32 {{ {body} }} fn main() {{ let _n = ratio(3); }}"));
        for op in ["check", "build"] {
            run(label, op, None, "worker.sock");
        }
        f.succeeds(&format!("{label}-run"), &mut Command::new(&binary));
    }
    for (label, valid) in [
        ("dispatch", "fn dispatch(go:bool,ready:bool) { if go && ready { assert!(go); } } fn main(){dispatch(true,true);}"),
        ("deny", "fn dispatch(go:bool) { if go {return;} assert!(!go); } fn main(){dispatch(false);}"),
        ("assert-divisor", "fn quota(n:u32)->u32 { if n==0 {return 0;} assert!(n!=0); 80/n } fn main(){let _n=quota(4);}"),
        ("separate", "fn safe(a:bool,b:bool){if a {assert!(a);} if b {assert!(b);}} fn main(){safe(true,false);}"),
        ("signed-literal", "fn safe(a:i32)->i32{a/2} fn main(){let _q=safe(10);}"),
        ("dead-panic", "fn safe(n:u32){if n==0 {if n!=0 {panic!(\"bad\");}}} fn main(){safe(0);}"),
    ] {
        f.source("src/main.rs", valid);
        for op in ["check", "build"] {
            run(label, op, None, "worker.sock");
        }
        f.succeeds(&format!("{label}-run"), &mut Command::new(&binary));
    }
    for (label, invalid) in [
        ("inverted-assert", "fn bad(go:bool){if go {assert!(!go);}} fn main(){bad(false);}"),
        ("joined-assert", "fn bad(go:bool,ready:bool){if go || ready {assert!(go);}} fn main(){bad(true,true);}"),
        ("partial", "fn bad(a:bool,b:bool){if a {assert!(a);} if b {assert!(a);}} fn main(){bad(true,true);}"),
        ("negative-div", "fn bad(x:i32,d:i32)->i32 { if d<0 {x/d} else {0} } fn main(){let _n=bad(7,2);}"),
        ("wrong-assert", "fn bad(go:bool,ready:bool){if ready {assert!(go);}} fn main(){bad(true,true);}"),
        ("overwritten-assert", "fn bad(mut go:bool){if go {go=false;assert!(go);}} fn main(){bad(false);}"),
        ("assert-false", "fn main(){assert!(false);}"),
        ("unrelated-assert", "fn bad(x:u32,y:u32){if x==0 {return;}assert!(y!=0);} fn main(){bad(1,1);}"),
        ("io", "fn main() { println!(\"forbidden\"); }"),
        ("loop", "fn main() { loop {} }"),
        ("inverted", "fn bad(x:u32)->u32 { if x == 0 { 10/x } else { 0 } } fn main(){let _n=bad(1);}"),
        ("signed", "fn bad(x:i32)->i32 { if x != 0 { 10/x } else { 0 } } fn main(){let _n=bad(1);}"),
        ("overwritten", "fn bad(mut x:u32,y:u32)->u32 { if x != 0 { x=y; 10/x } else { 0 } } fn main(){let _n=bad(1,0);}"),
        ("unrelated", "fn bad(x:u32,y:u32)->u32 { if x != 0 { 10/y } else { 0 } } fn main(){let _n=bad(1,0);}"),
        ("cycle", "fn again(n: u32) -> u32 { again(n) } fn main() { let _n = again(1); }"),
        ("panic", "fn bad(n: u32) -> u32 { 1 / n } fn main() { let _n = bad(0); }"),
    ] {
        f.source("src/main.rs", invalid);
        let rows = proofs();
        for op in ["check", "build"] {
            run(label, op, Some("verification"), "worker.sock");
            run(&format!("{label}-repeat"), op, Some("verification"), "worker.sock");
        }
        assert_eq!(proofs(), rows);
        f.source("src/main.rs", main);
        run(&format!("{label}-repair"), "build", None, "worker.sock");
    }
    // Neither an old diagnostic receipt nor an artifact that Cargo marked
    // fresh grants another worker permission to trust this provider.
    f.source("src/main.rs", &main.replace("42", "43"));
    let rows = proofs();
    run("another-worker", "build", Some("verification"), "new.sock");
    assert_eq!(proofs(), rows);
    f.source("policy/src/lib.rs", &provider.replace("100", "50"));
    run("reprove", "build", None, "new.sock");
    assert_eq!(proofs().len(), rows.len()+2);
    let trace = std::fs::read_to_string(f.root.join("trace.jsonl")).unwrap();
    assert!(!trace.contains("rust-complement") && !trace.contains("pinned-rust"));
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE and LUSTR_TEST_OUTPUT"]
fn native_library_inactive_modules_do_not_request_shipped_functions() {
    let f = Fixture::new("inactive-modules");
    f.source("Cargo.toml", "[package]\nname=\"inactive\"\nversion=\"0.1.0\"\nedition=\"2024\"\n");
    let src = r#"#![no_std]
#[cfg(test)]
extern crate std;
#[cfg(test)]
mod tests {
    use core::marker::PhantomData;
    #[derive(Debug)]
    struct Tag<T> { marker: PhantomData<T> }
    #[test]
    fn active_only_in_tests() {
        let tag: Tag<u32> = Tag { marker: PhantomData };
        std::println!("{:?}", tag);
    }
}
pub fn enabled(x: u32) -> bool { x < 10 }
"#;
    f.source("src/lib.rs", src);
    let out = f.succeeds("active", f.native_cargo().args(["test", "--lib", "--offline", "--", "--nocapture"]));
    assert!(String::from_utf8_lossy(&out.stdout).contains("Tag { marker: PhantomData<u32> }"));
    for (label, content) in [("inactive", src.to_owned()), ("changed", src.replace("u32>", "u64>"))] {
        f.source("src/lib.rs", &content);
        f.succeeds(label, f.native_cargo().args(["build", "--lib", "--offline"]));
    }
    f.source("src/lib.rs", &src.replace("x < 10", "x"));
    assert_eq!(f.invoke("invalid", f.native_cargo().args(["check","--lib","--offline"])).status.code(), Some(101));
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE and LUSTR_TEST_OUTPUT"]
fn cargo_native_pure_countdowns_require_guarded_descent_on_every_iteration() {
    let f = Fixture::new("pure-loops");
    f.source("Cargo.toml", "[package]\nname=\"countdown\"\nversion=\"0.1.0\"\nedition=\"2024\"\n[workspace]\n");
    let record = f.root.join("proofs.jsonl");
    let binary = f.root.join("target/debug/countdown");
    let run = |label: &str, op: &str, succeeds: bool| {
        let out = f.invoke(&format!("{label}-{op}"), f.native_cargo()
            .env("LUST_DAEMON_IDLE", "120")
            .env("LUSTR_PROOF_PATH", &record)
            .env("CARGO_ENCODED_RUSTFLAGS", "--lustr-verify=pure")
            .args([op, "--offline"]));
        let errors = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(if succeeds { 0 } else { 101 }), "{label}-{op}: {errors}");
        if !succeeds {
            assert!(errors.contains("verification failed"), "{label}-{op}: {errors}");
        }
    };
    let valid = r#"fn sum(mut n: u8) -> u8 {
    let mut total = 0u8;
    while n > 0 {
        total = total.wrapping_add(n);
        n -= 1;
    }
    total
}
fn drain(x: u16, mut y: u32) {
    let mut n = x;
    while 0 < n { n = n - 1; }
    while y != 0 { y = y.wrapping_sub(1); }
}
fn main() {
    let _a = sum(0);
    let _b = sum(255);
    drain(4, 0);
    drain(0, 17);
}
"#;
    f.source("src/main.rs", valid);
    for op in ["check", "build"] {
        run("valid", op, true);
    }
    f.succeeds("run", &mut Command::new(&binary));
    let original = std::fs::read(&binary).unwrap();
    let proofs = std::fs::read_to_string(&record).unwrap();
    assert_eq!(proofs.lines().count(), 2);
    for (label, invalid) in [
        ("zero-only", valid.replace("n > 0", "n == 0")),
        ("zero-step", valid.replace("y.wrapping_sub(1)", "y.wrapping_sub(0)")),
        ("overshoot", valid.replace("n -= 1", "n -= 2")),
        ("signed", valid.replace("mut y: u32", "mut y: i32")),
        ("other-local", valid.replace("n -= 1", "total -= 1")),
        ("reset", valid.replace("n -= 1", "n -= 1; n = 1")),
        ("repeat", valid.replace("n -= 1", "n -= 1; n -= 1")),
        ("skip", valid.replace("n -= 1", "if n == 1 { continue; } n -= 1")),
        ("stale-guard", valid.replace("n > 0", "{ let go = n > 0; n = 0; go }")),
        ("after", valid.replace("n -= 1;\n    }", "n -= 1;\n    } n -= 1;")),
        ("other-cycle", valid.replace("drain(0, 17);", "loop {}")),
        ("io", valid.replace("n -= 1", "println!(\"side effect\"); n -= 1")),
        ("divisor", valid.replace("n = n - 1", "let _q = 42 / y; n = n - 1")),
        ("recursion", valid.replace("n -= 1", "total = sum(n); n -= 1")),
    ] {
        f.source("src/main.rs", &invalid);
        for op in ["check", "build"] {
            run(label, op, false);
            assert_eq!(std::fs::read(&binary).unwrap(), original);
            assert_eq!(std::fs::read_to_string(&record).unwrap(), proofs);
        }
    }
    f.source("src/main.rs", &valid.replace("n -= 1", "n = n.wrapping_sub(1)"));
    run("repair", "build", true);
    f.succeeds("run-repaired", &mut Command::new(binary));
    assert_eq!(std::fs::read_to_string(record).unwrap().lines().count(), 3);
    let trace = std::fs::read_to_string(f.root.join("trace.jsonl")).unwrap();
    assert!(!trace.contains("rust-complement") && !trace.contains("pinned-rust"));
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn cargo_native_named_records_have_typed_fields_in_rust_metadata() {
    let f = Fixture::new("named-record-metadata");
    f.source("Cargo.toml", "[package]\nname=\"records\"\nversion=\"0.1.0\"\nedition=\"2024\"\n");
    let records = "pub struct Point { pub x: i32, pub y: i64 }\npub struct Entry { pub enabled: bool, pub tag: char, pub code: u16 }\n";
    let provider = format!("{records}pub fn scale(n: i32) -> i32 {{ n.wrapping_mul(2) }}\n");
    let source = f.source("src/lib.rs", &provider);
    let consumer = r#"use records::{Point, Entry};
fn main() {
    let mut point = Point { y: i64::MAX, x: -21 };
    point.x += 1;
    let Point { x, y } = point;
    assert_eq!((x, y), (-20i32, i64::MAX));
    let entry = Entry { enabled: true, tag: 'λ', code: u16::MAX };
    assert_eq!((entry.enabled, entry.tag, entry.code), (true, 'λ', u16::MAX));
    assert_eq!(records::scale(x), -40);
}
"#;
    let oracle = std::env::var_os("LUSTR_TEST_ORACLE").expect("independent SDK");
    let compile = |label: &str, operation: &str, reader: &str, error: Option<&str>| {
        let output = f.succeeds(label, f.native_cargo().args([operation, "--offline", "--lib", "--message-format=json"]));
        assert_eq!(f.engine(), "lust");
        let extension = if operation == "check" { ".rmeta" } else { ".rlib" };
        let artifact = output.stdout.split(|&byte| byte == b'\n').find_map(|line| {
            let record: serde_json::Value = serde_json::from_slice(line).ok()?;
            if record["reason"] != "compiler-artifact" || record["target"]["name"] != "records" { return None; }
            record["filenames"].as_array()?.iter().filter_map(|filename| filename.as_str())
                .find(|path| path.ends_with(extension)).map(PathBuf::from)
        }).expect("Cargo reported the native library");
        let binary = f.root.join(format!("reader-{label}"));
        let mut command = Command::new(&oracle);
        command.current_dir(&f.root).env_remove("LD_LIBRARY_PATH").arg("--edition=2024")
            .arg(f.source("consumer.rs", reader)).arg("--extern").arg(format!("records={}", artifact.display()))
            .arg("-o").arg(&binary);
        if operation == "check" {
            command.arg("--emit=metadata");
        } else if artifact.with_extension("rmeta").is_file() {
            command.arg("--extern").arg(format!("records={}", artifact.with_extension("rmeta").display()));
        }
        let result = f.invoke(&format!("read-{label}"), &mut command);
        let stderr = String::from_utf8_lossy(&result.stderr);
        if let Some(code) = error {
            assert_eq!(result.status.code(), Some(1), "{stderr}");
            assert!(stderr.contains(code), "{stderr}");
        } else {
            assert!(result.status.success(), "{stderr}");
            if operation == "build" { f.succeeds(&format!("run-{label}"), &mut Command::new(binary)); }
        }
    };
    compile("check", "check", consumer, None);
    compile("build", "build", consumer, None);
    assert_eq!(std::fs::read_to_string(&source).unwrap(), provider);
    f.source("src/lib.rs", &provider.replace("tag: char", "tag: u32"));
    compile("changed-field", "check", consumer, Some("E0308"));
    f.source("src/lib.rs", &provider);
    compile("repair", "check", consumer, None);
    f.source("src/lib.rs", &format!("#![no_std]\n{records}"));
    compile("types-only", "build", &consumer.replace("    assert_eq!(records::scale(x), -40);", ""), None);
    let methods = "#![no_std]\npub struct Flag { pub ready: bool }\nimpl Flag { pub fn test(self) -> bool { self.ready } pub fn inverted(self) -> bool { !self.ready } }\n";
    let reader = "use records::Flag; fn main() { assert!(Flag { ready: true }.test()); assert!(Flag::inverted(Flag { ready: false })); }";
    f.source("src/lib.rs", methods);
    compile("method-check", "check", reader, None);
    compile("method-link", "build", reader, None);
    compile("method-move", "check", "fn main() { let x = records::Flag { ready: true }; x.test(); x.test(); }", Some("E0382"));
    compile("method-root", "check", "fn main() { records::test(records::Flag { ready: true }); }", Some("E0425"));
    let generics = "pub struct Pair<A, B> { pub a: A, pub b: B }\npub struct Holder<T> { pub inner: T }\n";
    let reader = r#"use records::{Holder, Pair};
fn pass<T>(v: T) -> Holder<T> { Holder { inner: v } }
fn main() {
    let pair: Pair<String, u32> = Pair { a: String::from("abc"), b: 42 };
    let Pair { a, b } = pass(pair).inner;
    assert_eq!(a, "abc");
    assert_eq!(b, 42);
    assert_eq!(std::mem::size_of::<Holder<[u64; 2]>>(), 16);
}"#;
    f.source("src/lib.rs", generics);
    compile("generic-check", "check", reader, None);
    compile("generic-link", "build", reader, None);
    compile("sized", "check", "fn main() { let _: Option<&records::Holder<str>> = None; }", Some("E0277"));
    f.source("src/lib.rs", &format!("#![no_std]\n{generics}"));
    compile("generic-core", "build", reader, None);
    compile("generic-swap", "check", &reader.replace("Pair<String, u32>", "Pair<u32, String>"), Some("E0308"));
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn cargo_native_named_records_cross_a_renamed_dependency_and_track_field_edits() {
    let f = Fixture::new("record-imports");
    f.source("Cargo.toml", "[package]\nname=\"record-app\"\nversion=\"0.1.0\"\nedition=\"2024\"\n[dependencies]\nmodel={package=\"record-model\",path=\"model\"}\n");
    f.source("model/Cargo.toml", "[package]\nname=\"record-model\"\nversion=\"0.1.0\"\nedition=\"2024\"\n");
    let records = "pub struct Point { pub x: i32, pub y: i32 }\npub struct Label { pub tag: char, pub selected: bool }\n";
    let code = "pub fn double(x: i32) -> i32 { x.wrapping_mul(2) }\n";
    let provider = [records, code].concat();
    f.source("model/src/lib.rs", &provider);
    let application = r#"use model::{Point, Label};
fn value(point: &Point, label: Label) -> i32 {
    if label.selected && label.tag == 't' { point.x + point.y } else { 0 }
}
fn main() {
    let mut point = Point { y: 6, x: 13 };
    point.y += 2;
    let label = Label { tag: 't', selected: true };
    let result = model::double(value(&point, label));
    println!("{result}");
}
"#;
    f.source("src/main.rs", application);
    let oracle = std::env::var_os("LUSTR_TEST_ORACLE").expect("independent SDK");
    let run = ["run", "--offline", "--quiet"];
    let expected = f.succeeds("oracle", f.command("cargo").env("RUSTC", oracle)
        .env("CARGO_TARGET_DIR", f.root.join("oracle")).args(run)).stdout;
    assert_eq!(expected, b"42\n");
    let native = || {
        let mut command = f.native_cargo();
        command.env_remove("CARGO_PROFILE_DEV_DEBUG");
        command
    };
    let check = ["check", "--offline"];
    f.succeeds("check", native().args(check));
    assert_eq!(f.succeeds("run", native().args(run)).stdout, expected);
    let binary = f.root.join("target/debug/record-app");
    let valid = std::fs::read(&binary).unwrap();
    f.source("model/src/lib.rs", &provider.replace("tag: char", "tag: u32"));
    for (label, args) in [("changed-check", check.as_slice()), ("changed-run", run.as_slice())] {
        let failed = f.invoke(label, native().args(args));
        assert_eq!(failed.status.code(), Some(101));
        assert!(String::from_utf8_lossy(&failed.stderr).contains("L0110"), "{}", String::from_utf8_lossy(&failed.stderr));
        assert!(failed.stdout.is_empty());
        assert_eq!(std::fs::read(&binary).unwrap(), valid);
    }
    f.source("model/src/lib.rs", &provider);
    f.succeeds("repair-check", native().args(check));
    assert_eq!(f.succeeds("repair-run", native().args(run)).stdout, expected);
    f.source("model/src/lib.rs", &format!("#![no_std]\n{records}"));
    f.source("src/main.rs", &application.replace("model::double(value(&point, label))", "value(&point, label)"));
    assert_eq!(f.succeeds("records-only", native().args(run)).stdout, b"21\n");
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE and LUSTR_TEST_OUTPUT"]
fn cargo_native_release_thin_lto_and_strip_follow_the_profile() {
    let f = Fixture::new("thin-release");
    f.source("Cargo.toml", r#"[package]
name = "thin"
version = "0.1.0"
edition = "2024"
[workspace]
[profile.release]
lto = "thin"
strip = "symbols"
"#);
    let source = r#"fn answer(v: u32) -> u32 { v.wrapping_add(2) }
fn main() { println!("{}", answer(40)); }
#[test]
fn test_answer() { assert_eq!(answer(40), 42); }
"#;
    f.source("src/main.rs", source);
    let run = ["run", "--release", "--offline", "--quiet"];
    let exe = f.root.join("target/release/thin");
    let has_symbols = |name: &str| {
        let info = f.succeeds(name, Command::new("readelf").arg("-SW").arg(&exe));
        String::from_utf8(info.stdout).unwrap().contains(".symtab")
    };
    for (label, lto, strip, symbols) in [
        ("ordinary", "false", "none", true),
        ("thin", "thin", "symbols", false),
        ("thin-debug-strip", "thin", "debuginfo", true),
        ("ordinary-strip", "false", "symbols", false),
    ] {
        let result = f.succeeds(label, f.native_cargo().args(run)
            .env("CARGO_PROFILE_RELEASE_LTO", lto)
            .env("CARGO_PROFILE_RELEASE_STRIP", strip));
        assert_eq!(result.stdout, b"42\n");
        assert_eq!(has_symbols(&format!("{label}-sections")), symbols);
    }
    let tested = f.succeeds("thin-test", f.native_cargo().args(["test", "--release", "--offline", "--bin", "thin"]));
    assert!(String::from_utf8_lossy(&tested.stdout).contains("1 passed"));
    f.source("src/main.rs", &source.replace("answer(40)", "answer(false)"));
    let before = std::fs::read(&exe).unwrap();
    let rejected = f.invoke("thin-invalid", f.native_cargo().args(["build", "--release", "--offline"]));
    assert_eq!(rejected.status.code(), Some(101));
    assert_eq!(std::fs::read(&exe).unwrap(), before);
    f.source("src/main.rs", &source.replace("answer(40)", "answer(41)"));
    assert_eq!(f.succeeds("thin-repair", f.native_cargo().args(run)).stdout, b"43\n");
    assert!(!has_symbols("repaired-sections"));
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE and LUSTR_TEST_OUTPUT"]
fn cargo_native_async_polls_and_cancels_retained_frames() {
    let f = Fixture::new("async-frames");
    f.source("Cargo.toml", "[package]\nname=\"frames\"\nversion=\"0.1.0\"\nedition=\"2024\"\n[workspace]\n");
    let binary = f.root.join("target/debug/frames");
    let run = |label: &str, source: &str, expected: Option<&str>| {
        f.source("src/main.rs", source);
        let prior = std::fs::read(&binary).ok();
        for operation in ["check", "build"] {
            let out = f.invoke(&format!("{label}-{operation}"), f.native_cargo()
                .env("LUST_DAEMON_IDLE", "120")
                .args([operation, "--offline"]));
            let errors = String::from_utf8_lossy(&out.stderr);
            assert_eq!(out.status.code(), Some(if expected.is_some() { 0 } else { 101 }), "{label}-{operation}: {errors}");
            if expected.is_none() {
                assert!(errors.contains("error") && !errors.contains("panicked at"), "{errors}");
                assert_eq!(prior, std::fs::read(&binary).ok());
            }
        }
        if let Some(output) = expected {
            let exec = f.succeeds(&format!("{label}-run"), &mut Command::new(&binary));
            assert_eq!(String::from_utf8(exec.stdout).unwrap(), output);
        }
    };
    let direct = r#"fn helper(x: u64) -> u64 { x ^ 13 }
async fn compute() -> u64 { helper(std::future::ready(7u64).await) }
fn main() {
    use std::{future::Future, pin::pin, task::{Context, Poll, Waker}};
    let mut future = pin!(compute());
    let mut context = Context::from_waker(Waker::noop());
    let Poll::Ready(value) = future.as_mut().poll(&mut context) else { unreachable!() };
    println!("{value}");
}
"#;
    let cancel = r#"use std::{future::{pending, Future}, task::{Context, Waker}};
struct Guard { number: u32 }
impl Drop for Guard {
    fn drop(&mut self) { println!("drop {}", self.number); }
}
async fn finish(n: u32) -> u32 {
    println!("enter");
    std::future::ready(n + 2).await
}
fn main() {
    let mut ctx = Context::from_waker(Waker::noop());
    let mut ready = Box::pin(finish(40));
    println!("created");
    let std::task::Poll::Ready(value) = ready.as_mut().poll(&mut ctx) else { panic!() };
    println!("{value}");
    let guard = Guard { number: 9 };
    let mut task = Box::pin(async move {
        pending::<()>().await;
        drop(guard);
        println!("resumed");
    });
    assert!(task.as_mut().poll(&mut ctx).is_pending());
    assert!(task.as_mut().poll(&mut ctx).is_pending());
    println!("suspended");
    drop(task);
    println!("cancelled");
}
"#;
    let delay = r#"use std::{future::Future, pin::pin, task::{Context, Waker, Poll}};
async fn value(n: u64) -> u64 {
    println!("running");
    n.wrapping_add(std::future::ready(2u64).await)
}
async fn delegate(n: u64) -> u64 { value(n).await }
fn main() {
    let mut f = pin!(delegate(40));
    let mut cx = Context::from_waker(Waker::noop());
    println!("created");
    let Poll::Ready(result) = f.as_mut().poll(&mut cx) else { unreachable!() };
    println!("{result}");
}
"#;
    let unused = r#"struct Marker;
impl Drop for Marker { fn drop(&mut self) { println!("drop"); } }
async fn unused(_arg: Marker) { println!("ran"); }
fn main() {
    let f = unused(Marker);
    println!("created");
    drop(f);
    println!("end");
}
"#;
    let bound = r#"use std::{future::{Future, pending}, pin::pin, task::{Context, Poll, Waker}};
struct Guard { n: u32 }
impl Drop for Guard { fn drop(&mut self) { println!("drop {}", self.n); } }
async fn input(n: u32) -> u32 {
    println!("child");
    n + 2
}
async fn collect(n: u32) -> u32 {
    let total: u32 = input(n).await;
    println!("parent");
    total + 3
}
async fn suspended(g: Guard) -> u32 {
    let value = pending::<u32>().await;
    println!("unreachable");
    value + g.n
}
fn main() {
    let mut f = pin!(collect(37));
    let mut cx = Context::from_waker(Waker::noop());
    println!("created");
    let Poll::Ready(v) = f.as_mut().poll(&mut cx) else { panic!() };
    println!("{v}");
    let mut p = Box::pin(suspended(Guard { n: 9 }));
    assert!(p.as_mut().poll(&mut cx).is_pending());
    assert!(p.as_mut().poll(&mut cx).is_pending());
    println!("pending");
    drop(p);
    println!("end");
}
"#;
    let discarded = r#"use std::{future::{Future, ready},pin::pin,task::{Context, Waker, Poll}};
struct Log { id: u32 }
impl Drop for Log { fn drop(&mut self) { println!("drop {}", self.id); } }
async fn run() {
    ready(Log { id: 1 }).await;
    println!("after");
}
async fn wild() {
    let _ = ready(Log { id: 2 }).await;
    println!("wild");
}
fn main() {
    let mut cx = Context::from_waker(Waker::noop());
    let mut a = pin!(run());
    let Poll::Ready(()) = a.as_mut().poll(&mut cx) else { panic!() };
    let mut b = pin!(wild());
    let Poll::Ready(()) = b.as_mut().poll(&mut cx) else { panic!() };
}
"#;
    run("bound", bound, Some("created\nchild\nparent\n42\npending\ndrop 9\nend\n"));
    run("bad-binding", &bound.replace("let total: u32", "let total: bool"), None);
    run("repaired-binding", &bound.replace("total + 3", "total + 4"), Some("created\nchild\nparent\n43\npending\ndrop 9\nend\n"));
    run("discarded", discarded, Some("drop 1\nafter\ndrop 2\nwild\n"));
    run("ready", direct, Some("10\n"));
    run("invalid", &direct.replace("7u64", "false"), None);
    run("repair", &direct.replace("7u64", "3u64"), Some("14\n"));
    run("cancel", cancel, Some("created\nenter\n42\nsuspended\ndrop 9\ncancelled\n"));
    run("unpolled", unused, Some("created\ndrop\nend\n"));
    run("wrong-output", "async fn bad() -> u64 { core::future::ready(false).await } fn main() { let _ = bad(); }", None);
    run("nested", delay, Some("created\nrunning\n42\n"));
    run("not-future", &delay.replace("value(n).await", "42u64.await"), None);
    run("outside-async", "fn main() { std::future::ready(1).await; }", None);
    run("closure", "fn main() { let _ = async { let f = || std::future::ready(1).await; f() }; }", None);
    run("private", "fn main() { let mut a = 2u32; let _ = std::pin::Pin { __lustr_pointer: &mut a }; }", None);
    run("repaired", delay, Some("created\nrunning\n42\n"));
    f.source("src/main.rs", r#"use std::{future::{ready, Future}, task::{Context, Waker}};
fn main() {
    let mut task = Box::pin(ready(7u32));
    let mut cx = Context::from_waker(Waker::noop());
    assert!(task.as_mut().poll(&mut cx).is_ready());
    let _ = task.as_mut().poll(&mut cx);
}
"#);
    f.succeeds("repoll-build", f.native_cargo().args(["build", "--offline"]));
    let repoll = f.invoke("repoll-run", &mut Command::new(&binary));
    assert!(!repoll.status.success());
    let error = String::from_utf8_lossy(&repoll.stderr);
    assert!(error.contains("library/core/src/future/ready.rs:23:35:")
        && error.contains("`Ready` should not be polled after completion"), "{error}");
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn cargo_native_record_identity_and_moves_survive_same_shape_imports() {
    let f = Fixture::new("record-identity");
    f.source("Cargo.toml", "[package]\nname=\"record-identity\"\nversion=\"0.1.0\"\nedition=\"2024\"\n[dependencies]\nfirst={path=\"first\"}\nsecond={path=\"second\"}\n");
    let provider = "pub struct Shared { pub x: i64, pub y: i64, pub flag: bool, pub mark: char }\n";
    for (name, attrs) in [("first", ""), ("second", "#![no_std]\n")] {
        f.source(&format!("{name}/Cargo.toml"), &format!("[package]\nname=\"{name}\"\nversion=\"0.1.0\"\nedition=\"2024\"\n"));
        f.source(&format!("{name}/src/lib.rs"), &format!("{attrs}{provider}"));
    }
    let application = r#"use first::Shared;
use second::Shared as Other;
struct Pair { left: Shared, right: Other }
fn value(item: &Shared) -> i64 { if item.flag { item.y } else { item.x } }
fn main() {
    let left = Shared { x: 1, y: 20, flag: true, mark: 'a' };
    let right = Other { x: 22, y: 1, flag: false, mark: 'b' };
    let mut pair = Pair { left, right };
    pair.right.x += 1;
    println!("{} {} {}", value(&pair.left) + pair.right.x, pair.left.mark, pair.right.mark);
}
"#;
    f.source("src/main.rs", application);
    let rustc = std::env::var_os("LUSTR_TEST_ORACLE").expect("independent SDK");
    let oracle = || {
        let mut command = f.command("cargo");
        command.env("RUSTC", &rustc).env("CARGO_TARGET_DIR", f.root.join("oracle"));
        command
    };
    let run = ["run", "--offline", "--quiet"];
    let expected = f.succeeds("oracle", oracle().args(run)).stdout;
    assert_eq!(expected, b"43 a b\n");
    assert_eq!(f.succeeds("run", f.native_cargo().args(run)).stdout, expected);
    for (label, from, to, native, sdk) in [
        ("owner", "value(&pair.left)", "value(&pair.right)", "L0110", "E0308"),
        ("unknown", "pair.right.mark", "pair.right.unknown", "L0103", "E0609"),
        ("moved", "pair.right.mark", "right.mark", "L0301", "E0382"),
    ] {
        f.source("src/main.rs", &application.replace(from, to));
        for (mut command, code) in [(oracle(), sdk), (f.native_cargo(), native)] {
            let result = f.invoke(&format!("{label}-{code}"), command.args(["check", "--offline"]));
            let stderr = String::from_utf8_lossy(&result.stderr);
            assert_eq!(result.status.code(), Some(101), "{stderr}");
            assert!(stderr.contains(code), "{stderr}");
        }
    }
    f.source("src/main.rs", application);
    f.source("first/src/lib.rs", &provider.replace("pub x: i64, pub y: i64", "pub y: i64, pub x: i64"));
    assert_eq!(f.succeeds("reorder", f.native_cargo().args(run)).stdout, expected);
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn cargo_native_tests_register_only_items_and_compare_sequences_once() {
    let f = Fixture::new("test-with-closures");
    f.source("Cargo.toml", "[package]\nname=\"sequences\"\nversion=\"0.1.0\"\nedition=\"2024\"\n[workspace]\n");
    let source = r#"#![no_std]
#[test]
fn sequences() {
    extern crate std;
    let mut visits = 0;
    let bytes: &[u8] = b"data";
    let mut read = || { visits += 1; bytes };
    assert_eq!(read(), b"data");
    assert_ne!(&[1, 2], read());
    assert_ne!(read(), &[1; 4]);
    assert_eq!(std::vec![100u8, 97, 116, 97], read());
    assert_eq!(visits, 4);
}
#[test]
#[should_panic(expected = "left: [97, 98, 99]")]
fn mismatch() {
    let right: &[u8] = &[2, 3, 5, 7];
    assert_eq!(b"abc", right);
}
#[test]
#[should_panic(expected = "assertion failed: compare(long_identifier_in_the_first_argument,\n    second_argument_with_a_long_name)")]
fn wrapping() {
    fn compare(_: u64, _: u64) -> bool { false }
    let long_identifier_in_the_first_argument = 1u64;
    let second_argument_with_a_long_name = 7;
    assert!(compare(long_identifier_in_the_first_argument, second_argument_with_a_long_name));
}
"#;
    for (case, code, ok) in [
        ("initial", source.to_string(), true),
        ("wrong-element", source.replace("&[1, 2]", "&[1u32, 2]"), false),
        ("repaired", source.replace("&[1, 2]", "&[7u8, 8]"), true),
    ] {
        f.source("src/lib.rs", &code);
        let mut sdk = f.command("cargo");
        sdk.env("RUSTC", std::env::var_os("LUSTR_TEST_ORACLE").unwrap()).env("CARGO_TARGET_DIR", f.root.join("sdk-target"));
        for (name, mut cargo) in [("sdk", sdk), ("native", f.native_cargo())] {
            let out = f.invoke(&format!("{case}-{name}"), cargo.args(["test", "--lib", "--offline"]));
            let stdout = String::from_utf8_lossy(&out.stdout);
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert_eq!(out.status.code(), Some(if ok { 0 } else { 101 }), "{case}-{name}: {stdout} {stderr}");
            if ok {
                assert!(stdout.contains("3 passed; 0 failed"), "{case}-{name}: {stdout}");
            } else {
                assert!(stderr.contains("u32") && stderr.contains("u8"), "{case}-{name}: {stderr}");
            }
        }
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and readelf"]
fn cargo_native_debug_describes_scoped_sync_storage() {
    let f = Fixture::new("debug-sync");
    f.source("Cargo.toml", "[package]\nname=\"debug-sync\"\nversion=\"0.1.0\"\nedition=\"2024\"\n[workspace]\n");
    f.source("src/main.rs", r#"use std::sync::{Barrier, Mutex, atomic::{AtomicU64, Ordering}};
fn main() {
    let count = AtomicU64::new(1);
    let gate = Barrier::new(2);
    let data = Mutex::new(20u64);
    std::thread::scope(|scope| {
        let other = scope.spawn(|| {
            count.fetch_add(1, Ordering::Relaxed);
            gate.wait();
            *data.lock().unwrap()
        });
        gate.wait();
        let value = other.join().unwrap() + count.load(Ordering::Relaxed);
        println!("{value}");
    });
}
"#);
    let mut cargo = f.native_cargo();
    cargo.env_remove("CARGO_PROFILE_DEV_DEBUG");
    f.succeeds("build", cargo.args(["build", "--offline"]));
    let exe = f.root.join("target/debug/debug-sync");
    let run = f.succeeds("run", &mut Command::new(&exe));
    assert_eq!(run.stdout, b"22\n");
    let info = f.succeeds("dwarf", Command::new("readelf").arg("--debug-dump=info").arg(exe));
    let debug = String::from_utf8_lossy(&info.stdout);
    for name in ["AtomicU64", "Barrier", "Mutex", "Scope", "panicked"] {
        assert!(debug.contains(name), "missing {name}");
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE and LUSTR_TEST_OUTPUT"]
fn cargo_debug_test_units_keep_module_locations_and_rebuild_on_edits() {
    let f = Fixture::new("test-unit-edits");
    f.source("Cargo.toml", "[package]\nname=\"pair\"\nversion=\"0.1.0\"\nedition=\"2024\"\n[workspace]\n");
    f.source("src/lib.rs", r#"mod left;
mod right;
#[test]
fn combined() { assert_eq!(left::value() + right::value(), 42); }
"#);
    f.source("src/left.rs", "pub fn value() -> u32 { 20 }\n");
    f.source("src/right.rs", "pub fn value() -> u32 { 22 }\n");
    let run = |label: &str, passes: bool| {
        let result = f.invoke(label, f.native_cargo().env("CARGO_PROFILE_TEST_DEBUG", "2").args(["test", "--offline", "--lib"]));
        let stdout = String::from_utf8_lossy(&result.stdout);
        assert_eq!(result.status.success(), passes, "{stdout}\n{}", String::from_utf8_lossy(&result.stderr));
        assert!(stdout.contains(if passes { "1 passed; 0 failed" } else { "0 passed; 1 failed" }), "{stdout}");
        assert_eq!(f.engine(), "lust");
    };
    run("base", true);
    f.source("src/left.rs", "pub fn value() -> u32 { 19 }\n");
    run("changed", false);
    f.source("src/right.rs", "\n\npub fn value() -> u32 { 23 }\n");
    run("repaired", true);
    let artifacts = f.succeeds("artifacts", f.native_cargo().env("CARGO_PROFILE_TEST_DEBUG", "2")
        .args(["test", "--lib", "--no-run", "--offline", "--message-format=json"]));
    let exe = artifacts.stdout.split(|&byte| byte == b'\n').find_map(|line| {
        let record: serde_json::Value = serde_json::from_slice(line).ok()?;
        (record["reason"] == "compiler-artifact" && record["profile"]["test"] == true)
            .then(|| record["executable"].as_str().map(PathBuf::from)).flatten()
    }).expect("Cargo reported the repaired test executable");
    let out = f.succeeds("lines", Command::new("readelf").args(["--debug-dump=decodedline", "--wide"]).arg(exe));
    let lines = String::from_utf8_lossy(&out.stdout);
    for (name, number) in [("left.rs", "1"), ("right.rs", "3")] {
        assert!(lines.lines().any(|line| {
            let mut words = line.split_whitespace();
            words.next().is_some_and(|s| s.ends_with(name)) && words.next() == Some(number)
        }), "{name} line {number} missing from {lines}");
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE and LUSTR_TEST_OUTPUT"]
fn cargo_native_pure_countdown_steps_require_current_lower_bounds() {
    let f = Fixture::new("pure-countdown-steps");
    f.source("Cargo.toml", "[package]\nname=\"strides\"\nversion=\"0.1.0\"\nedition=\"2024\"\n[workspace]\n");
    let record = f.root.join("proofs.jsonl");
    let binary = f.root.join("target/debug/strides");
    let run = |label: &str, op: &str, valid: bool| {
        let out = f.invoke(&format!("{label}-{op}"), f.native_cargo()
            .env("LUST_DAEMON_IDLE", "120")
            .env("LUSTR_PROOF_PATH", &record)
            .env("CARGO_ENCODED_RUSTFLAGS", "--lustr-verify=pure")
            .args([op, "--offline"]));
        let errors = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(if valid { 0 } else { 101 }), "{label}-{op}: {errors}");
        if !valid {
            assert!(errors.contains("verification failed") && errors.contains("termination proof"),
                    "{label}-{op}: {errors}");
        }
    };
    let valid = r#"fn chunks(mut n: u8, step: u8) -> u8 {
    while n >= 7 {
        let _other = n.wrapping_sub(step);
        n -= 7;
    }
    n ^ step
}
fn split(mut x: u16, mut y: u32) {
    while 6 < x { x = x - 7; }
    while 12 <= y { y = y.wrapping_sub(9); }
}
fn branch(mut t: u32, yes: bool) -> u32 {
    while t >= 7 {
        if t == 9 { t -= 1; continue; }
        if yes { t -= 6; } else { t = t.wrapping_sub(5); }
        let _flag = if t > 0 { yes } else { false };
    }
    t
}
fn exact(mut z: u8) {
    while z == 255 { z -= 255; }
}
fn main() {
    let _small = chunks(6, 7);
    let _equal = chunks(7, 7);
    let _large = chunks(255, 7);
    split(0, 0);
    split(7, 12);
    split(255, 128);
    exact(255);
    let _left = branch(9, true);
    let _right = branch(29, false);
}
"#;
    f.source("src/main.rs", valid);
    for op in ["check", "build"] {
        run("valid", op, true);
    }
    f.succeeds("run", &mut Command::new(&binary));
    let original = std::fs::read(&binary).unwrap();
    let proofs = std::fs::read_to_string(&record).unwrap();
    assert_eq!(proofs.lines().count(), 2);
    // Same-width body edits must invalidate both the bound and the step.
    // Every call passes 7 for step, but the function must work for all inputs.
    for (label, invalid) in [
        ("branch-stall", valid.replace("t -= 6;", "t = t;")),
        ("branch-overshoot", valid.replace("t.wrapping_sub(5)", "t.wrapping_sub(8)")),
        ("branch-twice", valid.replace("t -= 6;", "t -= 6; t -= 1;")),
        ("branch-bypass", valid.replace("t -= 1; continue;", "continue;")),
        ("branch-post-join", valid.replace("let _flag =", "t -= 1; let _flag =")),
        ("branch-cycle", valid.replace("t -= 6;", "while yes {} t -= 6;")),
        ("weak", valid.replace("n >= 7", "n >= 6")),
        ("overshoot", valid.replace("n -= 7", "n -= 8")),
        ("zero", valid.replace("n -= 7", "n -= 0")),
        ("dynamic", valid.replace("n -= 7", "n -= step")),
        ("wrong-edge", valid.replace("n >= 7", "n <= 7")),
        ("strictness", valid.replace("6 < x", "6 <= x")),
        ("wrong-order", valid.replace("12 <= y", "12 >= y")),
        ("wrapping", valid.replace("wrapping_sub(9)", "wrapping_sub(13)")),
        ("nonzero", valid.replace("n >= 7", "n != 0")),
        ("not-exact", valid.replace("z == 255", "z != 255")),
        ("stale", valid.replace("n >= 7", "{ let ready = n >= 7; n = 0; ready }")),
        ("reset", valid.replace("n -= 7", "n -= 7; n = 7")),
        ("bypass", valid.replace("n -= 7", "if n == 7 { continue; } n -= 7")),
        ("extra", valid.replace("n -= 7", "let _v = n - 8; n -= 7")),
    ] {
        f.source("src/main.rs", &invalid);
        for op in ["check", "build"] {
            run(label, op, false);
            assert_eq!(std::fs::read(&binary).unwrap(), original);
            assert_eq!(std::fs::read_to_string(&record).unwrap(), proofs);
        }
    }
    let repaired = valid.replace("n >= 7", "n > 7").replace("n -= 7", "n -= 8");
    f.source("src/main.rs", &repaired);
    for op in ["check", "build"] {
        run("repair", op, true);
    }
    f.succeeds("run-repaired", &mut Command::new(binary));
    let rows = std::fs::read_to_string(record).unwrap().lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap()).collect::<Vec<_>>();
    assert_eq!(rows.len(), 4);
    assert_eq!(rows[0]["root_source_sha256"], rows[1]["root_source_sha256"]);
    assert_eq!(rows[2]["root_source_sha256"], rows[3]["root_source_sha256"]);
    assert_ne!(rows[0]["root_source_sha256"], rows[2]["root_source_sha256"]);
    let trace = std::fs::read_to_string(f.root.join("trace.jsonl")).unwrap();
    assert!(!trace.is_empty() && !trace.contains("rust-complement") && !trace.contains("pinned-rust"));
}
#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE and LUSTR_TEST_OUTPUT"]
fn cargo_native_async_resumes_sequential_children_and_drops_live_locals() {
    let f = Fixture::new("async-sequential");
    f.source("Cargo.toml", "[package]\nname=\"frames\"\nversion=\"0.1.0\"\nedition=\"2024\"\n[workspace]\n");
    let binary = f.root.join("target/debug/frames");
    let run = |label: &str, source: &str, expected: Option<&str>| {
        f.source("src/main.rs", source);
        let prior = std::fs::read(&binary).ok();
        for operation in ["check", "build"] {
            let out = f.invoke(&format!("{label}-{operation}"), f.native_cargo()
                .env("LUST_DAEMON_IDLE", "120")
                .args([operation, "--offline"]));
            let errors = String::from_utf8_lossy(&out.stderr);
            assert_eq!(out.status.code(), Some(if expected.is_some() { 0 } else { 101 }), "{label}-{operation}: {errors}");
            if expected.is_none() {
                assert!(errors.contains("error") && !errors.contains("panicked at"), "{errors}");
                assert_eq!(prior, std::fs::read(&binary).ok());
            }
        }
        if let Some(output) = expected {
            let exec = f.succeeds(&format!("{label}-run"), &mut Command::new(&binary));
            assert_eq!(String::from_utf8(exec.stdout).unwrap(), output);
        }
    };
    let source = r#"use std::{future::{poll_fn, Future}, task::{Context, Poll, Waker}};
struct Guard { n: u32 }
impl Drop for Guard {
    fn drop(&mut self) { println!("drop {}", self.n); }
}
fn step(n: u32) -> impl Future<Output = u32> {
    let mut waiting = true;
    poll_fn(move |cx| {
        if waiting {
            waiting = false;
            println!("wait {n}");
            cx.waker().wake_by_ref();
            Poll::Pending
        } else {
            println!("resume {n}");
            Poll::Ready(n + 1)
        }
    })
}
async fn collect(n: u32) -> u32 {
    println!("start");
    let a: u32 = step(n).await;
    let guard = Guard { n: a };
    let _unused = Guard { n: a + 1 };
    let b: u32 = step(a).await;
    println!("finish");
    guard.n + b + 1
}
fn main() {
    let mut cx = Context::from_waker(Waker::noop());
    let mut f = Box::pin(collect(19));
    println!("created");
    assert!(f.as_mut().poll(&mut cx).is_pending());
    assert!(f.as_mut().poll(&mut cx).is_pending());
    let Poll::Ready(v) = f.as_mut().poll(&mut cx) else { panic!() };
    println!("{v}");
    let mut p = Box::pin(collect(6));
    assert!(p.as_mut().poll(&mut cx).is_pending());
    assert!(p.as_mut().poll(&mut cx).is_pending());
    println!("cancel");
    drop(p);
    println!("end");
}
"#;
    let expected = concat!(
        "created\nstart\nwait 19\nresume 19\nwait 20\nresume 20\nfinish\ndrop 21\ndrop 20\n42\n",
        "start\nwait 6\nresume 6\nwait 7\ncancel\ndrop 8\ndrop 7\nend\n",
    );
    run("resumed", source, Some(expected));
    // Wrapping poll_fn in an async function adds another Future selection
    // while the nested closure output is still being inferred.
    let nested = source
        .replace("fn step(n: u32) -> impl Future<Output = u32>", "async fn step(n: u32) -> u32")
        .replace("    })\n}", "    }).await\n}");
    assert!(nested.contains("}).await"));
    run("nested", &nested, Some(expected));
    run("wrong-closure-output", &nested.replace("Poll::Ready(n + 1)", "Poll::Ready(false)"), None);
    run("nested-repair", &nested, Some(expected));
    run("wrong-second-output", &source.replace("let b: u32", "let b: bool"), None);
    run("second-not-future", &source.replace("step(a).await", "42u32.await"), None);
    run("use-after-move", &source.replace("guard.n + b", "drop(guard); guard.n + b"), None);
    let repaired = source.replace("guard.n + b + 1", "guard.n + b + 2");
    run("repaired", &repaired, Some(&expected.replace("42", "43")));
    let transfer = r#"use std::{future::{pending,Future}, task::{Context,Waker}};
struct Guard { n: u32 }
impl Drop for Guard { fn drop(&mut self) { println!("drop {}", self.n); } }
async fn produce(n: u32) -> Guard { println!("produce {n}"); Guard { n } }
async fn stall(g: Guard) -> u32 {
    pending::<()>().await;
    g.n
}
async fn run(n: u32) -> u32 {
    let first = produce(n).await;
    let second = produce(n + 1).await;
    let third = stall(second).await;
    first.n + third
}
fn main() {
    let mut cx = Context::from_waker(Waker::noop());
    let mut f = Box::pin(run(6));
    assert!(f.as_mut().poll(&mut cx).is_pending());
    assert!(f.as_mut().poll(&mut cx).is_pending());
    println!("cancel");
    drop(f);
}
"#;
    run("move-into-child", transfer, Some("produce 6\nproduce 7\ncancel\ndrop 7\ndrop 6\n"));
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE and LUSTR_TEST_OUTPUT"]
fn cargo_native_inherent_methods_keep_owner_and_move_receiver() {
    let f = Fixture::new("method-imports");
    f.source("Cargo.toml", "[package]\nname=\"reader\"\nversion=\"0.1.0\"\nedition=\"2024\"\n[dependencies]\nmodel={package=\"values\",path=\"values\"}\n");
    f.source("values/Cargo.toml", "[package]\nname=\"values\"\nversion=\"0.1.0\"\nedition=\"2024\"\n");
    let provider = r#"#![no_std]
pub struct Other { pub value: u32 }
pub struct Meter { pub value: u32 }
impl Meter {
    pub fn add(self, x: u32) -> u32 { self.value.wrapping_add(x) }
    pub fn low(self) -> bool { self.value < 10 }
}
"#;
    let consumer = r#"use model::{Meter, Other};
fn main() {
    let x = Meter { value: 39 };
    let y = Other { value: 3 };
    let answer = x.add(y.value);
    let low = Meter { value: answer }.low();
    println!("{answer} {low}");
}
"#;
    f.source("values/src/lib.rs", provider);
    f.source("src/main.rs", consumer);
    let native = || {
        let mut c = f.native_cargo();
        c.env_remove("CARGO_PROFILE_DEV_DEBUG").env("LUST_DAEMON_IDLE", "120");
        c
    };
    f.succeeds("check", native().args(["check", "--offline"]));
    let run = ["run", "--offline", "--quiet"];
    assert_eq!(f.succeeds("run", native().args(run)).stdout, b"42 false\n");
    let bin = f.root.join("target/debug/reader");
    let before = std::fs::read(&bin).unwrap();
    for (label, invalid) in [
        ("other", consumer.replace("x.add(y.value)", "y.add(x.value)")),
        ("move", consumer.replace("let low = Meter { value: answer }.low()", "let low = x.low()")),
        ("argument", consumer.replace("x.add(y.value)", "x.add(true)")),
        ("arity", consumer.replace("x.add(y.value)", "x.add()")),
        ("private-root", consumer.replace("x.add(y.value)", "model::add(x, y.value)")),
    ] {
        f.source("src/main.rs", &invalid);
        let result = f.invoke(label, native().args(["build", "--offline"]));
        let errors = String::from_utf8_lossy(&result.stderr);
        assert_eq!(result.status.code(), Some(101), "{label}: {errors}");
        assert!(!errors.contains("panicked at") && !errors.contains("integration is incomplete"), "{errors}");
        assert_eq!(std::fs::read(&bin).unwrap(), before);
    }
    f.source("src/main.rs", consumer);
    f.source("values/src/lib.rs", &provider.replace("wrapping_add", "wrapping_sub"));
    assert_eq!(f.succeeds("relink", native().args(run)).stdout, b"36 false\n");
    f.source("values/src/lib.rs", &provider.replace("fn add", "fn sum"));
    let failed = f.invoke("rename", native().args(["build", "--offline"]));
    assert_eq!(failed.status.code(), Some(101));
    f.source("src/main.rs", &consumer.replace("x.add", "x.sum"));
    assert_eq!(f.succeeds("repaired", native().args(run)).stdout, b"42 false\n");
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE and LUSTR_TEST_OUTPUT"]
fn cargo_native_generic_records_substitute_across_crates_and_edits() {
    let f = Fixture::new("generic-records");
    f.source("Cargo.toml", "[package]\nname=\"view\"\nversion=\"0.1.0\"\nedition=\"2024\"\n[dependencies]\nproducts={path=\"products\"}\n");
    f.source("products/Cargo.toml", "[package]\nname=\"products\"\nversion=\"0.1.0\"\nedition=\"2024\"\n");
    let provider = "pub struct Pair<A, B> { pub left: A, pub ok: bool, pub right: B }\npub struct Holder<T> { pub inner: T }\n";
    let main = r#"use products::{Pair, Holder};
fn main() {
    let x: Pair<u32, bool> = Pair { left: 21, ok: true, right: false };
    let y = Holder { inner: x };
    println!("{} {}", y.inner.left + 21, y.inner.right);
}
"#;
    let native = || {
        let mut c = f.native_cargo();
        c.env_remove("CARGO_PROFILE_DEV_DEBUG").env("LUST_DAEMON_IDLE", "120");
        c
    };
    f.source("products/src/lib.rs", provider);
    f.source("src/main.rs", main);
    let run = ["run", "--offline", "--quiet"];
    f.succeeds("check", native().args(["check", "--offline"]));
    assert_eq!(f.succeeds("prime", native().args(run)).stdout, b"42 false\n");
    let bin = f.root.join("target/debug/view");
    let before = std::fs::read(&bin).unwrap();
    for (label, src, app) in [
        ("field", provider.to_string(), main.replace("right: false", "right: 12")),
        ("moved", provider.to_string(), main.replace("y.inner.left", "x.left")),
        ("swap", provider.replace("left: A", "left: B").replace("right: B", "right: A"), main.to_string()),
    ] {
        f.source("products/src/lib.rs", &src);
        f.source("src/main.rs", &app);
        for op in ["check", "build"] {
            let failed = f.invoke(&format!("{label}-{op}"), native().args([op, "--offline"]));
            let errors = String::from_utf8_lossy(&failed.stderr);
            assert_eq!(failed.status.code(), Some(101), "{label}: {errors}");
            assert!(!errors.contains("panicked at") && !errors.contains("integration is incomplete"), "{errors}");
            assert_eq!(std::fs::read(&bin).unwrap(), before);
        }
    }
    f.source("src/main.rs", &main.replace("Pair<u32, bool>", "Pair<bool, u32>"));
    assert_eq!(f.succeeds("repair", native().args(run)).stdout, b"42 false\n");
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE and LUSTR_TEST_OUTPUT"]
fn cargo_native_async_captures_imported_method_receiver_between_polls() {
    let f = Fixture::new("async-method");
    f.source("Cargo.toml", "[package]\nname=\"replies\"\nversion=\"0.1.0\"\nedition=\"2024\"\n[workspace]\n");
    let provider = r#"#![no_std]
pub struct Message<T> { pub body: T }
pub struct Counter { pub value: u32 }
impl Counter {
    pub fn advance(self, delta: u32) -> u32 { self.value.wrapping_add(delta) }
}
"#;
    f.source("src/lib.rs", provider);
    f.source("src/main.rs", r#"use std::{future::{poll_fn, Future}, task::{Context, Poll, Waker}};
fn delay(n: u32) -> impl Future<Output = u32> {
    let mut waiting = true;
    poll_fn(move |cx| {
        if waiting {
            waiting = false;
            cx.waker().wake_by_ref();
            Poll::Pending
        } else {
            Poll::Ready(n)
        }
    })
}
async fn read() -> u32 {
    let first: u32 = delay(40).await;
    let message: replies::Message<replies::Counter> =
        replies::Message { body: replies::Counter { value: first } };
    let delta: u32 = delay(2).await;
    message.body.advance(delta)
}
fn main() {
    let mut future = Box::pin(read());
    let mut cx = Context::from_waker(Waker::noop());
    assert!(future.as_mut().poll(&mut cx).is_pending());
    assert!(future.as_mut().poll(&mut cx).is_pending());
    let Poll::Ready(value) = future.as_mut().poll(&mut cx) else { unreachable!() };
    println!("{value}");
}
"#);
    let run = |label: &str| {
        f.succeeds(label, f.native_cargo().env_remove("CARGO_PROFILE_DEV_DEBUG")
            .args(["run", "--offline", "--quiet"])).stdout
    };
    assert_eq!(run("add"), b"42\n");
    f.source("src/lib.rs", &provider.replace("wrapping_add", "wrapping_sub"));
    assert_eq!(run("subtract"), b"38\n");
}

impl Fixture {
    fn compare_library_readers(&self, label: &str, provider: &str, alias: &str,
                               main: &Path, binary: &Path, expected: &[u8]) {
        let sdk = std::env::var_os("LUSTR_TEST_ORACLE").expect("independent SDK");
        let native = || {
            let mut command = self.native_cargo();
            command.env("LUST_DAEMON_IDLE", "120");
            command
        };
        for op in ["check", "build"] {
            let output = self.succeeds(&format!("{label}-{op}"), native().args([op, "--offline", "--message-format=json"]));
            let ext = if op == "check" { ".rmeta" } else { ".rlib" };
            let artifact = output.stdout.split(|&byte| byte == b'\n').find_map(|line| {
                let item: serde_json::Value = serde_json::from_slice(line).ok()?;
                if item["reason"] != "compiler-artifact" || item["target"]["name"] != provider { return None; }
                item["filenames"].as_array()?.iter().filter_map(|p| p.as_str()).find(|p| p.ends_with(ext)).map(PathBuf::from)
            }).expect("provider output");
            let exe = self.root.join("sdk-reader");
            let mut link = Command::new(&sdk);
            link.current_dir(&self.root).env_remove("LD_LIBRARY_PATH").arg("--edition=2024")
                .arg("--extern").arg(format!("{alias}={}", artifact.display())).arg(main);
            if op == "check" {
                link.arg("--emit=metadata").arg("-o").arg(exe.with_extension("rmeta"));
            } else {
                if artifact.with_extension("rmeta").exists() {
                    link.arg("--extern").arg(format!("{alias}={}", artifact.with_extension("rmeta").display()));
                }
                link.arg("-o").arg(&exe);
            }
            self.succeeds(&format!("{label}-sdk-{op}"), &mut link);
            if op == "build" {
                assert_eq!(self.succeeds(&format!("{label}-run"), &mut Command::new(binary)).stdout, expected);
                assert_eq!(self.succeeds(&format!("{label}-sdk-run"), &mut Command::new(&exe)).stdout, expected);
            }
        }
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn cargo_native_multiple_inherent_impls_keep_method_identity_after_reordering() {
    let f = Fixture::new("method-owners");
    f.source("Cargo.toml", "[package]\nname=\"reader\"\nversion=\"0.1.0\"\nedition=\"2024\"\n[dependencies]\nmodel={package=\"values\",path=\"values\"}\n");
    f.source("values/Cargo.toml", "[package]\nname=\"values\"\nversion=\"0.1.0\"\nedition=\"2024\"\n");
    let types = "#![no_std]\npub struct Other { pub x: u32 }\npub struct Meter { pub x: u32 }\n";
    let add = "impl Meter { pub fn add(self, n: u32) -> u32 { self.x.wrapping_add(n) } }\n";
    let sub = "impl Other { pub fn add(self, n: u32) -> u32 { self.x.wrapping_sub(n) } }\n";
    let low = "impl Meter { pub fn low(self) -> bool { self.x < 10 } }\n";
    let consumer = r#"use model::{Meter, Other};
fn main() {
    let a = Meter { x: 39 }.add(3);
    let b = Other { x: 39 }.add(3);
    let c = Meter { x: 3 }.low();
    println!("{a} {b} {c}");
}
"#;
    let main = f.source("src/main.rs", consumer);
    let native = || {
        let mut command = f.native_cargo();
        command.env("LUST_DAEMON_IDLE", "120");
        command
    };
    let binary = f.root.join("target/debug/reader");
    let compare = |label: &str, provider: &str, expected: &[u8]| {
        f.source("values/src/lib.rs", provider);
        f.compare_library_readers(label, "values", "model", &main, &binary, expected);
    };
    compare("initial", &format!("{types}{add}{sub}{low}"), b"42 36 true\n");
    compare("reordered", &format!("{types}{low}{add}{sub}"), b"42 36 true\n");
    let previous = std::fs::read(&binary).unwrap();
    for (label, code) in [
        ("duplicate", format!("{types}{low}{add}{sub}{add}")),
        ("wrong-owner", format!("{types}{add}{sub}{}", low.replace("Meter", "Other"))),
    ] {
        f.source("values/src/lib.rs", &code);
        let result = f.invoke(label, native().args(["build", "--offline"]));
        assert_eq!(result.status.code(), Some(101));
        assert!(!String::from_utf8_lossy(&result.stderr).contains("panicked at"));
        assert_eq!(std::fs::read(&binary).unwrap(), previous);
    }
    let changed = sub.replace("wrapping_sub", "wrapping_mul");
    compare("repair", &format!("{types}{changed}{add}{low}"), b"42 117 true\n");
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn cargo_native_nested_records_preserve_applied_types_and_forward_references() {
    let f = Fixture::new("nested-records");
    f.source("Cargo.toml", r#"[package]
name="app"
version="0.1.0"
edition="2024"
[dependencies]
bank={path="provider",package="provider"}
"#);
    f.source("provider/Cargo.toml", r#"[package]
name="provider"
version="0.1.0"
edition="2024"
"#);
    let types = r#"#![no_std]
pub struct Batch<T> { pub quota: Entry<Tag, Bucket<T>>, pub fee: Count }
pub struct Count { pub n: u32 }
pub struct Bucket<X> { pub quantity: (X, Tag, ()) }
pub struct Tag { pub ok: bool }
pub struct Entry<K, V> { pub key: K, pub value: V }
pub struct Twin { pub n: u32 }
"#;
    let main = f.source("src/main.rs", r#"use bank::{Batch, Entry, Bucket, Count, Tag};
fn main() {
    let b: Batch<u32> = Batch {
        quota: Entry { key: Tag { ok: true }, value: Bucket { quantity: (39, Tag { ok: true }, ()) } },
        fee: Count { n: 3 },
    };
    if b.quota.key.ok { println!("{}", b.quota.value.quantity.0 + b.fee.n); }
}
"#);
    let binary = f.root.join("target/debug/app");
    let publish = |label: &str, provider: &str| {
        f.source("provider/src/lib.rs", provider);
        f.compare_library_readers(label, "provider", "bank", &main, &binary, b"42\n");
    };
    publish("initial", types);
    let previous = std::fs::read(&binary).unwrap();
    for (label, code) in [
        ("same-shape", types.replace("fee: Count", "fee: Twin")),
        ("wrong-argument", types.replace("Entry<Tag, Bucket<T>>", "Entry<Count, Bucket<T>>")),
        ("tuple-order", types.replace("(X, Tag, ())", "(Tag, X, ())")),
        ("cycle", types.replace("fee: Count", "fee: Batch<T>")),
        ("absent-argument", types.replace("Entry<Tag, Bucket<T>>", "Entry<Bucket<T>>")),
    ] {
        f.source("provider/src/lib.rs", &code);
        let sdk = std::env::var_os("LUSTR_TEST_ORACLE").expect("independent SDK");
        let rejected = f.invoke(&format!("{label}-oracle"), Command::new(f.package.join("bin/cargo"))
            .current_dir(&f.root).env("RUSTC", sdk).env_remove("LD_LIBRARY_PATH")
            .env("CARGO_TARGET_DIR", f.root.join("sdk-target"))
            .args(["check", "--offline"]));
        let diagnostic = match label {
            "cycle" => "E0072",
            "absent-argument" => "E0107",
            _ => "E0308",
        };
        assert_eq!(rejected.status.code(), Some(101));
        assert!(String::from_utf8_lossy(&rejected.stderr).contains(diagnostic), "{label}: {rejected:?}");
        for op in ["check", "build"] {
            let out = f.invoke(&format!("{label}-{op}"),
                f.native_cargo().env("LUST_DAEMON_IDLE", "120").args([op, "--offline"]));
            let err = String::from_utf8_lossy(&out.stderr);
            assert_eq!(out.status.code(), Some(101), "{label}-{op}: {err}");
            let expected = if label == "cycle" { "L0117" } else { "L0110" };
            assert!(err.contains(expected), "{label}-{op}: {err}");
            assert!(!err.contains("panicked at") && !err.contains("stack overflow"), "{err}");
            assert_eq!(std::fs::read(&binary).unwrap(), previous);
        }
    }
    let mut lines: Vec<_> = types.lines().collect();
    lines[1..].reverse();
    publish("reordered", &(lines.join("\n") + "\n"));
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE and LUSTR_TEST_OUTPUT"]
fn cargo_native_pure_increasing_loops_require_space_for_every_step() {
    let f = Fixture::new("pure-increasing");
    f.source("Cargo.toml", "[package]\nname=\"ascending\"\nversion=\"0.1.0\"\nedition=\"2024\"\n[workspace]\n");
    let record = f.root.join("proofs.jsonl");
    let binary = f.root.join("target/debug/ascending");
    let run = |label: &str, source: &str, valid: bool| {
        f.source("src/main.rs", source);
        let prior = std::fs::read(&binary).ok();
        let proofs = std::fs::read(&record).ok();
        for op in ["check", "build"] {
            let out = f.invoke(&format!("{label}-{op}"), f.native_cargo()
                .env("LUST_DAEMON_IDLE", "120")
                .env("LUSTR_PROOF_PATH", &record)
                .env("CARGO_ENCODED_RUSTFLAGS", "--lustr-verify=pure")
                .args([op, "--offline"]));
            let errors = String::from_utf8_lossy(&out.stderr);
            assert_eq!(out.status.code(), Some(if valid { 0 } else { 101 }), "{label}-{op}: {errors}");
            if !valid {
                assert!(errors.contains("verification failed") && errors.contains("termination proof"),
                        "{label}-{op}: {errors}");
                assert_eq!(std::fs::read(&binary).ok(), prior);
                assert_eq!(std::fs::read(&record).ok(), proofs);
            }
        }
        if valid {
            f.succeeds(&format!("{label}-run"), &mut Command::new(&binary));
        }
    };
    let valid = r#"fn grow(mut i: u8, step: u8) -> u8 {
    while i < 250 {
        let _other = i.wrapping_add(step);
        i += 6;
    }
    i
}
fn branch(mut j: u8, fast: bool) -> u8 {
    while 249 >= j {
        if j == 246 { j += 1; continue; }
        if fast { j += 6; } else { j = j.wrapping_add(5); }
    }
    j
}
fn edges(mut n: u8, mut wide: u16) {
    while n == 0 { n += 255; }
    while n != 255 { n += 1; }
    while wide < 65535 { wide = wide + 1; }
    while wide > 0 { wide -= 1; }
}
fn main() {
    let _below = grow(249, 6);
    let _equal = grow(250, 6);
    let _above = grow(255, 6);
    let _fast = branch(249, true);
    let _slow = branch(246, false);
    edges(0, 65534);
    edges(254, 65535);
}
"#;
    run("valid", valid, true);
    // The same-width edits change the proof even with unchanged call sites.
    for (label, invalid) in [
        ("strictness", valid.replace("i < 250", "i <= 250")),
        ("width", valid.replace("i < 250", "i < 251")),
        ("overshoot", valid.replace("i += 6", "i += 7")),
        ("stall", valid.replace("i += 6", "i += 0")),
        ("dynamic", valid.replace("i += 6", "i += step")),
        ("reverse", valid.replace("249 >= j", "249 <= j")),
        ("wrapping", valid.replace("j.wrapping_add(5)", "j.wrapping_add(7)")),
        ("wrong-direction", valid.replace("j.wrapping_add(5)", "j.wrapping_sub(5)")),
        ("mixed", valid.replace("j += 6", "j -= 6")),
        ("skip", valid.replace("j += 1; continue;", "continue;")),
        ("twice", valid.replace("j += 6", "j += 6; j += 1")),
        ("stale", valid.replace("i < 250", "{ let go = i < 250; i = 255; go }")),
        ("reset", valid.replace("i += 6", "i += 6; i = 0")),
        ("unrelated", valid.replace("i += 6", "let _extra = i + 7; i += 6")),
        ("outside", valid.replace("    i\n}", "    i + 1\n}")),
        ("not-maximum", valid.replace("n != 255", "n != 254")),
        ("wide", valid.replace("wide + 1", "wide + 2")),
        ("oscillation", String::from("fn bounce(mut i: u8) { loop { if i < 8 { i = i.wrapping_add(1); } else { i = i.wrapping_sub(1); } } } fn main() { bounce(7); }")),
    ] {
        assert_ne!(invalid, valid, "{label}");
        run(label, &invalid, false);
    }
    run("repair", &valid.replace("i < 250", "i < 249").replace("i += 6", "i += 7"), true);
    let rows = std::fs::read_to_string(record).unwrap().lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap()).collect::<Vec<_>>();
    assert_eq!(rows.len(), 4);
    assert_eq!(rows[0]["root_source_sha256"], rows[1]["root_source_sha256"]);
    assert_eq!(rows[2]["root_source_sha256"], rows[3]["root_source_sha256"]);
    assert_ne!(rows[0]["root_source_sha256"], rows[2]["root_source_sha256"]);
    let trace = std::fs::read_to_string(f.root.join("trace.jsonl")).unwrap();
    assert!(!trace.is_empty() && !trace.contains("rust-complement") && !trace.contains("pinned-rust"));
}

#[cfg(unix)]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE and LUSTR_TEST_OUTPUT on a Unix socket host"]
fn native_startup_preserves_cleanup_and_retained_graph_checks() {
    use std::os::unix::fs::symlink;

    for cargo in [false, true] {
        let f = Fixture::new(if cargo { "startup-cargo" } else { "startup-direct" });
        f.source("Cargo.toml", "[package]\nname=\"startup\"\nversion=\"0.1.0\"\nedition=\"2024\"\n");
        let tmp = f.root.join("tmp");
        let dead = f.source("tmp/lust-daemon-4000000001/unit.o", "stale");
        let live = f.source(&format!("tmp/lust-daemon-{}/unit.o", std::process::id()), "live");
        let opaque = opaque_temp_entry::create(&tmp).unwrap();
        let other = opaque.path;
        eprintln!("opaque cleanup fixture name stored on disk: {}", opaque.opaque_name_on_disk);
        let link = tmp.join("lust-4000000003");
        symlink(&live, &link).unwrap();

        let check = |label: &str, value: &str| {
            f.source("src/main.rs", &format!("fn main() {{ let x: i32 = {value}; println!(\"{{}}\", x); }}\n"));
            let mut c = if cargo { f.native_cargo() } else { f.command("lustr") };
            c.env("TMPDIR", &tmp).env("LUST_DAEMON_IDLE", "10").env("LUSTR_DENY_RUST_DRIVER", "1").arg("check");
            c.arg(if cargo { "--offline" } else { "src/main.rs" });
            let result = f.invoke(label, &mut c);
            assert_eq!(f.entry(), "daemon");
            if value == "true" {
                assert_eq!(result.status.code(), Some(if cargo { 101 } else { 1 }));
                assert!(String::from_utf8_lossy(&result.stderr).contains("bool"));
                assert_eq!(f.engine(), "lust-failed");
            } else {
                assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
                assert_eq!(f.engine(), "lust");
            }
        };
        check("first", "1");
        assert!(!dead.parent().unwrap().exists());
        assert!(live.is_file() && link.is_symlink() && other.is_file());
        let pid = std::fs::read(f.root.join("daemon.sock.lock")).unwrap();
        check("edit", "22");
        f.source(".lust.toml", "# new graph input\n");
        check("added", "333");
        check("invalid", "true");
        std::fs::remove_file(f.root.join(".lust.toml")).unwrap();
        check("repaired", "44444");
        assert_eq!(std::fs::read(f.root.join("daemon.sock.lock")).unwrap(), pid);
        let log = std::fs::read_to_string(f.root.join("native-cache/daemon.log")).unwrap();
        assert_eq!(log.matches("new session for crate").count(), 1, "{log}");
        assert_eq!(log.matches("graph or build script changed").count(), if cargo { 2 } else { 0 }, "{log}");
        assert_eq!(std::fs::read_to_string(f.root.join("trace.jsonl")).unwrap().lines().count(), 5);
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE and LUSTR_TEST_OUTPUT"]
fn cargo_native_async_resumes_only_the_selected_child() {
    let f = Fixture::new("async-choice");
    f.source("Cargo.toml", "[package]\nname=\"choice\"\nversion=\"0.1.0\"\nedition=\"2024\"\n[workspace]\n");
    let binary = f.root.join("target/debug/choice");
    let source = r#"use std::{future::{poll_fn, Future}, task::{Context, Poll, Waker}};
struct Guard { id: u32 }
impl Drop for Guard { fn drop(&mut self) { println!("drop {}", self.id); } }
fn select(flag: bool) -> bool {
    println!("select {flag}");
    flag
}
fn step(n: u32, guard: Guard) -> impl Future<Output = u32> {
    println!("make {n}");
    let mut waiting = true;
    poll_fn(move |cx| {
        let _ = &guard;
        if waiting {
            waiting = false;
            cx.waker().wake_by_ref();
            Poll::Pending
        } else {
            println!("resume {n}");
            Poll::Ready(n + 1)
        }
    })
}
async fn choose(flag: bool, n: u32) -> u32 {
    let _parent = Guard { id: 1 };
    let child = Guard { id: 2 };
    let value: u32 = if select(flag) { step(n, child).await } else { step(n + 10, child).await };
    println!("join {value}");
    let last = Guard { id: 3 };
    step(value, last).await
}
fn main() {
    let mut cx = Context::from_waker(Waker::noop());
    let mut f = Box::pin(choose(true, 40));
    println!("created");
    assert!(f.as_mut().poll(&mut cx).is_pending());
    assert!(f.as_mut().poll(&mut cx).is_pending());
    let Poll::Ready(a) = f.as_mut().poll(&mut cx) else { panic!() };
    println!("{a}");
    let mut g = Box::pin(choose(false, 20));
    assert!(g.as_mut().poll(&mut cx).is_pending());
    assert!(g.as_mut().poll(&mut cx).is_pending());
    let Poll::Ready(b) = g.as_mut().poll(&mut cx) else { panic!() };
    println!("{b}");
    let mut p = Box::pin(choose(false, 6));
    assert!(p.as_mut().poll(&mut cx).is_pending());
    println!("cancel");
    drop(p);
    println!("end");
}
"#;
    let expected = concat!(
        "created\nselect true\nmake 40\nresume 40\ndrop 2\njoin 41\nmake 41\nresume 41\ndrop 3\ndrop 1\n42\n",
        "select false\nmake 30\nresume 30\ndrop 2\njoin 31\nmake 31\nresume 31\ndrop 3\ndrop 1\n32\n",
        "select false\nmake 16\ncancel\ndrop 2\ndrop 1\nend\n",
    );
    let run = |label: &str, text: &str, result: Result<&str, &str>| {
        f.source("src/main.rs", text);
        let prior = std::fs::read(&binary).ok();
        for op in ["check", "build"] {
            let out = f.invoke(&format!("{label}-{op}"), f.native_cargo()
                .env("LUST_DAEMON_IDLE", "120")
                .args([op, "--offline"]));
            let errors = String::from_utf8_lossy(&out.stderr);
            assert_eq!(out.status.code(), Some(if result.is_ok() { 0 } else { 101 }), "{label}-{op}: {errors}");
            if let Err(diagnostic) = result {
                assert!(errors.contains(diagnostic) && !errors.contains("panicked at"), "{label}-{op}: {errors}");
                assert_eq!(prior, std::fs::read(&binary).ok());
            }
        }
        if let Ok(output) = result {
            let exec = f.succeeds(&format!("{label}-run"), &mut Command::new(&binary));
            assert_eq!(exec.stdout, output.as_bytes());
        }
    };
    run("both-arms", source, Ok(expected));
    let outside = source.replace(
        "if select(flag) { step(n, child).await } else { step(n + 10, child).await }",
        "(if select(flag) { step(n, child) } else { step(n + 10, child) }).await",
    );
    run("outside", &outside, Ok(expected));
    run("moved", &source.replace("let last =", "drop(child); let last ="), Err("L0301"));
    run("wrong-output", &source.replace("let value: u32", "let value: bool"), Err("L0110"));
    let edited = source.replace("n + 10", "n + 11");
    let changed = concat!(
        "created\nselect true\nmake 40\nresume 40\ndrop 2\njoin 41\nmake 41\nresume 41\ndrop 3\ndrop 1\n42\n",
        "select false\nmake 31\nresume 31\ndrop 2\njoin 32\nmake 32\nresume 32\ndrop 3\ndrop 1\n33\n",
        "select false\nmake 17\ncancel\ndrop 2\ndrop 1\nend\n",
    );
    run("edited", &edited, Ok(changed));
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE and LUSTR_TEST_OUTPUT"]
fn cargo_native_pure_debits_require_the_same_balance_and_charge_on_every_path() {
    let f = Fixture::new("pure-debits");
    f.source("Cargo.toml", "[package]\nname=\"ledger\"\nversion=\"0.1.0\"\nedition=\"2024\"\n[workspace]\n");
    let record = f.root.join("proofs.jsonl");
    let binary = f.root.join("target/debug/ledger");
    let run = |label: &str, operation: &str, valid: bool| {
        let source = format!(r#"fn debit(balance: u32, charge: u32, other: u32) -> u32 {{
    {operation}
}}
fn main() {{ let _remaining = debit(42, 1, 0); }}
"#);
        f.source("src/main.rs", &source);
        let previous = std::fs::read(&binary).ok();
        let proofs = std::fs::read(&record).ok();
        for op in ["check", "build"] {
            let out = f.invoke(&format!("{label}-{op}"), f.native_cargo()
                .env("LUST_DAEMON_IDLE", "120")
                .env("LUSTR_PROOF_PATH", &record)
                .env("CARGO_ENCODED_RUSTFLAGS", "--lustr-verify=pure")
                .args([op, "--offline"]));
            let errors = String::from_utf8_lossy(&out.stderr);
            assert_eq!(out.status.code(), Some(if valid { 0 } else { 101 }), "{label}-{op}: {errors}");
            if !valid {
                assert!(errors.contains("verification failed") && errors.contains("sufficient balance"), "{errors}");
                assert_eq!(std::fs::read(&binary).ok(), previous);
                assert_eq!(std::fs::read(&record).ok(), proofs);
            }
        }
        if valid {
            f.succeeds(&format!("{label}-run"), &mut Command::new(&binary));
        }
    };
    run("prime", "if balance >= charge { balance - charge } else { balance }", true);
    for (label, operation) in [
        ("unconditional", "balance - charge"),
        ("inverted", "if charge > balance { balance - charge } else { 0 }"),
        ("different", "if balance >= other { balance - charge } else { 0 }"),
        ("reversed", "if balance >= charge { charge - balance } else { 0 }"),
        ("too-late", "let n = balance - charge; if balance >= charge { n } else { 0 }"),
        ("bypass", "if other == 0 || charge <= balance { balance - charge } else { 0 }"),
        ("one-bad-use", "if charge <= balance { balance - charge } else { balance - charge }"),
        ("second-charge", "if balance >= charge { let n = balance - charge; n - charge } else { 0 }"),
        ("changed", "let mut n = balance; if n >= charge { n = other; n - charge } else { 0 }"),
    ] {
        run(label, operation, false);
    }
    run("repair", "if charge > balance { return balance; } balance - charge", true);
    run("equal", "if charge != balance { 0 } else { balance - charge }", true);
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn cargo_native_verified_wide_arithmetic_links_without_panic_helpers() {
    let f = Fixture::new("verified-wide");
    let source = r#"#![no_std]
pub fn debit(balance: u64, charge: u64) -> u64 {
    if balance >= charge { balance - charge } else { balance }
}
pub fn ratio(n: i32, d: i32) -> i32 { if d > 0 { n / d } else { 0 } }
pub fn remainder(n: i64, d: i64) -> i64 { if d > 0 { n % d } else { 0 } }
pub fn share(d: u32) -> u32 { if d != 0 { 4294967295 / d } else { 0 } }
"#;
    let main = f.source("reader.rs", r#"fn main() {
    for a in [0, 1, 255, 1 << 32, 1 << 63, u64::MAX - 1, u64::MAX] {
        for b in [0, 1, 255, 1 << 32, 1 << 63, u64::MAX - 1, u64::MAX] {
            assert_eq!(funds::debit(a, b), a.checked_sub(b).unwrap_or(a));
        }
    }
    for d in [0, 1, 3, 1 << 31, u32::MAX] {
        assert_eq!(funds::share(d), u32::MAX.checked_div(d).unwrap_or(0));
    }
    for d in [i32::MIN, -1, 0, 1, 3, i32::MAX] {
        for n in [i32::MIN, -1, 0, 1, i32::MAX] {
            assert_eq!(funds::ratio(n, d), if d > 0 { n / d } else { 0 });
        }
        for n in [i64::MIN, -1, 0, 1, i64::MAX] {
            assert_eq!(funds::remainder(n, i64::from(d)), if d > 0 { n % i64::from(d) } else { 0 });
        }
    }
}
"#);
    for panic in ["abort", "unwind"] {
        f.source("Cargo.toml", &format!("[package]\nname=\"funds\"\nversion=\"0.1.0\"\nedition=\"2024\"\n[profile.dev]\ndebug=0\noverflow-checks=true\npanic=\"{panic}\"\n[workspace]\n"));
        let proofs = f.root.join(format!("proofs-{panic}"));
        let build = || {
            let mut cmd = f.native_cargo();
            cmd.args(["build", "--offline", "--message-format=json"])
                .env("CARGO_ENCODED_RUSTFLAGS", "--lustr-verify=pure")
                .env("CARGO_TARGET_DIR", f.root.join(panic))
                .env("LUSTR_PROOF_PATH", &proofs)
                .env("LUST_DAEMON_IDLE", "120");
            cmd
        };
        f.source("src/lib.rs", source);
        let result = f.succeeds(&format!("{panic}-build"), &mut build());
        let archive = cargo_library_archive(&result, "funds");
        let accepted = std::fs::read(&proofs).unwrap();
        let reader = f.root.join(format!("read-{panic}"));
        let mut sdk = Command::new(std::env::var_os("LUSTR_TEST_ORACLE").unwrap());
        sdk.env_remove("LD_LIBRARY_PATH").args(["--edition=2024", "-O", "-C"]).arg(format!("panic={panic}"))
            .arg("--extern").arg(format!("funds={}", archive.display())).arg(&main).arg("-o").arg(&reader);
        if archive.with_extension("rmeta").exists() {
            sdk.arg("--extern").arg(format!("funds={}", archive.with_extension("rmeta").display()));
        }
        f.succeeds(&format!("{panic}-link"), &mut sdk);
        f.succeeds(&format!("{panic}-run"), &mut Command::new(reader));
        f.source("src/lib.rs", &source.replace("balance >= charge", "balance < charge"));
        let rejected = f.invoke(&format!("{panic}-overdraft"), &mut build());
        assert_eq!(rejected.status.code(), Some(101));
        assert!(String::from_utf8_lossy(&rejected.stdout).contains("sufficient balance"));
        // Cargo can remove stale library files before invoking Lustr.
        // A refused edit must publish neither a Cargo artifact nor a proof.
        assert!(!String::from_utf8_lossy(&rejected.stdout).contains("compiler-artifact"));
        assert_eq!(std::fs::read(&proofs).unwrap(), accepted);
        f.source("src/lib.rs", &source.replace("balance >= charge", "charge <= balance"));
        let repaired = f.succeeds(&format!("{panic}-repair"), &mut build());
        assert!(cargo_library_archive(&repaired, "funds").is_file());
        assert_ne!(std::fs::read(&proofs).unwrap(), accepted);
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn cargo_native_const_projections_evaluate_in_both_readers_after_edits() {
    let f = Fixture::new("const-projections");
    f.source("Cargo.toml", "[package]\nname=\"client\"\nversion=\"0.1.0\"\nedition=\"2024\"\n[workspace]\n[dependencies]\nbank={path=\"model\",package=\"model\"}\n");
    f.source("model/Cargo.toml", "[package]\nname=\"model\"\nversion=\"0.1.0\"\nedition=\"2024\"\n");
    let model = r#"#![no_std]
pub const fn observed(n: u64) -> u64 { n }
pub const fn select(_a: u64, _b: u64) -> u64 { _b }
"#;
    let consumer = r#"const LIMIT: u64 = bank::observed(bank::select(41, 42));
fn main() {
    let live = bank::select(7, 9);
    println!("{LIMIT} {live}");
}
"#;
    let main = f.source("src/main.rs", consumer);
    let binary = f.root.join("target/debug/client");
    let publish = |label: &str, source: &str, expected: &[u8]| {
        f.source("model/src/lib.rs", source);
        f.compare_library_readers(label, "model", "bank", &main, &binary, expected);
    };
    f.source("src/main.rs", "const VALUE: u64 = bank::observed(42);\nfn main() { println!(\"{VALUE}\"); }\n");
    publish("const-only", model, b"42\n");
    for op in ["check", "build"] {
        let err = std::fs::read_to_string(f.root.join(format!("const-only-{op}.stderr"))).unwrap();
        assert!(!err.contains("unused dependency"), "{err}");
    }
    f.source("src/main.rs", consumer);
    publish("second", model, b"42 9\n");
    let first = model.replace("{ _b }", "{ _a }");
    publish("first", &first, b"41 7\n");
    let previous = std::fs::read(&binary).unwrap();
    for (label, provider, client) in [
        ("ordinary", first.replace("const fn select", "fn select"), consumer.to_owned()),
        ("wrong-argument", first.clone(), consumer.replace("41, 42", "41, true")),
        ("unused-error", first.clone(), consumer.replace("41, 42", "41, 1 / 0")),
    ] {
        f.source("model/src/lib.rs", &provider);
        f.source("src/main.rs", &client);
        for op in ["check", "build"] {
            let out = f.invoke(&format!("{label}-{op}"),
                f.native_cargo().env("LUST_DAEMON_IDLE", "120").args([op, "--offline"]));
            let errors = String::from_utf8_lossy(&out.stderr);
            assert_eq!(out.status.code(), Some(101), "{label}-{op}: {errors}");
            let code = match label {
                "ordinary" => "L0631",
                "wrong-argument" => "L0110",
                _ => "L0630",
            };
            assert!(errors.contains(code) && errors.contains("client"), "{errors}");
            assert_eq!(std::fs::read(&binary).unwrap(), previous);
        }
    }
    f.source("src/main.rs", consumer);
    publish("repair", model, b"42 9\n");
}

#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE and LUSTR_TEST_OUTPUT"]
fn cargo_native_library_inventory_separates_templates_from_generated_instances() {
    let f = Fixture::new("library-inventory");
    f.source("Cargo.toml", "[package]\nname=\"inventory\"\nversion=\"0.1.0\"\nedition=\"2024\"\n[workspace]\n");
    let provider = r#"#![no_std]
pub struct Item { pub value: u64 }
pub enum Choice { Left, Right }
pub const fn limited(value: u64) -> u64 { value }
impl Item { pub fn private_spelling<T>(value: T) -> T { value } }
pub fn use_generic(value: u64) -> u64 { Item::private_spelling(value) }
"#;
    // Keep the original counter and diagnostic checks with a body
    // that really drops a second, potentially owning argument.
    f.source("src/lib.rs", &provider.replace("(value: T)", "(value: T, _drop: T)")
        .replace("private_spelling(value)", "private_spelling(value, 7)"));
    for op in ["check", "build"] {
        let out = f.invoke(op, f.native_cargo().args([op, "--lib", "--offline"]));
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(101), "{err}");
        let message = err.lines().find(|line| line.contains("UnintegratedInventory"))
            .unwrap_or_else(|| panic!("{err}"));
        for part in [
            "provider: Functions { plain: 2, templates: 1, stubs: 0,",
            "shipped: Functions { plain: 0, templates: 0, stubs: 0, instances: 0, closures: 0, unclassified: 0 }",
            "provider_structs: 1, provider_enums: 1, provider_impls: 1, provider_traits: 0, provider_const_fns: 1",
        ] {
            assert!(message.contains(part), "{message}");
        }
        assert!(!message.contains("private_spelling"), "{message}");
        assert!(!f.root.join("target/debug/libinventory.rlib").exists());
    }
    // The original unary example has a complete transfer. Demand that
    // the provider's own call and the client's use agree after recovery.
    f.source("src/lib.rs", provider);
    f.source("src/main.rs", r#"use inventory::Item;
fn main() {
    println!("{} {}", inventory::use_generic(42), Item::private_spelling(7u32));
}
"#);
    f.succeeds("repair-check", f.native_cargo().args(["check", "--offline"]));
    assert_eq!(f.succeeds("repair-run", f.native_cargo().args(["run", "--offline", "--quiet"])).stdout, b"42 7\n");
}

#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn cargo_native_const_predicates_preserve_operands_types_and_edits() {
    let f = Fixture::new("predicate-imports");
    f.source("Cargo.toml", "[package]\nname=\"client\"\nversion=\"0.1.0\"\nedition=\"2024\"\n[workspace]\n[dependencies]\napi={path=\"model\",package=\"model\"}\n");
    f.source("model/Cargo.toml", "[package]\nname=\"model\"\nversion=\"0.1.0\"\nedition=\"2024\"\n");
    let model = r#"pub const fn accepts(first: u64, second: u64, active: bool, valid: bool) -> bool {
    first == second && active && valid
}
pub const fn outside(value: i64, lower: i64, upper: i64) -> bool {
    value < lower || value >= upper
}
pub const fn precedes(a: char, b: char) -> bool { a <= b }
"#;
    let consumer = r#"const YES: bool = api::accepts(42, 42, true, true);
const NO: bool = api::accepts(42, 43, true, true);
const SMALL: bool = api::outside(-5, -3, 4);
const SORTED: bool = api::precedes('a', 'z');
fn main() {
    assert_eq!(YES, api::accepts(42, 42, true, true));
    assert_eq!(NO, api::accepts(42, 43, true, true));
    assert!(!api::accepts(42, 42, false, true));
    assert!(!api::accepts(42, 42, true, false));
    assert!(SMALL && SORTED);
    assert!(!api::outside(-3, -3, 4));
    assert!(api::outside(4, -3, 4));
    println!("{YES} {NO}");
}
"#;
    let main = f.source("src/main.rs", consumer);
    let binary = f.root.join("target/debug/client");
    let publish = |label: &str, src: &str, expected: &[u8]| {
        f.source("model/src/lib.rs", src);
        f.compare_library_readers(label, "model", "api", &main, &binary, expected);
    };
    publish("equal", model, b"true false\n");
    publish("different", &model.replace("first == second", "first != second"), b"false true\n");
    let previous = std::fs::read(&binary).unwrap();
    f.source("model/src/lib.rs", &model.replace("first == second", "first / second == first"));
    for op in ["check", "build"] {
        let out = f.invoke(&format!("partial-{op}"), f.native_cargo().args([op, "--offline"]));
        assert_eq!(out.status.code(), Some(101), "{}", String::from_utf8_lossy(&out.stderr));
        assert_eq!(std::fs::read(&binary).unwrap(), previous);
    }
    publish("repaired", model, b"true false\n");
}

#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn cargo_native_const_partition_uses_guarded_debits_and_rounded_halves() {
    let f = Fixture::new("constant-partition");
    f.source("Cargo.toml", "[package]\nname=\"client\"\nversion=\"0.1.0\"\nedition=\"2024\"\n[workspace]\n[dependencies]\napi={path=\"model\",package=\"model\"}\n");
    f.source("model/Cargo.toml", "[package]\nname=\"model\"\nversion=\"0.1.0\"\nedition=\"2024\"\n");
    let model = r#"pub const fn fits(limit: u64, used: u64, reserved: u64) -> bool {
    used <= limit && reserved <= limit - used && reserved <= limit.div_ceil(2)
}
"#;
    let consumer = r#"const FULL: bool = api::fits(u64::MAX, 9223372036854775807, 9223372036854775808);
const EMPTY: bool = api::fits(0, 0, 0);
const OVER: bool = api::fits(0, u64::MAX, 1);
const LARGE: bool = api::fits(u64::MAX, 0, 9223372036854775809);
const HALF: bool = api::fits(5, 1, 3);
fn main() {
    assert_eq!(EMPTY, api::fits(0, 0, 0));
    assert!(!OVER && !LARGE);
    assert_eq!(FULL, api::fits(u64::MAX, 9223372036854775807, 9223372036854775808));
    assert_eq!(HALF, api::fits(5, 1, 3));
    assert!(!api::fits(0, u64::MAX, 1));
    assert!(!api::fits(5, 3, 3));
    println!("{FULL} {HALF} {EMPTY}");
}
"#;
    let main = f.source("src/main.rs", consumer);
    let binary = f.root.join("target/debug/client");
    let publish = |label: &str, src: &str, expected: &[u8]| {
        f.source("model/src/lib.rs", src);
        f.compare_library_readers(label, "model", "api", &main, &binary, expected);
    };
    publish("inclusive", model, b"true true true\n");
    publish("exclusive", &model.replace("reserved <= limit.div_ceil", "reserved < limit.div_ceil"), b"false false false\n");
    let previous = std::fs::read(&binary).unwrap();
    for (label, bad) in [
        ("reverse", model.replace("used <= limit", "used >= limit")),
        ("different", model.replace("limit - used", "limit - reserved")),
        ("zero", model.replace("div_ceil(2)", "div_ceil(0)")),
        ("eager", model.replace("used <= limit && reserved <= limit - used", "(used <= limit) & (reserved <= limit - used)")),
    ] {
        f.source("model/src/lib.rs", &bad);
        for op in ["check", "build"] {
            let out = f.invoke(&format!("{label}-{op}"), f.native_cargo().args([op, "--offline"]));
            let err = String::from_utf8_lossy(&out.stderr);
            assert_eq!(out.status.code(), Some(101), "{err}");
            assert!(err.contains("native library completion"), "{err}");
            assert_eq!(std::fs::read(&binary).unwrap(), previous);
        }
    }
    publish("repaired", model, b"true true true\n");
}

#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn cargo_native_const_ceil_half_preserves_full_width_without_panic_runtime() {
    let f = Fixture::new("constant-ceiling");
    f.source("Cargo.toml", "[package]\nname=\"client\"\nversion=\"0.1.0\"\nedition=\"2024\"\n[workspace]\n[dependencies]\napi={path=\"model\",package=\"model\"}\n[profile.dev]\ndebug=0\n");
    f.source("model/Cargo.toml", "[package]\nname=\"model\"\nversion=\"0.1.0\"\nedition=\"2024\"\n");
    f.source("model/src/lib.rs", "#![no_std]\npub const fn half(n: u64) -> u64 { n.div_ceil(2) }\n");
    let main = f.source("src/main.rs", r#"const TOP: u64 = api::half(u64::MAX);
fn main() {
    assert_eq!(TOP, api::half(u64::MAX));
    assert_eq!(api::half(0), 0);
    assert_eq!(api::half(3), 2);
    assert_eq!(api::half(4), 2);
    println!("{TOP}");
}
"#);
    f.compare_library_readers("wide", "model", "api", &main, &f.root.join("target/debug/client"), b"9223372036854775808\n");
}

#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn cargo_native_const_literals_preserve_scalar_width_and_signed_minima() {
    let f = Fixture::new("constant-literals");
    f.source("Cargo.toml", "[package]\nname=\"client\"\nversion=\"0.1.0\"\nedition=\"2024\"\n[workspace]\n[dependencies]\napi={path=\"model\",package=\"model\"}\n");
    f.source("model/Cargo.toml", "[package]\nname=\"model\"\nversion=\"0.1.0\"\nedition=\"2024\"\n");
    let model = r#"pub const fn max_count() -> u64 { 18446744073709551615 }
pub const fn smallest() -> i8 { -128 }
pub const fn start() -> char { 'A' }
pub const fn enabled() -> bool { true }
pub const fn allowed(x: i16) -> bool { x > -32768 && x < -5 }
pub const fn room(n: u64) -> bool { n.div_ceil(2) <= 4 }
pub fn runtime_mask(n: u64) -> u64 { n ^ 1 }
"#;
    let main = f.source("src/main.rs", r#"const MAX: u64 = api::max_count();
const MIN: i8 = api::smallest();
const START: char = api::start();
const ENABLED: bool = api::enabled();
const BOTTOM: bool = api::allowed(-32768);
const LOW: bool = api::allowed(-32767);
const HIGH: bool = api::allowed(-5);
const ROOM: bool = api::room(9);
fn main() {
    assert_eq!(MAX, u64::MAX);
    assert_eq!(MAX, api::max_count());
    assert_eq!(MIN, api::smallest());
    assert_eq!(MIN, -128);
    assert_eq!(START, 'A');
    assert_eq!(START, api::start());
    assert!(ENABLED && api::enabled());
    assert!(!BOTTOM && LOW && !HIGH);
    assert_eq!(ROOM, api::room(9));
    assert_eq!(api::runtime_mask(1), 0);
    println!("{ROOM}");
}
"#);
    let binary = f.root.join("target/debug/client");
    for (label, provider, expected) in [
        ("four", model.to_owned(), "false\n"),
        ("five", model.replace("<= 4", "<= 5"), "true\n"),
        ("reset", model.to_owned(), "false\n"),
    ] {
        f.source("model/src/lib.rs", &provider);
        f.compare_library_readers(label, "model", "api", &main, &binary, expected.as_bytes());
    }
}

#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE and LUSTR_TEST_OUTPUT"]
fn cargo_native_library_inventory_excludes_only_unused_shipped_methods() {
    let f = Fixture::new("inventory-splice");
    f.source("Cargo.toml", "[package]\nname=\"reader\"\nversion=\"0.1.0\"\nedition=\"2024\"\n[workspace]\n[dependencies]\nmodel={path=\"model\"}\n");
    f.source("model/Cargo.toml", "[package]\nname=\"model\"\nversion=\"0.1.0\"\nedition=\"2024\"\n");
    let provider = r#"#![no_std]
/// The caller may first inspect Option::is_some.
pub const fn observed(n: u64) -> u64 { n }
pub struct Offer { pub is_some: bool }
impl Offer { pub fn fits(self) -> bool { self.is_some } }
"#;
    let reader = r#"const N: u64 = model::observed(42);
fn main() {
    let x = model::Offer { is_some: true };
    let ok: bool = x.fits();
    println!("{} {}", N, ok);
}
"#;
    f.source("model/src/lib.rs", provider);
    f.source("src/main.rs", reader);
    f.succeeds("check", f.native_cargo().args(["check", "--offline"]));
    let run = ["run", "--offline", "--quiet"];
    assert_eq!(f.succeeds("run", f.native_cargo().args(run)).stdout, b"42 true\n");
    let binary = f.root.join("target/debug/reader");
    // The previous refusal witness is now representable. Preserve the
    // exact library and require both publication and consumption.
    f.source("model/src/lib.rs", &format!("{provider}pub enum Decision {{ Yes, No }}\n"));
    f.succeeds("unit-check", f.native_cargo().args(["check", "--offline"]));
    assert_eq!(f.succeeds("unit-run", f.native_cargo().args(run)).stdout, b"42 true\n");
    f.source("src/main.rs", &reader.replace("x.fits()", "x.fits() && (model::Decision::No as u8 == 1)"));
    assert_eq!(f.succeeds("unit-consumer", f.native_cargo().args(run)).stdout, b"42 true\n");
    // Preserve the original payload refusal witness verbatim and now
    // require the client to construct and match the newly published type.
    f.source("model/src/lib.rs", &format!("{provider}pub enum Decision {{ Yes(u64), No }}\n"));
    f.source("src/main.rs", reader);
    f.succeeds("payload-check", f.native_cargo().args(["check", "--offline"]));
    assert_eq!(f.succeeds("payload-run", f.native_cargo().args(run)).stdout, b"42 true\n");
    f.source("src/main.rs", &reader.replace("x.fits()", "x.fits() && match model::Decision::Yes(N) { model::Decision::Yes(v) => v == 42, model::Decision::No => false }"));
    assert_eq!(f.succeeds("payload-consumer", f.native_cargo().args(run)).stdout, b"42 true\n");
    // The former generic method refusal must work even alongside the
    // shipped methods, const provider and another inherent impl.
    f.source("model/src/lib.rs", &format!("{provider}impl Offer {{ pub fn id<T>(x: T) -> T {{ x }} }}\n"));
    f.source("src/main.rs", reader);
    f.succeeds("generic-check", f.native_cargo().args(["check", "--offline"]));
    assert_eq!(f.succeeds("generic-run", f.native_cargo().args(run)).stdout, b"42 true\n");
    f.source("src/main.rs", &reader.replace("x.fits()", "model::Offer::id(x).fits()"));
    assert_eq!(f.succeeds("generic-consumer", f.native_cargo().args(run)).stdout, b"42 true\n");
    let previous = std::fs::read(&binary).unwrap();
    for (label, new_provider, new_reader, expected) in [
        ("consumer", provider.to_string(), reader.replace("ok: bool", "ok: u8"), "L0110"),
        ("provider", provider.replace("-> u64 { n }", "-> u64 { true }"), reader.to_string(), "L0110"),
        ("generic-drop", format!("{provider}impl Offer {{ pub fn id<T>(x: T, _y: T) -> T {{ x }} }}\n"), reader.to_string(), "UnintegratedInventory"),
        ("unrepresented", format!("{provider}pub enum Decision {{ Yes = 7, No }}\n"), reader.to_string(), "discriminants"),
    ] {
        f.source("model/src/lib.rs", &new_provider);
        f.source("src/main.rs", &new_reader);
        for op in ["check", "build"] {
            let out = f.invoke(&format!("{label}-{op}"), f.native_cargo().args([op, "--offline"]));
            let err = String::from_utf8_lossy(&out.stderr);
            assert_eq!(out.status.code(), Some(101), "{err}");
            assert!(err.contains(expected), "{label}: {err}");
            assert_eq!(std::fs::read(&binary).unwrap(), previous);
        }
    }
    f.source("model/src/lib.rs", &provider.replace("{ self.is_some }", "{ !self.is_some }"));
    f.source("src/main.rs", reader);
    assert_eq!(f.succeeds("relink", f.native_cargo().args(run)).stdout, b"42 false\n");
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
fn standalone_rust_library_requests_preserve_their_output_contract() {
    use transport_protocol::{Cmd, Invocation, encode, parse_args, read_request};
    let request = |options: &[&str]| {
        let args = ["--edition=2024", "--crate-type=rlib", "src/provider-source.rs"].into_iter()
            .chain(options.iter().copied()).map(std::ffi::OsString::from).collect::<Vec<_>>();
        lustr_compiler::native_request(&args)
    };
    let round_trip = |options: &[&str]| {
        let native = request(options).expect("represented direct library options");
        let Some(Invocation::Compile { req, .. }) = parse_args(&native.args) else { panic!("{options:?}") };
        let decoded = read_request(&mut std::io::Cursor::new(encode(&req))).unwrap();
        assert_eq!(decoded.session, req.session);
        assert_eq!(decoded.library_options, req.library_options);
        assert_eq!(decoded.out, native.output);
        assert!(decoded.session.krate.manifest_path.is_none());
        let key = decoded.session.library.as_ref().unwrap();
        assert!(key.standalone && !key.is_executable());
        assert_eq!(key.crate_name, "provider_source");
        decoded
    };
    let check = round_trip(&["--emit=metadata=custom output.rmeta"]);
    assert!(matches!(check.cmd, Cmd::Check));
    assert!(check.out.ends_with("custom output.rmeta"));
    let link = round_trip(&["-Cembed-bitcode=no", "-o", "libone.rlib", "-Z", "embed-metadata=no", "-Zembed-metadata=yes"]);
    assert!(matches!(link.cmd, Cmd::Build));
    assert!(link.out.ends_with("libone.rlib"));
    assert_eq!(link.library_options.embed_metadata, Some(true));
    assert!(!link.library_options.metadata_sidecar);
    assert_eq!(check.session, link.session);
    let mut pair = round_trip(&["--emit=metadata", "--emit", "link", "--out-dir=out", "-Cembed-bitcode=no",
        "-Cmetadata=chosen", "-Cextra-filename=-a", "--extern", "dep=libdep.rlib"]);
    assert!(pair.out.ends_with("out/libprovider_source-a.rlib"));
    assert!(pair.library_options.metadata_sidecar && pair.library_options.create_out_dir);
    let key = pair.session.library.as_ref().unwrap();
    assert_eq!(key.metadata, "chosen");
    assert_eq!(key.external[0].alias, "dep");
    pair.cmd = Cmd::Check;
    assert!(read_request(&mut std::io::Cursor::new(encode(&pair))).is_err());
    for invalid in [
        &["--emit=obj", "-Cembed-bitcode=no"][..],
        &["--emit=link", "-Cembed-bitcode=yes"],
        &["--emit=link"],
        &["--emit=metadata", "-o", "src/provider-source.rs"],
        &["--emit=metadata", "-o", "libdep.rlib", "--extern", "dep=libdep.rlib"],
        &["--emit=metadata", "-o", "-"],
        &["--emit=metadata=", "-Cembed-bitcode=no"],
        &["--emit=metadata,metadata"],
        &["--emit=metadata", "-Zembed-metadata=bad"],
        &["-Cembed-bitcode=no", "-Zembed-metadata=bad", "-Zembed-metadata=yes"],
    ] {
        assert!(request(invalid).is_none(), "{invalid:?}");
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn native_standalone_library_publishes_only_requested_outputs() {
    let f = Fixture::new("direct-outputs");
    let sdk = std::env::var_os("LUSTR_TEST_ORACLE").expect("independent LUSTR_TEST_ORACLE");
    let provider = "#![no_std]\npub fn twice(value: u64) -> u64 { value.wrapping_mul(2) }\n";
    f.source("provider-source.rs", provider);
    // Direct compilation must not select or read a neighboring Cargo unit.
    f.source("Cargo.toml", "this is not a valid manifest\n");
    f.source("reader.rs", "fn main() { println!(\"{}\", external::twice(21)); }\n");
    let native = || {
        let mut command = f.command("rustc");
        command.env("LUSTR_DENY_RUST_DRIVER", "1")
            .args(["--edition=2024", "--crate-type=lib", "provider-source.rs"]);
        command
    };
    let reader = || {
        let mut command = Command::new(&sdk);
        command.current_dir(&f.root).env_remove("LD_LIBRARY_PATH").args(["--edition=2024", "reader.rs"]);
        command
    };
    f.succeeds("metadata", native().args(["--emit=metadata", "--out-dir", "checked/sub"]));
    let metadata = f.root.join("checked/sub/libprovider_source.rmeta");
    assert!(metadata.is_file());
    assert_eq!(std::fs::read_dir(metadata.parent().unwrap()).unwrap().count(), 1);
    f.succeeds("sdk-check", reader().args(["--emit=metadata", "--extern", "external=checked/sub/libprovider_source.rmeta"]));
    f.source("reader.rs", "fn main() { external::twice(false); }\n");
    let wrong = f.invoke("sdk-invalid", reader().args(["--emit=metadata", "--extern", "external=checked/sub/libprovider_source.rmeta"]));
    assert_eq!(wrong.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&wrong.stderr).contains("E0308"));
    f.source("reader.rs", "fn main() { println!(\"{}\", external::twice(21)); }\n");

    let pair = ["--emit=metadata,link", "-Cembed-bitcode=no", "-Zembed-metadata=no", "--out-dir", "pair", "-Cextra-filename=-a"];
    f.succeeds("pair", native().args(pair));
    let pair_dir = f.root.join("pair");
    assert_eq!(std::fs::read_dir(&pair_dir).unwrap().count(), 2);
    let archive = pair_dir.join("libprovider_source-a.rlib");
    let sidecar = archive.with_extension("rmeta");
    let published = [std::fs::read(&archive).unwrap(), std::fs::read(&sidecar).unwrap()];
    f.succeeds("sdk-link", reader().args(["--extern", "external=pair/libprovider_source-a.rlib",
        "--extern", "external=pair/libprovider_source-a.rmeta", "-o", "app"]));
    assert_eq!(f.succeeds("sdk-run", &mut Command::new(f.root.join("app"))).stdout, b"42\n");
    // A stub has no checked interface on its own. Do not discover the
    // neighboring .rmeta when the only explicit input was its archive.
    f.source("relay.rs", "#![no_std]\npub fn run(value: u64) -> u64 { external::twice(value) }\n");
    let stub = f.invoke("stub", f.command("rustc").env("LUSTR_DENY_RUST_DRIVER", "1").args([
        "--edition=2024", "--crate-type=rlib", "--emit=metadata", "relay.rs",
        "--extern", "external=pair/libprovider_source-a.rlib",
    ]));
    assert!(!stub.status.success());
    assert!(String::from_utf8_lossy(&stub.stderr).contains("full embedded interface"));
    assert!(!f.root.join("librelay.rmeta").exists());
    f.source("provider-source.rs", "#![no_std]\npub fn twice(_: u64) -> u64 { false }\n");
    let wrong = f.invoke("invalid", native().args(pair));
    assert_eq!(wrong.status.code(), Some(1), "{}", String::from_utf8_lossy(&wrong.stderr));
    assert_eq!([std::fs::read(&archive).unwrap(), std::fs::read(&sidecar).unwrap()], published);
    f.source("provider-source.rs", provider);
    let conflict = f.invoke("alias", native().args(["--emit=metadata", "-o", "pair/../provider-source.rs"]));
    assert!(!conflict.status.success());
    assert_eq!(std::fs::read_to_string(f.root.join("provider-source.rs")).unwrap(), provider);
    f.succeeds("repair", native().args(["-Cembed-bitcode=no", "--emit=link=librepaired.rlib"]));
    assert!(f.root.join("librepaired.rlib").is_file());
    assert!(!f.root.join("libprovider_source.rmeta").exists());
    assert!(!f.root.join("provider_source.d").exists());
    assert_eq!(f.engine(), "lust");
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn native_cargo_library_accepts_an_explicit_rust_archive() {
    let f = Fixture::new("direct-archive");
    let sdk = std::env::var_os("LUSTR_TEST_ORACLE").expect("independent LUSTR_TEST_ORACLE");
    let provider = f.source("provider.rs", "#![no_std]\npub fn twice(value: u64) -> u64 { value.wrapping_mul(2) }\n");
    let archive = f.root.join("libprovider.rlib");
    f.succeeds("provider", f.command("rustc").env("LUSTR_DENY_RUST_DRIVER", "1").args([
        "--crate-name", "provider", "--crate-type=rlib", "--edition=2024",
        "-Zembed-metadata=yes", "-Cembed-bitcode=no", "--emit=link",
    ]).arg(&provider).arg("-o").arg(&archive));
    assert_eq!(f.engine(), "lust");
    let published = std::fs::read(&archive).unwrap();
    assert!(!archive.with_extension("rmeta").exists());
    assert!(!f.root.join("provider.d").exists());
    f.source("Cargo.toml", "[package]\nname=\"archive_consumer\"\nversion=\"0.1.0\"\nedition=\"2024\"\n");
    f.source("src/lib.rs", "#![no_std]\npub fn run(value: u64) -> u64 { external::twice(value) }\n");
    let main = f.source("main.rs", "fn main() { println!(\"{}\", archive_consumer::run(21)); }\n");
    f.succeeds("lockfile", f.native_cargo().args(["generate-lockfile", "--offline"]));
    for lane in ["native", "sdk"] {
        let output = f.root.join(lane);
        let mut cargo = f.native_cargo();
        cargo.env("CARGO_TARGET_DIR", &output).env_remove("CARGO_PROFILE_DEV_DEBUG")
            .args(["rustc", "--lib", "--frozen", "--message-format=json", "--", "--extern"])
            .arg(format!("external={}", archive.display())).arg("-Zembed-metadata=yes");
        if lane == "sdk" { cargo.env("RUSTC", &sdk); }
        let compiled = f.succeeds(&format!("{lane}-consumer"), &mut cargo);
        let library = cargo_library_archive(&compiled, "archive_consumer");
        let application = output.join("application");
        f.succeeds(&format!("{lane}-link"), Command::new(&sdk).current_dir(&f.root).env_remove("LD_LIBRARY_PATH")
            .arg("--edition=2024").arg(&main).arg("--extern").arg(format!("archive_consumer={}", library.display()))
            .arg("-L").arg(format!("dependency={}", f.root.display())).arg("-o").arg(&application));
        assert_eq!(f.succeeds(&format!("{lane}-run"), &mut Command::new(application)).stdout, b"42\n");
        assert_eq!(std::fs::read(&archive).unwrap(), published);
        assert!(!archive.with_extension("rmeta").exists());
    }
    f.succeeds("direct-consumer", f.command("rustc").env("LUSTR_DENY_RUST_DRIVER", "1").args([
        "--edition=2024", "--crate-type=lib", "--crate-name=archive_consumer", "--emit=metadata",
        "--extern", "external=libprovider.rlib", "src/lib.rs",
    ]));
    f.succeeds("direct-reader", Command::new(&sdk).current_dir(&f.root).env_remove("LD_LIBRARY_PATH")
        .args(["--edition=2024", "--emit=metadata", "--extern", "archive_consumer=libarchive_consumer.rmeta",
            "-Ldependency=.", "main.rs"]));
    let trace = std::fs::read_to_string(f.root.join("trace.jsonl")).unwrap();
    assert!(!trace.contains("rust-request") && !trace.contains("rust-complement"), "{trace}");
}
#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE and LUSTR_TEST_OUTPUT"]
fn cargo_native_pure_inventory_accounts_for_shipped_methods() {
    let f = Fixture::new("pure-inventory");
    f.source("Cargo.toml", "[package]\nname='limits'\nversion='0.1.0'\nedition='2024'\n[workspace]\n");
    let source = r#"#![no_std]
/// The caller may first inspect Option::is_some.
pub fn capacity(n: u64) -> u64 { n }
pub fn available(n: u64) -> u64 { capacity(n) }
"#;
    let record = f.root.join("proofs");
    let run = |op: &str| {
        std::fs::write(&record, b"").unwrap();
        let mut cmd = f.native_cargo();
        cmd.args([op, "--offline"]).env("LUSTR_PROOF_PATH", &record)
            .env("LUST_DAEMON_IDLE", "120").env("CARGO_ENCODED_RUSTFLAGS", "--lustr-verify=pure");
        cmd
    };
    for (label, text, good) in [
        ("original", source.to_owned(), true),
        ("unproved", source.replace("{ n }", "{ 8 / n }"), false),
        ("transfer", format!("{source}pub fn escape<T>(x:T) -> T {{ x }}\n"), true),
        ("tuple", format!("{source}pub fn escape<T>(x:T) -> (T,) {{ (x,) }}\n"), true),
        ("array", format!("{source}pub fn escape<T>(x:T,y:T) -> [T;2] {{ [y,x] }}\n"), true),
        // The same output with an unaccounted argument may run a destructor.
        ("generic", format!("{source}pub fn escape<T>(x:T,_other:T) -> (T,) {{ (x,) }}\n"), false),
        ("repair", source.replace("{ n }", "{ n ^ 1 }"), true),
    ] {
        f.source("src/lib.rs", &text);
        for op in ["check", "build"] {
            let out = f.invoke(&format!("{label}-{op}"), &mut run(op));
            let err = String::from_utf8_lossy(&out.stderr);
            let bytes = std::fs::read(&record).unwrap();
            if good {
                assert!(out.status.success(), "{label} {op}: {err}");
                let proof: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
                let transfer = matches!(label, "transfer" | "tuple" | "array");
                assert_eq!(proof["functions"], if transfer { 3 } else { 2 });
                if transfer {
                    let moves = if label == "array" { vec![1, 0] } else { vec![0] };
                    assert_eq!(proof["scope"], "scalar-ir-and-linear-transfers");
                    assert_eq!(proof["linear_transfers"], serde_json::json!([
                        {"name":"escape", "inputs":moves.len(), "moves":moves}
                    ]));
                }
                assert_eq!(proof["backend_verified"], false);
                assert_eq!(proof["mode"], op);
            } else {
                assert_eq!(out.status.code(), Some(101), "{label}: {err}");
                assert!(err.contains("verification failed for pure contract"), "{label}: {err}");
                if label == "generic" {
                    assert!(err.contains("unproved declaration inventory"), "{err}");
                }
                assert!(bytes.is_empty());
            }
        }
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn cargo_native_public_constants_are_typed_and_invalidate_both_readers() {
    let f = Fixture::new("constant-provider");
    f.source("Cargo.toml", "[package]\nname='reader'\nversion='0.1.0'\nedition='2024'\n[workspace]\n[dependencies]\nlimits={path='limits'}\n");
    f.source("limits/Cargo.toml", "[package]\nname='limits'\nversion='0.1.0'\nedition='2024'\n");
    let provider = r#"#![no_std]
/// Initial offset.
pub const OFFSET: u16 = 6 + 7;
/** Relative adjustment. */
pub const DELTA: i16 = -17;
pub const ALLOWED: bool = true;
pub const TAG: char = 'a';
"#;
    let consumer = r#"const INDEX: u16 = limits::OFFSET;
fn main() {
    let delta: i16 = limits::DELTA;
    let flag: bool = limits::ALLOWED;
    let tag: char = limits::TAG;
    println!("{} {} {} {}", INDEX, delta, flag, tag);
}
"#;
    let main = f.source("src/main.rs", consumer);
    let exe = f.root.join("target/debug/reader");
    f.source("limits/src/lib.rs", provider);
    f.compare_library_readers("first", "limits", "limits", &main, &exe, b"13 -17 true a\n");
    let changed = provider.replace("6 + 7", "65535").replace("-17", "-8192").replace("true", "false");
    f.source("limits/src/lib.rs", &changed);
    f.compare_library_readers("edit", "limits", "limits", &main, &exe, b"65535 -8192 false a\n");
    let previous = std::fs::read(&exe).unwrap();
    for (label, lib, user) in [
        ("invalid-provider", provider.replace("6 + 7", "false"), consumer.to_string()),
        ("invalid-consumer", changed, consumer.replace("INDEX: u16", "INDEX: u8")),
    ] {
        f.source("limits/src/lib.rs", &lib);
        f.source("src/main.rs", &user);
        for op in ["check", "build"] {
            let out = f.invoke(&format!("{label}-{op}"), f.native_cargo().args([op, "--offline"]));
            let err = String::from_utf8_lossy(&out.stderr);
            assert_eq!(out.status.code(), Some(101), "{err}");
            assert!(err.contains("L0110"), "{err}");
            assert_eq!(std::fs::read(&exe).unwrap(), previous);
        }
    }
    f.source("src/main.rs", consumer);
    f.source("limits/src/lib.rs", provider);
    f.compare_library_readers("repair", "limits", "limits", &main, &exe, b"13 -17 true a\n");
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE and LUSTR_TEST_OUTPUT"]
fn cargo_native_proof_record_cannot_overwrite_inputs_or_outputs() {
    let f = Fixture::new("proof-log");
    f.source("Cargo.toml", "[package]\nname='proofs'\nversion='0.1.0'\nedition='2024'\n[workspace]\n");
    let text = "#![no_std]\npub fn mask(n: u64) -> u64 { n ^ 5 }\n";
    let source = f.source("src/lib.rs", text);
    // Cargo may unlink its own stale outputs before invoking a compiler.
    // Drive the installed compiler directly to observe the publication boundary.
    let archive = f.root.join("libproofs.rlib");
    let compile = |record: &std::path::Path| {
        let mut cmd = f.command("rustc");
        cmd.args(["--edition=2024", "--crate-name", "proofs", "--crate-type=rlib",
                  "-Cembed-bitcode=no", "--lustr-verify=pure", "src/lib.rs", "-o"])
            .arg(&archive).env("LUSTR_DENY_RUST_DRIVER", "1")
            .env("LUSTR_PROOF_PATH", record);
        cmd
    };
    let record = f.root.join("proofs");
    f.succeeds("publish", &mut compile(&record));
    let bytes = std::fs::read(&archive).unwrap();
    let changed = text.replace("^ 5", "^ 6");
    f.source("src/lib.rs", &changed);
    let alias = f.root.join("archive-log");
    std::fs::hard_link(&archive, &alias).unwrap();
    for (label, target, error) in [
        ("source", &source, "verification record aliases"),
        ("archive", &archive, "verification record aliases"),
        ("hardlink", &alias, "verification record aliases"),
        ("directory", &f.root, "verification record must be a regular file"),
    ] {
        let failed = f.invoke(label, &mut compile(target));
        assert!(!failed.status.success(), "{label}");
        assert!(String::from_utf8_lossy(&failed.stderr).contains(error)
             || String::from_utf8_lossy(&failed.stdout).contains(error), "{label}: {failed:?}");
        assert_eq!(std::fs::read(&archive).unwrap(), bytes);
        assert_eq!(std::fs::read_to_string(&source).unwrap(), changed);
    }
    let interrupted = f.root.join("interrupted.jsonl");
    let fragment = b"{\"schema\":";
    std::fs::write(&interrupted, fragment).unwrap();
    let failed = f.invoke("interrupted", &mut compile(&interrupted));
    assert!(!failed.status.success(), "{failed:?}");
    assert!(String::from_utf8_lossy(&failed.stderr).contains("incomplete verification record")
         || String::from_utf8_lossy(&failed.stdout).contains("incomplete verification record"));
    assert_eq!(std::fs::read(&interrupted).unwrap(), fragment);
    assert_eq!(std::fs::read(&archive).unwrap(), bytes);
    f.succeeds("repair", &mut compile(&record));
    assert_ne!(std::fs::read(&archive).unwrap(), bytes);
    assert_eq!(std::fs::read_to_string(&record).unwrap().lines().count(), 2);
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn cargo_native_constant_reads_invalidate_unedited_callers() {
    let f = Fixture::new("constant-read");
    f.source("Cargo.toml", "[workspace]\nmembers=['app','relay','provider']\nresolver='3'\n");
    for (name, dependency) in [
        ("app", "relay={path='../relay'}"),
        ("relay", "limits={package='provider',path='../provider'}"),
        ("provider", ""),
    ] {
        f.source(&format!("{name}/Cargo.toml"), &format!(
            "[package]\nname='{name}'\nversion='0.1.0'\nedition='2024'\n[dependencies]\n{dependency}\n"));
    }
    let reader = f.source("app/src/main.rs", "fn main() { println!(\"{}\", relay::mask(57)); }\n");
    f.source("relay/src/lib.rs", "pub fn mask(x: u64) -> u64 { x ^ limits::KEY }\n");
    let oracle = std::env::var_os("LUSTR_TEST_ORACLE").unwrap();
    let mut prior = None;
    for (label, value, expected) in [("initial", 19, b"42\n"), ("edit", 18, b"43\n")] {
        f.source("provider/src/lib.rs", &format!("#![no_std]\npub const KEY: u64 = {value};\n"));
        f.succeeds(&format!("{label}-check"), f.native_cargo().args(["check", "--offline", "--workspace"]));
        let built = f.succeeds(&format!("{label}-build"),
            f.native_cargo().args(["build", "--offline", "--workspace", "--message-format=json"]));
        let archive = cargo_library_archive(&built, "relay");
        let leaf = cargo_library_archive(&built, "provider");
        let metadata = archive.with_extension("rmeta");
        let facts = f.succeeds(&format!("{label}-dependencies"),
            Command::new(&oracle).env_remove("LD_LIBRARY_PATH").arg("-Zls=root").arg(&metadata));
        assert!(String::from_utf8_lossy(&facts.stdout).lines().any(|l| l.starts_with("20 provider-")));
        let hash = std::fs::read(&metadata).unwrap()[24..40].to_vec();
        assert_ne!(prior.as_ref(), Some(&hash));
        prior = Some(hash);
        let original = f.root.join("reader");
        f.succeeds(&format!("{label}-sdk"), Command::new(&oracle).env_remove("LD_LIBRARY_PATH")
            .arg("--edition=2024").arg(&reader)
            .arg("--extern").arg(format!("relay={}", archive.display()))
            .arg("--extern").arg(format!("relay={}", metadata.display()))
            .arg("-L").arg(format!("dependency={}", leaf.parent().unwrap().display()))
            .arg("-o").arg(&original));
        for (who, exe) in [("native", f.root.join("target/debug/app")), ("sdk", original)] {
            assert_eq!(f.succeeds(&format!("{label}-{who}-run"), &mut Command::new(exe)).stdout, expected);
        }
    }
    f.source("provider/src/lib.rs", "#![no_std]\npub const KEY: bool = true;\n");
    for op in ["check", "build"] {
        let out = f.invoke(&format!("bad-{op}"), f.native_cargo().args([op, "--offline", "--workspace"]));
        let error = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(101), "{error}");
        assert!(error.contains("limits::KEY") && error.contains("bool"), "{error}");
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn native_target_discovery_preserves_cfg_and_never_admits_foreign_codegen() {
    let f = Fixture::new("target-registry");
    let oracle = std::env::var_os("LUSTR_TEST_ORACLE").unwrap();
    let args = ["-", "--target=wasm32-unknown-unknown", "--crate-name", "widget",
        "--crate-type=bin,rlib,cdylib,staticlib", "--cfg", "feature=\"parallel\"",
        "--print=file-names", "--print=cfg", "--print=split-debuginfo"];
    let expected = f.succeeds("oracle", Command::new(oracle).current_dir(&f.root)
        .env_remove("LD_LIBRARY_PATH").args(args));
    let actual = f.succeeds("native", f.command("rustc").env("LUSTR_DENY_RUST_DRIVER", "1").args(args));
    assert_eq!(actual.stdout, expected.stdout);
    let unknown = f.invoke("absent", f.command("rustc").env("LUSTR_DENY_RUST_DRIVER", "1")
        .args(["--target=invalid-unknown-unknown", "--print=target-list", "--print=cfg"]));
    assert!(!unknown.status.success() && unknown.stdout.is_empty());
    f.source("sample.rs", "fn main() {}\n");
    let compile = f.invoke("codegen", f.command("rustc").env("LUSTR_DENY_RUST_DRIVER", "1")
        .args(["--edition=2024", "--target=wasm32-unknown-unknown", "sample.rs", "-o", "sample.wasm"]));
    assert!(!compile.status.success());
    assert!(!f.root.join("sample.wasm").exists());
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE and LUSTR_TEST_OUTPUT"]
fn cargo_native_pure_constants_bind_checked_inputs_without_certifying_ctfe() {
    let f = Fixture::new("pure-constant");
    f.source("Cargo.toml", "[package]\nname='client'\nversion='0.1.0'\nedition='2024'\n[workspace]\n[dependencies]\nlimits={path='limits'}\n");
    f.source("limits/Cargo.toml", "[package]\nname='limits'\nversion='0.1.0'\nedition='2024'\n");
    f.source("src/main.rs", "fn main() { let _ok = limits::fits(limits::MAX); }\n");
    let record = f.root.join("proofs");
    let compile = |op: &str| {
        let mut cmd = f.native_cargo();
        cmd.args([op, "--offline"]).env("LUST_DAEMON_IDLE", "120")
            .env("LUSTR_PROOF_PATH", &record).env("RUSTFLAGS", "--lustr-verify=pure");
        cmd
    };
    let mut prior = None;
    for (step, value) in [("initial", 20), ("edit", 21)] {
        f.source("limits/src/lib.rs", &format!(
            "#![no_std]\npub const MAX: u32 = 20 + {value};\npub fn fits(n: u32) -> bool {{ n <= MAX }}\n"));
        for op in ["check", "build"] {
            std::fs::write(&record, b"").unwrap();
            f.succeeds(&format!("{step}-{op}"), &mut compile(op));
            let rows = std::fs::read_to_string(&record).unwrap().lines()
                .map(|s| serde_json::from_str::<serde_json::Value>(s).unwrap()).collect::<Vec<_>>();
            assert_eq!(rows.len(), 2);
            assert_eq!(rows[0]["scalar_inputs"]["local"], 1);
            assert_eq!(rows[1]["scalar_inputs"]["imported"], 1);
            assert_eq!(rows[1]["dependencies"].as_array().unwrap().len(), 1);
            for row in &rows {
                assert_eq!(row["scalar_inputs"]["evaluator_verified"], false);
                assert_eq!(row["backend_verified"], false);
                assert_eq!(row["mode"], op);
            }
            if op == "build" {
                let fingerprint = rows[1]["dependencies"].clone();
                assert_ne!(prior.as_ref(), Some(&fingerprint));
                prior = Some(fingerprint);
                f.succeeds(&format!("{step}-run"), &mut Command::new(f.root.join("target/debug/client")));
            }
        }
    }
    let previous = std::fs::read(&record).unwrap();
    f.source("limits/src/lib.rs", "#![no_std]\npub const MAX: u32 = 1 / 0;\npub fn fits(n: u32) -> bool { n <= MAX }\n");
    for op in ["check", "build"] {
        let bad = f.invoke(&format!("invalid-{op}"), &mut compile(op));
        assert_eq!(bad.status.code(), Some(101));
        assert!(String::from_utf8_lossy(&bad.stderr).contains("zero"), "{bad:?}");
        assert_eq!(std::fs::read(&record).unwrap(), previous);
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn cargo_native_public_aliases_share_definitions_and_track_rebinding() {
    let f = Fixture::new("value-reexports");
    f.source("Cargo.toml", "[package]\nname='client'\nversion='0.1.0'\nedition='2024'\n[workspace]\n[dependencies]\nmodel={package='provider',path='provider'}\n");
    f.source("provider/Cargo.toml", "[package]\nname='provider'\nversion='0.1.0'\nedition='2024'\n");
    let provider = "#![no_std]\npub fn id(n:u32)->u32 { n }\npub use id as read;\n";
    let lib = "provider/src/lib.rs";
    f.source(lib, provider);
    let main = f.source("src/main.rs", "fn main() { println!(\"{}\", model::read(42)) }\n");
    let exe = f.root.join("target/debug/client");
    f.compare_library_readers("fn", "provider", "model", &main, &exe, b"42\n");

    let provider = format!("{provider}pub fn other(n:u32)->u32 {{ n ^ 1 }}\npub const KEY:u32=19;\npub use KEY as MASK;\n");
    let consumer = "fn main() { println!(\"{}\", model::read(57) ^ model::MASK) }\n";
    f.source(lib, &provider);
    f.source("src/main.rs", consumer);
    f.compare_library_readers("values", "provider", "model", &main, &exe, b"42\n");
    let rebound = provider.replace("use id", "use other");
    f.source(lib, &rebound);
    f.compare_library_readers("rebound", "provider", "model", &main, &exe, b"43\n");

    let bytes = std::fs::read(&exe).unwrap();
    f.source(lib, &rebound.replace("as read", "as changed"));
    for op in ["check", "build"] {
        let out = f.invoke(&format!("removed-{op}"), f.native_cargo().args([op, "--offline"]));
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(101), "{err}");
        assert!(err.contains("read"), "{err}");
        assert_eq!(std::fs::read(&exe).unwrap(), bytes);
    }
    f.source("src/main.rs", &consumer.replace("::read", "::changed"));
    f.compare_library_readers("repair", "provider", "model", &main, &exe, b"43\n");
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn cargo_native_public_aliases_keep_generic_record_identity() {
    let f = Fixture::new("type-reexports");
    f.source("Cargo.toml", "[package]\nname='client'\nversion='0.1.0'\nedition='2024'\n[workspace]\n[dependencies]\nmodel={package='provider',path='provider'}\n");
    f.source("provider/Cargo.toml", "[package]\nname='provider'\nversion='0.1.0'\nedition='2024'\n");
    let lib = "provider/src/lib.rs";
    let source = "#![no_std]\npub struct Payload<T> { pub field: T }\npub use Payload as Packet;\n";
    f.source(lib, source);
    let consumer = "use model::Packet;\nfn value(p: model::Payload<u32>) -> u32 { p.field }\nfn main() { println!(\"{}\", value(Packet { field: 42u32 })) }\n";
    let main = f.source("src/main.rs", consumer);
    let exe = f.root.join("target/debug/client");
    f.compare_library_readers("generic", "provider", "model", &main, &exe, b"42\n");
    f.source(lib, &source.replace("field", "renamed"));
    for op in ["check", "build"] {
        let out = f.invoke(&format!("invalid-{op}"), f.native_cargo().args([op, "--offline"]));
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(101), "{err}");
        assert!(err.contains("field"), "{err}");
    }
    f.source("src/main.rs", &consumer.replace("field", "renamed").replace("42u32", "43u32"));
    f.compare_library_readers("edit", "provider", "model", &main, &exe, b"43\n");
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn cargo_native_reexport_follows_original_constant_across_three_crates() {
    let f = Fixture::new("constant-forward");
    f.source("Cargo.toml", "[package]\nname='dep_program'\nversion='0.1.0'\nedition='2024'\n[workspace]\n[dependencies]\nprovider={path='provider'}\n");
    f.source("provider/Cargo.toml", "[package]\nname='provider'\nversion='0.1.0'\nedition='2024'\n[dependencies]\nvalue={path='../value'}\n");
    f.source("value/Cargo.toml", "[package]\nname='value'\nversion='0.1.0'\nedition='2024'\n");
    f.source("provider/src/lib.rs", "#![no_std]\npub use value::OFFSET;\n");
    let source = r#"
use std::future::Future;
use std::pin::pin;
use std::task::{Context, Poll, Waker};

fn mask(input: u16) -> u16 { input ^ 19 }

async fn evaluate() -> u16 {
    let input = std::future::ready(42).await;
    mask(input) ^ provider::OFFSET
}

fn main() {
    let mut task = pin!(evaluate());
    let mut context = Context::from_waker(Waker::noop());
    let Poll::Ready(value) = task.as_mut().poll(&mut context) else { unreachable!() };
    println!("{value}");
}
"#;
    let reader = f.source("src/main.rs", source);
    let sdk = std::env::var_os("LUSTR_TEST_ORACLE").unwrap();
    let mut prior = None;
    for (label, mask, key, expected) in [
        ("cold", 19, 13, b"52\n"), ("edit", 18, 13, b"53\n"),
        ("dependency", 18, 14, b"54\n"), ("second", 19, 14, b"55\n"),
    ] {
        if label != "dependency" {
            f.source("src/main.rs", &source.replace("input ^ 19", &format!("input ^ {mask}")));
        }
        if label == "cold" || label == "dependency" {
            f.source("value/src/lib.rs", &format!("#![no_std]\npub const OFFSET: u16 = {key};\n"));
        }
        let checked = f.succeeds(&format!("{label}-check"), f.native_cargo().args(["check", "--offline"]));
        assert!(!String::from_utf8_lossy(&checked.stderr).contains("unused dependency `provider`"));
        let built = f.succeeds(&format!("{label}-build"),
            f.native_cargo().args(["build", "--offline", "--message-format=json"]));
        let archive = cargo_library_archive(&built, "provider");
        let leaf = cargo_library_archive(&built, "value");
        let meta = archive.with_extension("rmeta");
        let identity = std::fs::read(&meta).unwrap()[24..40].to_vec();
        if let Some(last) = &prior { assert_eq!(last == &identity, label != "dependency"); }
        prior = Some(identity);
        let oracle = f.root.join("reader");
        f.succeeds(&format!("{label}-sdk"), Command::new(&sdk).env_remove("LD_LIBRARY_PATH")
            .arg("--edition=2024").arg(&reader)
            .arg("--extern").arg(format!("provider={}", archive.display()))
            .arg("--extern").arg(format!("provider={}", meta.display()))
            .arg("-L").arg(format!("dependency={}", leaf.parent().unwrap().display()))
            .arg("-o").arg(&oracle));
        for (who, exe) in [("native", f.root.join("target/debug/dep_program")), ("sdk", oracle)] {
            assert_eq!(f.succeeds(&format!("{label}-{who}-run"), &mut Command::new(exe)).stdout, expected);
        }
    }
    // Access through the public binding must not add the transitive
    // dependency to the client's extern prelude.
    f.source("src/main.rs", &source.replace("provider::OFFSET", "value::OFFSET"));
    let hidden = f.invoke("transitive-hidden", f.native_cargo().args(["check", "--offline"]));
    let error = String::from_utf8_lossy(&hidden.stderr);
    assert_eq!(hidden.status.code(), Some(101), "{error}");
    assert!(error.contains("value"), "{error}");
    f.source("src/main.rs", source);
    for (label, bad, word) in [
        ("private", "const OFFSET: u16 = 14;\npub fn read() -> u16 { OFFSET }", "OFFSET"),
        ("wrong", "pub const OFFSET: bool = true;", "bool"),
    ] {
        f.source("value/src/lib.rs", &format!("#![no_std]\n{bad}\n"));
        for op in ["check", "build"] {
            let out = f.invoke(&format!("{label}-{op}"), f.native_cargo().args([op, "--offline"]));
            let err = String::from_utf8_lossy(&out.stderr);
            assert_eq!(out.status.code(), Some(101), "{err}");
            assert!(err.contains(word), "{err}");
        }
    }
}

#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn cargo_native_library_calls_narrow_imports_from_wide_functions() {
    let f = Fixture::new("wide-client");
    f.source("Cargo.toml", "[package]\nname='consumer'\nversion='0.1.0'\nedition='2024'\n[workspace]\n[dependencies]\nprovider={path='provider'}\n[profile.dev]\ndebug=0\n");
    f.source("provider/Cargo.toml", "[package]\nname='provider'\nversion='0.1.0'\nedition='2024'\n[dependencies]\nleaf={path='../leaf'}\n");
    f.source("leaf/Cargo.toml", "[package]\nname='leaf'\nversion='0.1.0'\nedition='2024'\n");
    f.source("leaf/src/lib.rs", "#![no_std]\npub fn narrow(n: i16) -> i16 { n }\n");
    f.source("provider/src/lib.rs", "#![no_std]\nuse leaf::narrow;\npub fn wide() -> u64 { if narrow(-321) == -321 { 42 } else { 0 } }\n");
    let main = f.source("src/main.rs", "fn main() { println!(\"{}\", provider::wide()); }\n");
    f.succeeds("check", f.native_cargo().args(["check", "--offline"]));
    let built = f.succeeds("build", f.native_cargo().args(["build", "--offline", "--message-format=json"]));
    let archive = cargo_library_archive(&built, "provider");
    let leaf = cargo_library_archive(&built, "leaf");
    let oracle = f.root.join("independent");
    f.succeeds("sdk", Command::new(std::env::var_os("LUSTR_TEST_ORACLE").unwrap())
        .env_remove("LD_LIBRARY_PATH").arg("--edition=2024").arg(&main)
        .arg("--extern").arg(format!("provider={}", archive.display()))
        .arg("--extern").arg(format!("provider={}", archive.with_extension("rmeta").display()))
        .arg("-L").arg(format!("dependency={}", leaf.parent().unwrap().display()))
        .arg("-o").arg(&oracle));
    for (label, exe) in [("native", f.root.join("target/debug/consumer")), ("sdk-run", oracle)] {
        assert_eq!(f.succeeds(label, &mut Command::new(exe)).stdout, b"42\n");
    }
}

#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn cargo_native_multihop_exports_retain_identity_through_library_consumers() {
    let f = Fixture::new("multihop");
    for (dir, name, dependency) in [
        ("", "consumer", "[workspace]\n[dependencies]\nwrap={path='wrap'}"),
        ("wrap/", "wrap", "[dependencies]\napi={path='../bridge', package='bridge'}"),
        ("bridge/", "bridge", "[dependencies]\nbase={path='../leaf', package='leaf'}"),
        ("leaf/", "leaf", ""),
    ] {
        f.source(&format!("{dir}Cargo.toml"), &format!("[package]\nname='{name}'\nversion='0.1.0'\nedition='2024'\n{dependency}\n"));
    }
    f.source("bridge/src/lib.rs", "#![no_std]\npub use base::LIMIT as MAX;\n");
    f.source("wrap/src/lib.rs", "#![no_std]\npub use api::MAX as CAP;\npub fn current() -> u64 { api::MAX }\n");
    let main = f.source("src/main.rs", "fn main() { println!(\"{} {}\", wrap::CAP, wrap::current()); }\n");
    let sdk = std::env::var_os("LUSTR_TEST_ORACLE").unwrap();
    for (label, n) in [("first", 41), ("changed", 42)] {
        f.source("leaf/src/lib.rs", &format!("#![no_std]\npub const LIMIT: u64 = {n};\n"));
        f.succeeds(&format!("{label}-check"), f.native_cargo().args(["check", "--offline"]));
        let built = f.succeeds(&format!("{label}-build"),
            f.native_cargo().args(["build", "--offline", "--message-format=json"]));
        let err = String::from_utf8_lossy(&built.stderr);
        assert!(!err.contains("unused dependency"), "{err}");
        let wrap = cargo_library_archive(&built, "wrap");
        let leaf = cargo_library_archive(&built, "leaf");
        let bridge = cargo_library_archive(&built, "bridge");
        let reader = f.root.join("reader");
        f.succeeds(&format!("{label}-compile"), Command::new(&sdk).env_remove("LD_LIBRARY_PATH")
            .arg("--edition=2024").arg(&main)
            .arg("--extern").arg(format!("wrap={}", wrap.display()))
            .arg("--extern").arg(format!("wrap={}", wrap.with_extension("rmeta").display()))
            .arg("-L").arg(format!("dependency={}", bridge.parent().unwrap().display()))
            .arg("-L").arg(format!("dependency={}", leaf.parent().unwrap().display()))
            .arg("-o").arg(&reader));
        for (who, exe) in [("native", f.root.join("target/debug/consumer")), ("sdk", reader)] {
            assert_eq!(f.succeeds(&format!("{label}-{who}"), &mut Command::new(exe)).stdout,
                format!("{n} {n}\n").as_bytes());
        }
    }
    f.source("wrap/src/lib.rs", "#![no_std]\npub fn current() -> u64 { leaf::LIMIT }\n");
    for op in ["check", "build"] {
        let out = f.invoke(&format!("hidden-{op}"), f.native_cargo().args([op, "--offline"]));
        let error = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(101), "{error}");
        assert!(error.contains("leaf"), "{error}");
    }
}

#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn cargo_native_export_graph_preserves_generic_types_and_function_owners() {
    let f = Fixture::new("foreign-exports");
    f.source("Cargo.toml", "[package]\nname='app'\nversion='0.1.0'\nedition='2024'\n[workspace]\n[dependencies]\napi={path='api'}\n");
    f.source("api/Cargo.toml", "[package]\nname='api'\nversion='0.1.0'\nedition='2024'\n[dependencies]\nmodel={path='../model'}\n");
    f.source("model/Cargo.toml", "[package]\nname='model'\nversion='0.1.0'\nedition='2024'\n");
    f.source("model/src/lib.rs", r#"#![no_std]
pub struct Pair<T> { pub left: T, pub right: T }
pub fn mask(n: u64) -> u64 { n ^ 19 }
pub fn keep(n: u64) -> u64 { n }
"#);
    let main = f.source("src/main.rs", r#"fn pick(pair: api::Record<u64>) -> u64 { api::convert(pair.left) }
fn main() { println!("{}", pick(api::Record { left: 57, right: 2 })); }
"#);
    let sdk = std::env::var_os("LUSTR_TEST_ORACLE").unwrap();
    for (target, expected) in [("mask", b"42\n"), ("keep", b"57\n")] {
        f.source("api/src/lib.rs", &format!("#![no_std]\npub use model::Pair as Record;\npub use model::{target} as convert;\n"));
        f.succeeds(&format!("{target}-check"), f.native_cargo().args(["check", "--offline"]));
        let built = f.succeeds(&format!("{target}-build"),
            f.native_cargo().args(["build", "--offline", "--message-format=json"]));
        let archive = cargo_library_archive(&built, "api");
        let leaf = cargo_library_archive(&built, "model");
        let reader = f.root.join("independent");
        f.succeeds(&format!("{target}-compile"), Command::new(&sdk).env_remove("LD_LIBRARY_PATH")
            .arg("--edition=2024").arg(&main)
            .arg("--extern").arg(format!("api={}", archive.display()))
            .arg("--extern").arg(format!("api={}", archive.with_extension("rmeta").display()))
            .arg("-L").arg(format!("dependency={}", leaf.parent().unwrap().display())).arg("-o").arg(&reader));
        for (who, exe) in [("native", f.root.join("target/debug/app")), ("sdk", reader)] {
            assert_eq!(f.succeeds(&format!("{target}-{who}"), &mut Command::new(exe)).stdout, expected);
        }
    }
    f.source("src/main.rs", "fn main() { let x: api::Record<bool> = api::Record { left: 57, right: 2 }; }\n");
    for op in ["check", "build"] {
        let out = f.invoke(&format!("types-{op}"), f.native_cargo().args([op, "--offline"]));
        let error = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(101), "{error}");
        assert!(error.contains("bool"), "{error}");
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn cargo_native_initializers_bind_standard_and_core_providers() {
    let f = Fixture::new("initializer-inputs");
    f.source("Cargo.toml", "[workspace]\nmembers=['app','relay','provider']\nresolver='3'\n");
    for (name, dependency) in [
        ("app", "relay={path='../relay'}"),
        ("relay", "limits={package='provider',path='../provider'}"),
        ("provider", ""),
    ] {
        f.source(&format!("{name}/Cargo.toml"), &format!(
            "[package]\nname='{name}'\nversion='0.1.0'\nedition='2024'\n[dependencies]\n{dependency}\n"));
    }
    let reader = f.source("app/src/main.rs", "fn main() { println!(\"{}\", relay::MASK); }\n");
    f.source("relay/src/lib.rs", "pub const MASK: u64 = limits::KEY ^ 57;\n");
    let oracle = std::env::var_os("LUSTR_TEST_ORACLE").unwrap();
    let mut previous = None;
    for (label, prelude, key, expected) in [
        ("std", "", 19, b"42\n"), ("std-edit", "", 18, b"43\n"),
        ("core", "#![no_std]\n", 18, b"43\n"), ("core-edit", "#![no_std]\n", 21, b"44\n"),
        ("local", "", 17, b"45\n"),
    ] {
        if label == "local" {
            f.source("relay/src/lib.rs", "pub const MASK: u64 = 45;\n");
        }
        f.source("provider/src/lib.rs", &format!("{prelude}pub const KEY: u64 = {key};\n"));
        f.succeeds(&format!("{label}-check"), f.native_cargo().args(["check", "--offline", "--workspace"]));
        let built = f.succeeds(&format!("{label}-build"),
            f.native_cargo().args(["build", "--offline", "--workspace", "--message-format=json"]));
        let warnings = String::from_utf8_lossy(&built.stderr);
        assert!(!warnings.contains("unused dependency `relay`"), "{warnings}");
        assert_eq!(warnings.contains("unused dependency `limits`"), label == "local", "{warnings}");
        let archive = cargo_library_archive(&built, "relay");
        let provider = cargo_library_archive(&built, "provider");
        let metadata = archive.with_extension("rmeta");
        let facts = f.succeeds(&format!("{label}-dependencies"),
            Command::new(&oracle).env_remove("LD_LIBRARY_PATH").arg("-Zls=root").arg(&metadata));
        let used = String::from_utf8_lossy(&facts.stdout).lines().any(|line| line.starts_with("20 provider-"));
        assert_eq!(used, label != "local", "{label}");
        // The std-to-core edit changes only the provider identity. Folding
        // to identical bits must not hide a changed metadata dependency.
        let hash = std::fs::read(&metadata).unwrap()[24..40].to_vec();
        assert_ne!(previous.replace(hash.clone()), Some(hash), "{label}");
        let sdk = f.root.join("reader");
        f.succeeds(&format!("{label}-sdk"), Command::new(&oracle).env_remove("LD_LIBRARY_PATH")
            .arg("--edition=2024").arg(&reader)
            .arg("--extern").arg(format!("relay={}", archive.display()))
            .arg("--extern").arg(format!("relay={}", metadata.display()))
            .arg("-L").arg(format!("dependency={}", provider.parent().unwrap().display()))
            .arg("-o").arg(&sdk));
        for (who, exe) in [("native", f.root.join("target/debug/app")), ("sdk", sdk)] {
            assert_eq!(f.succeeds(&format!("{label}-{who}-run"), &mut Command::new(exe)).stdout, expected);
        }
    }
    f.source("provider/src/lib.rs", "pub const KEY: bool = true;\n");
    for (case, ty, expr) in [("bitwise", "u64", "limits::KEY ^ 57"), ("equality", "bool", "limits::KEY == 1")] {
        f.source("relay/src/lib.rs", &format!("pub const MASK: {ty} = {expr};\n"));
        for op in ["check", "build"] {
            let bad = f.invoke(&format!("invalid-{case}-{op}"), f.native_cargo().args([op, "--offline", "--workspace"]));
            let diagnostic = String::from_utf8_lossy(&bad.stderr);
            assert_eq!(bad.status.code(), Some(101), "{diagnostic}");
            assert!(diagnostic.contains("L0110") && diagnostic.contains(expr)
                && diagnostic.contains("bool") && diagnostic.contains("integer"), "{diagnostic}");
        }
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE and LUSTR_TEST_OUTPUT"]
fn driver_free_import_policy_follows_each_worker_request() {
    let f = Fixture::new("import-policy");
    f.source("libprovider.rmeta", "not-metadata");
    f.source("consumer.rs", "#![no_std]\npub fn run(value: u64) -> u64 { external::twice(value) }\n");
    for (label, pure) in [("pure", true), ("strict", false), ("pure-again", true)] {
        let mut cmd = f.command("rustc");
        cmd.args(["--edition=2024", "--crate-type=lib", "--crate-name=consumer",
                  "--emit=metadata", "--extern", "external=libprovider.rmeta", "consumer.rs"]);
        if pure {
            // Verification implies a native-only reader independently of
            // the caller's separate driver-denial environment variable.
            cmd.env_remove("LUSTR_DENY_RUST_DRIVER").arg("--lustr-verify=pure");
        } else {
            cmd.env("LUSTR_DENY_RUST_DRIVER", "1");
        }
        let result = f.invoke(label, &mut cmd);
        let error = String::from_utf8_lossy(&result.stderr);
        assert!(!result.status.success() && error.contains("Rust driver queries are disabled"), "{label}: {error}");
        assert!(!f.root.join("libconsumer.rmeta").exists());
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn native_pure_reservation_proves_both_sides_of_the_capacity_check() {
    let f = Fixture::new("proof-capacity");
    let record = f.root.join("proofs.jsonl");
    let archive = f.root.join("libbudget.rlib");
    let metadata = f.root.join("libbudget.rmeta");
    let reader = f.source("reader.rs", r#"
fn main() {
    for (cap, used, want, expected) in [
        (0, 0, 0, 0), (1, 2, 3, 2), (42, 40, 2, 42), (42, 41, 2, 41),
        (u64::MAX, u64::MAX - 1, 1, u64::MAX), (u64::MAX, 1, u64::MAX, 1),
    ] {
        assert_eq!(budget::allocate(cap, used, want), expected);
    }
}
"#);
    let sdk = std::env::var_os("LUSTR_TEST_ORACLE").unwrap();
    let exercise = |label: &str, body: &str, accepted: bool| {
        f.source("budget.rs", &format!("#![no_std]\npub fn allocate(cap: u64, used: u64, want: u64) -> u64 {{ {body} }}\n"));
        let before = [&record, &archive, &metadata].map(|path| std::fs::read(path).ok());
        for (operation, path) in [("metadata", &metadata), ("link", &archive)] {
            let out = f.invoke(&format!("{label}-{operation}"), f.command("rustc")
                .env("LUSTR_DENY_RUST_DRIVER", "1").env("LUSTR_PROOF_PATH", &record)
                .env("LUST_DAEMON_IDLE", "120")
                .args(["--edition=2024", "--crate-name=budget", "--crate-type=rlib", "-Cembed-bitcode=no",
                       "--lustr-verify=pure", "budget.rs", "-o"])
                .arg(path).arg(format!("--emit={operation}"))
                .args((operation == "link").then_some("-Zembed-metadata=yes")));
            let errors = String::from_utf8_lossy(&out.stderr);
            assert_eq!(out.status.success(), accepted, "{label} {operation}: {errors}");
            if !accepted {
                assert!(errors.contains("verification failed"), "{label}: {errors}");
                assert_eq!(before, [&record, &archive, &metadata].map(|p| std::fs::read(p).ok()));
            }
        }
        if accepted {
            let exe = f.root.join("oracle");
            f.succeeds(&format!("{label}-check-reader"), Command::new(&sdk).env_remove("LD_LIBRARY_PATH")
                .arg("--edition=2024").arg(&reader).arg("--extern").arg(format!("budget={}", metadata.display()))
                .arg("--emit=metadata").arg("-o").arg(exe.with_extension("rmeta")));
            f.succeeds(&format!("{label}-consumer"), Command::new(&sdk).env_remove("LD_LIBRARY_PATH")
                .arg("--edition=2024").arg(&reader).arg("--extern").arg(format!("budget={}", archive.display()))
                .arg("-o").arg(&exe));
            f.succeeds(&format!("{label}-run"), &mut Command::new(exe));
        }
    };
    exercise("reserve", "if used > cap { return used; } if want <= cap - used { used + want } else { used }", true);
    for (label, body) in [
        ("underflow", "if want <= cap - used { used + want } else { used }"),
        ("reversed", "if used > cap { return used; } if want > cap - used { used + want } else { used }"),
        ("other", "if used > cap { return used; } if used <= cap - used { used + want } else { used }"),
        ("too-late", "let sum = used + want; if used > cap { return used; } if want <= cap - used { sum } else { used }"),
        ("one-sided", "if used > cap { return used; } if want <= cap - used { used + want } else { want + used }"),
        ("bypass", "if used > cap { return used; } if cap == 0 || want <= cap - used { used + want } else { used }"),
        ("stale", "if used > cap { return used; } let mut room = cap - used; room = cap; if want <= room { used + want } else { used }"),
        ("signed", "if used > cap { return used; } if want <= cap - used { (used as i64 + want as i64) as u64 } else { used }"),
    ] {
        exercise(label, body, false);
    }
    exercise("repair", "if cap < want { return used; } if cap - want >= used { want + used } else { used }", true);
    assert_eq!(std::fs::read_to_string(&record).unwrap().lines().count(), 4);
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn cargo_native_array_fields_keep_element_and_length_across_edits() {
    let f = Fixture::new("array-records");
    f.source("Cargo.toml", "[package]\nname='client'\nversion='0.1.0'\nedition='2024'\n[workspace]\n[dependencies]\nmodel={package='provider',path='provider'}\n");
    f.source("provider/Cargo.toml", "[package]\nname='provider'\nversion='0.1.0'\nedition='2024'\n");
    let lib = "provider/src/lib.rs";
    let source = "#![no_std]\npub struct Vault { pub rows: [Row<u32>; 1] }\npub struct Row<T> { pub data: [T; 2] }\n";
    f.source(lib, source);
    let client = r#"use model::{Row, Vault};
fn read(v: Vault) -> u32 { v.rows[0].data[1] }
fn main() {
    let v = Vault { rows: [Row { data: [19u32, 42u32] }] };
    println!("{}", read(v));
}
"#;
    let main = f.source("src/main.rs", client);
    let exe = f.root.join("target/debug/client");
    f.compare_library_readers("initial", "provider", "model", &main, &exe, b"42\n");

    let mismatch = |label: &str| {
        for op in ["check", "build"] {
            let out = f.invoke(&format!("{label}-{op}"), f.native_cargo().args([op, "--offline"]));
            let err = String::from_utf8_lossy(&out.stderr);
            assert_eq!(out.status.code(), Some(101), "{err}");
            assert!(err.contains("src/main.rs") && err.contains("mismatch"), "{err}");
        }
    };
    let larger = source.replace("T; 2", "T; 3");
    f.source(lib, &larger);
    mismatch("length");
    let longer = client.replace("42u32]", "42u32, 43u32]").replace("data[1]", "data[2]");
    f.source("src/main.rs", &longer);
    f.compare_library_readers("length-repair", "provider", "model", &main, &exe, b"43\n");
    f.source(lib, &larger.replace("Row<u32>", "Row<u64>"));
    mismatch("element");
    f.source("src/main.rs", &longer.replace("u32", "u64").replace("43u64", "4294967297u64"));
    f.compare_library_readers("element-repair", "provider", "model", &main, &exe, b"4294967297\n");
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn cargo_native_infers_guarded_library_arithmetic_without_granting_a_proof() {
    let f = Fixture::new("inferred-budget");
    f.source("Cargo.toml", "[package]\nname='client'\nversion='0.1.0'\nedition='2024'\n[workspace]\n[dependencies]\nmodel={package='budget',path='budget'}\n");
    f.source("budget/Cargo.toml", "[package]\nname='budget'\nversion='0.1.0'\nedition='2024'\n");
    let lib = "budget/src/lib.rs";
    let initial = "#![no_std]\npub fn identity(value: u64) -> u64 { value }\n";
    f.source(lib, initial);
    let main = f.source("src/main.rs", "fn main() { println!(\"{}\", model::identity(7)); }\n");
    let exe = f.root.join("target/debug/client");
    f.compare_library_readers("plain", "budget", "model", &main, &exe, b"7\n");

    let provider = format!("{initial}{}", r#"pub fn allocate(limit: u64, used: u64, charge: u64) -> u64 {
    if used > limit { return identity(used); }
    if charge <= limit - used { used + charge } else { used }
}
pub fn share(n: u64, d: u64) -> u64 { if d == 0 { 0 } else { n / d } }
"#);
    f.source(lib, &provider);
    f.source("src/main.rs", r#"fn main() {
    println!("{}", model::allocate(42, 21, 21));
    println!("{}", model::allocate(42, 43, 1));
    println!("{}", model::share(9, 0));
    println!("{}", model::share(9, 3));
}
"#);
    let expected = b"42\n43\n0\n3\n";
    f.compare_library_readers("inferred", "budget", "model", &main, &exe, expected);
    for (label, invalid) in [
        ("wrong-guard", provider.replace("charge <=", "charge >")),
        ("unsafe-divisor", provider.replace("d == 0", "d != 0")),
    ] {
        f.source(lib, &invalid);
        for op in ["check", "build"] {
            let result = f.invoke(&format!("{label}-{op}"), f.native_cargo().args([op, "--offline"]));
            let err = String::from_utf8_lossy(&result.stderr);
            assert_eq!(result.status.code(), Some(101), "{err}");
            assert!(err.contains("body operation or applicable lint completion"), "{err}");
        }
        f.source(lib, &provider);
        f.compare_library_readers(&format!("{label}-repair"), "budget", "model", &main, &exe, expected);
    }

    // Even when both ordinary and explicit builds use the same IR proof
    // rules, only an explicitly verified provider may grant import authority.
    let proof = f.root.join("proofs");
    let metadata = f.root.join("libbudget.rmeta");
    let direct = || {
        let mut cmd = f.command("rustc");
        cmd.env("LUSTR_DENY_RUST_DRIVER", "1").env("LUSTR_PROOF_PATH", &proof)
            .env("LUST_DAEMON_IDLE", "120")
            .args(["--edition=2024", "--crate-type=rlib", "--emit=metadata"]);
        cmd
    };
    f.succeeds("ordinary", direct().args(["--crate-name=budget", "budget/src/lib.rs", "-o"]).arg(&metadata));
    assert!(!proof.exists());
    f.source("relay.rs", "#![no_std]\npub fn relay(n: u64) -> u64 { budget::share(n, 2) }\n");
    let consumer = || {
        let mut cmd = direct();
        cmd.args(["--lustr-verify=pure", "relay.rs", "--extern"]).arg(format!("budget={}", metadata.display()));
        cmd
    };
    let denied = f.invoke("missing-grant", &mut consumer());
    let err = String::from_utf8_lossy(&denied.stderr);
    assert!(!denied.status.success() && err.contains("requires a current proof"), "{err}");
    assert!(!f.root.join("librelay.rmeta").exists() && !proof.exists());
    f.succeeds("explicit", direct().args(["--lustr-verify=pure", "--crate-name=budget", "budget/src/lib.rs", "-o"]).arg(&metadata));
    f.succeeds("admitted", &mut consumer());
    assert!(f.root.join("librelay.rmeta").is_file());
    assert_eq!(std::fs::read_to_string(proof).unwrap().lines().count(), 2);
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn cargo_native_file_module_reexports_keep_identity_and_invalidate_both_readers() {
    let f = Fixture::new("file-module-provider");
    f.source("Cargo.toml", "[package]\nname='client'\nversion='0.1.0'\nedition='2024'\n[workspace]\n[dependencies]\nmodel={package='policy',path='policy'}\n");
    f.source("policy/Cargo.toml", "[package]\nname='policy'\nversion='0.1.0'\nedition='2024'\n");
    let root = "#![no_std]\nmod budget;\nmod limits;\npub use budget::allocate;\npub use limits::allocate as reserve;\npub fn forward(value: u64) -> u64 { allocate(value) }\n";
    f.source("policy/src/lib.rs", root);
    let budget = "policy/src/budget.rs";
    let child = "pub fn allocate(value: u64) -> u64 { value ^ 19 }\r\n";
    f.source(budget, child);
    f.source("policy/src/limits.rs", "pub fn allocate(value: u64) -> u64 { value ^ 17 }\n");
    let app = "fn main() { println!(\"{} {} {}\", model::allocate(57), model::reserve(57), model::forward(57)); }\n";
    let main = f.source("src/main.rs", app);
    let exe = f.root.join("target/debug/client");
    f.compare_library_readers("initial", "policy", "model", &main, &exe, b"42 40 42\n");
    f.source(budget, &child.replace("19", "18"));
    f.compare_library_readers("edited", "policy", "model", &main, &exe, b"43 40 43\n");
    for (label, invalid) in [
        ("private", app.replace("model::allocate", "model::budget::allocate")),
        ("wrong", app.replace("model::reserve(57)", "model::reserve(false)")),
    ] {
        f.source("src/main.rs", &invalid);
        for op in ["check", "build"] {
            let result = f.invoke(&format!("{label}-{op}"), f.native_cargo().args([op, "--offline"]));
            assert_eq!(result.status.code(), Some(101), "{label}-{op}");
        }
    }
    f.source("src/main.rs", app);
    f.source(budget, child);
    f.compare_library_readers("repaired", "policy", "model", &main, &exe, b"42 40 42\n");
    let direct = || {
        let mut cmd = f.command("rustc");
        cmd.env("LUSTR_DENY_RUST_DRIVER", "1")
            .args(["--crate-type=rlib", "--edition=2024", "--lustr-verify=pure", "--crate-name=policy",
                   "--emit=metadata", "policy/src/lib.rs", "-o"]);
        cmd
    };
    let metadata = f.root.join("libpolicy.rmeta");
    let alias = f.invoke("input-alias", direct().arg(budget));
    assert!(!alias.status.success() && String::from_utf8_lossy(&alias.stderr).contains("also a compiler input"));
    let sink = f.invoke("proof-alias", direct().arg(&metadata).env("LUSTR_PROOF_PATH", f.root.join(budget)));
    assert!(!sink.status.success() && String::from_utf8_lossy(&sink.stderr).contains("verification record aliases"));
    assert_eq!(std::fs::read_to_string(f.root.join(budget)).unwrap(), child);
    let proofs = f.root.join("proofs");
    f.succeeds("verified", direct().arg(&metadata).env("LUSTR_PROOF_PATH", &proofs));
    let row: serde_json::Value = serde_json::from_slice(&std::fs::read(proofs).unwrap()).unwrap();
    assert_eq!(row["functions"], 3);
    assert_eq!(row["module_sources"].as_array().unwrap().len(), 2);
    assert_eq!(row["backend_verified"], false);
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn cargo_native_public_file_modules_are_namespaces_not_root_bindings() {
    let f = Fixture::new("public-file-modules");
    f.source("Cargo.toml", "[package]\nname='client'\nversion='0.1.0'\nedition='2024'\n[workspace]\n[dependencies]\nmodel={package='policy',path='policy'}\n");
    f.source("policy/Cargo.toml", "[package]\nname='policy'\nversion='0.1.0'\nedition='2024'\n");
    let lib = "policy/src/lib.rs";
    let root = "#![no_std]\npub mod storage;\npub mod compute;\npub use storage::grant as reserve;\n";
    f.source(lib, root);
    f.source("policy/src/storage.rs", "fn mask(x: u64) -> u64 { x ^ 19 }\npub fn grant(x: u64) -> u64 { mask(x) }\n");
    f.source("policy/src/compute.rs", "pub fn grant(x: u64) -> u64 { x ^ 18 }\n");
    let app = r#"fn main() {
    println!("{} {} {}", model::storage::grant(57), model::compute::grant(57), model::reserve(57));
}
"#;
    let main = f.source("src/main.rs", app);
    let exe = f.root.join("target/debug/client");
    f.compare_library_readers("both", "policy", "model", &main, &exe, b"42 43 42\n");
    let oracle = std::env::var_os("LUSTR_TEST_ORACLE").unwrap();
    let metadata = std::fs::read_to_string(f.root.join("both-check.stdout")).unwrap().lines().find_map(|line| {
        let artifact: serde_json::Value = serde_json::from_str(line).ok()?;
        if artifact["reason"] != "compiler-artifact" || artifact["target"]["name"] != "policy" { return None; }
        artifact["filenames"].as_array()?.iter().filter_map(|p| p.as_str())
            .find(|p| p.ends_with(".rmeta")).map(PathBuf::from)
    }).expect("checked policy metadata");
    for (label, path, code) in [("root", "grant", "E0425"), ("private", "storage::mask", "E0603"),
                                ("missing", "compute::mask", "E0425")] {
        f.source("src/main.rs", &app.replace("storage::grant", path));
        for op in ["check", "build"] {
            let result = f.invoke(&format!("{label}-{op}"), f.native_cargo().args([op, "--offline"]));
            assert_eq!(result.status.code(), Some(101), "{label}-{op}");
        }
        let result = f.invoke(&format!("{label}-sdk"), Command::new(&oracle).current_dir(&f.root).env_remove("LD_LIBRARY_PATH")
            .args(["--edition=2024", "--emit=metadata", "--extern"]).arg(format!("model={}", metadata.display())).arg(&main));
        let err = String::from_utf8_lossy(&result.stderr);
        assert!(!result.status.success() && err.contains(code), "{label} {err}");
    }
    f.source("src/main.rs", app);
    f.source(lib, &root.replace("pub mod storage", "mod storage"));
    for op in ["check", "build"] {
        let result = f.invoke(&format!("visibility-{op}"), f.native_cargo().args([op, "--offline"]));
        assert_eq!(result.status.code(), Some(101), "visibility-{op}");
    }
    f.source("src/main.rs", &app.replace("storage::grant", "reserve"));
    f.compare_library_readers("alias", "policy", "model", &main, &exe, b"42 43 42\n");
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn cargo_native_checks_unsafe_permissions_through_edits_and_proof_requests() {
    let f = Fixture::new("unsafe-permissions");
    let oracle = std::env::var_os("LUSTR_TEST_ORACLE").expect("independent LUSTR_TEST_ORACLE");
    f.source("Cargo.toml", "[package]\nname='permissions'\nversion='0.1.0'\nedition='2024'\n[workspace]\n");
    let main = "src/main.rs";
    let original = "fn get() -> u64 { 42 } fn main() { println!(\"{}\", get()); }";
    f.source(main, original);
    let cargo = || {
        let mut cmd = f.native_cargo();
        cmd.env("LUST_DAEMON_IDLE", "120").env("CARGO_PROFILE_DEV_DEBUG", "0");
        cmd
    };
    f.succeeds("lock", cargo().args(["generate-lockfile", "--offline"]));
    let run = |label: &str| {
        let out = f.succeeds(label, cargo().args(["run", "--frozen"]));
        assert_eq!(out.stdout, b"42\n");
    };
    run("initial");
    // Run the original scalar dereference in both compilers. The separate
    // negative capability probe uses exactly this body under forbid.
    let probe = include_str!("../compiler/native/tests/capabilities/rejected-unsafe.rs");
    let (_, allowed) = probe.split_once("\n#![forbid(unsafe_code)]\n").unwrap();
    f.source(main, allowed);
    let accepted = f.succeeds("raw-read", cargo().args(["run", "--frozen"]));
    let independent = f.succeeds("raw-read-sdk", f.command("cargo").env("RUSTC", &oracle)
        .env("CARGO_TARGET_DIR", f.root.join("sdk")).args(["run", "--frozen"]));
    assert_eq!(independent.stdout, b"1\n");
    assert_eq!(accepted.stdout, independent.stdout);
    let previous = std::fs::read(f.root.join("target/debug/permissions")).unwrap();
    let qualified = format!("unsafe {original}");
    for (name, source, expected) in [
        ("forbid-read", probe, "unsafe"),
        ("qualifier-only", qualified.as_str(), "E0133"),
        ("deref", "fn load(p: *const u64) -> u64 { *p } fn main() {}", "E0133"),
        ("const-write", "fn bad(mut p: *const u64) { unsafe { *p = 1; } } fn main() {}", "E0594"),
        ("const-borrow", "fn bad(mut p: *const u64) { unsafe { let _r = &mut *p; } } fn main() {}", "E0596"),
        ("scope", "unsafe fn g() {} fn main() { unsafe { g(); } g(); }", "E0133"),
        ("alias", "unsafe fn g() {} use g as f; fn main() { f(); }", "E0133"),
        ("pointer", "unsafe fn g() {} fn main() { let _f: fn() = g; }", "unsafe function"),
        ("item", "#[deny(unsafe_code)] unsafe fn g() {} fn main() {}", "unsafe"),
        ("body", "#[deny(unsafe_code)] fn main() { let _ = unsafe { 42 }; }", "unsafe"),
        ("statement", "fn main() { #[deny(unsafe_code)] let _ = unsafe { 42 }; }", "unsafe"),
        ("inner", "fn main() { { #![deny(unsafe_code)] let _ = unsafe { 42 }; } }", "unsafe"),
        ("module", "#[deny(unsafe_code)] mod m { pub fn f() { let _ = unsafe { 42 }; } } fn main() { m::f(); }", "unsafe"),
    ] {
        f.source(main, source);
        let invalid = f.invoke(name, cargo().args(["build", "--frozen"]));
        let stderr = String::from_utf8_lossy(&invalid.stderr);
        assert_eq!(invalid.status.code(), Some(101), "{name}: {stderr}");
        assert!(stderr.contains(expected) && !stderr.contains("panicked"), "{name}: {stderr}");
        if name == "forbid-read" {
            assert_eq!(std::fs::read(f.root.join("target/debug/permissions")).unwrap(), previous);
            f.source(main, allowed);
            assert_eq!(f.succeeds("read-restored", cargo().args(["run", "--frozen"])).stdout, b"1\n");
            f.source(main, source);
        }
        let sdk = f.invoke(&format!("oracle-{name}"), Command::new(&oracle)
            .args(["--edition=2024", "--emit=metadata"]).arg(f.root.join(main)).arg("-o").arg(f.root.join("oracle.rmeta")));
        assert!(!sdk.status.success(), "{name}");
        if expected.starts_with('E') {
            assert!(String::from_utf8_lossy(&sdk.stderr).contains(expected), "{name}");
        }
    }
    f.source(main, "fn store(p: *mut u64) { unsafe { *p = 42; } } fn main() { let mut n = 0u64; store(&mut n); println!(\"{}\", n); }");
    run("mutable");
    f.source(main, "unsafe fn get() -> u64 { 42 } fn main() { println!(\"{}\", unsafe { get() }); }");
    run("explicit");
    f.source(main, original);
    run("repaired");
    let log = f.root.join("proofs");
    for (label, source) in [
        ("unsafe-block", "fn main() { let _ = unsafe { 42u64 }; }"),
        ("unsafe-fn", "unsafe fn get() -> u64 { 42 } fn main() {}"),
    ] {
        f.source(main, source);
        let out = f.invoke(label, cargo().args(["check", "--frozen"])
            .env("CARGO_ENCODED_RUSTFLAGS", "--lustr-verify=pure").env("LUSTR_PROOF_PATH", &log));
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(101), "{label}: {stderr}");
        assert!(stderr.contains("unsafe code requires an explicit memory and effect contract"), "{label}: {stderr}");
        assert!(!log.exists());
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn cargo_native_constant_modules_keep_qualified_names_and_checked_initializers() {
    let f = Fixture::new("constant-modules");
    f.source("Cargo.toml", "[package]\nname='client'\nversion='0.1.0'\nedition='2024'\n[workspace]\n[dependencies]\nmodel={package='policy',path='policy'}\n");
    f.source("policy/Cargo.toml", "[package]\nname='policy'\nversion='0.1.0'\nedition='2024'\n");
    let lib = "#![no_std]\npub mod storage;\nmod network;\npub use network::LIMIT as RATE;\npub const LIMIT: u64 = 1;\n";
    f.source("policy/src/lib.rs", lib);
    let storage = "policy/src/storage.rs";
    let initial = "const BASE: u64 = 19;\n/// Local limit.\npub const LIMIT: u64 = BASE + 1;\n";
    f.source(storage, initial);
    f.source("policy/src/network.rs", "pub const LIMIT: u64 = 21;\n");
    let app = "fn main() { println!(\"{} {} {}\", model::storage::LIMIT, model::RATE, model::LIMIT); }\n";
    let main = f.source("src/main.rs", app);
    let exe = f.root.join("target/debug/client");
    f.compare_library_readers("initial", "policy", "model", &main, &exe, b"20 21 1\n");
    f.source(storage, &initial.replace("19", "41"));
    f.compare_library_readers("edited", "policy", "model", &main, &exe, b"42 21 1\n");
    let metadata = std::fs::read_to_string(f.root.join("edited-check.stdout")).unwrap().lines().find_map(|line| {
        let artifact: serde_json::Value = serde_json::from_str(line).ok()?;
        if artifact["reason"] != "compiler-artifact" || artifact["target"]["name"] != "policy" { return None; }
        artifact["filenames"].as_array()?.iter().filter_map(|p| p.as_str()).find(|p| p.ends_with(".rmeta")).map(PathBuf::from)
    }).expect("checked policy metadata");
    let oracle = std::env::var_os("LUSTR_TEST_ORACLE").unwrap();
    for (label, path) in [("private", "storage::BASE"), ("hidden", "network::LIMIT"), ("missing", "storage::RATE")] {
        f.source("src/main.rs", &app.replace("storage::LIMIT", path));
        for op in ["check", "build"] {
            let result = f.invoke(&format!("{label}-{op}"), f.native_cargo().args([op, "--offline"]));
            assert_eq!(result.status.code(), Some(101), "{label}-{op}");
            assert!(!String::from_utf8_lossy(&result.stderr).contains("panicked"));
        }
        let result = f.invoke(&format!("{label}-sdk"), Command::new(&oracle).current_dir(&f.root).env_remove("LD_LIBRARY_PATH")
            .args(["--edition=2024", "--emit=metadata", "--extern"]).arg(format!("model={}", metadata.display())).arg(&main));
        assert!(!result.status.success() && String::from_utf8_lossy(&result.stderr).contains(if label=="missing" { "E0425" } else { "E0603" }));
    }
    f.source("src/main.rs", app);
    f.source(storage, &initial.replace("19", "false"));
    for op in ["check", "build"] {
        let invalid = f.invoke(&format!("wrong-type-{op}"), f.native_cargo().args([op, "--offline"]));
        assert_eq!(invalid.status.code(), Some(101));
    }
    f.source(storage, initial);
    f.source("policy/src/lib.rs", &format!("{lib}pub struct Count<T> {{ pub n: T }}\n"));
    f.source("src/main.rs", "fn main() { let item = model::Count { n: model::storage::LIMIT }; println!(\"{}\", item.n + model::RATE + model::LIMIT); }\n");
    f.compare_library_readers("with-record", "policy", "model", &main, &exe, b"42\n");
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn cargo_native_generic_records_preserve_defining_module_and_field_targets() {
    let f = Fixture::new("record-modules");
    f.source("Cargo.toml", "[package]\nname='client'\nversion='0.1.0'\nedition='2024'\n[workspace]\n[dependencies]\nmodel={package='policy',path='policy'}\n");
    f.source("policy/Cargo.toml", "[package]\nname='policy'\nversion='0.1.0'\nedition='2024'\n");
    let lib = "policy/src/lib.rs";
    let root = "#![no_std]\npub mod storage;\nmod network;\npub use network::Quota as Rate;\npub struct Quota<T> { pub value: T }\n";
    let storage = "policy/src/storage.rs";
    let fields = "pub struct Pair<T> { pub disk: Quota<T>, pub link: crate::network::Quota<T> }\npub struct Quota<T> { pub value: T }\n";
    f.source(lib, root);
    f.source(storage, fields);
    f.source("policy/src/network.rs", "pub struct Quota<T> { pub value: T }\n");
    let app = r#"use model::storage::Pair;
fn sum(pair: Pair<u32>, local: model::Quota<u32>) -> u32 {
    pair.disk.value + pair.link.value + local.value
}
fn main() {
    let disk = model::storage::Quota { value: 20u32 };
    let link = model::Rate { value: 21u32 };
    let local = model::Quota { value: 1u32 };
    println!("{}", sum(Pair { disk: disk, link: link }, local));
}
"#;
    let main = f.source("src/main.rs", app);
    let exe = f.root.join("target/debug/client");
    f.compare_library_readers("initial", "policy", "model", &main, &exe, b"42\n");
    let oracle = std::env::var_os("LUSTR_TEST_ORACLE").unwrap();
    let metadata = std::fs::read_to_string(f.root.join("initial-check.stdout")).unwrap().lines().find_map(|line| {
        let artifact: serde_json::Value = serde_json::from_str(line).ok()?;
        if artifact["reason"] != "compiler-artifact" || artifact["target"]["name"] != "policy" { return None; }
        artifact["filenames"].as_array()?.iter().filter_map(|p| p.as_str()).find(|p| p.ends_with(".rmeta")).map(PathBuf::from)
    }).expect("checked policy metadata");
    for (label, invalid, code) in [
        ("swapped", app.replace("disk: disk, link: link", "disk: link, link: disk"), "E0308"),
        ("hidden", app.replace("model::Rate", "model::network::Quota"), "E0603"),
        ("shadow", app.replace("model::storage::Quota", "model::Quota"), "E0308"),
    ] {
        f.source("src/main.rs", &invalid);
        for op in ["check", "build"] {
            let out = f.invoke(&format!("{label}-{op}"), f.native_cargo().args([op, "--offline"]));
            let err = String::from_utf8_lossy(&out.stderr);
            assert_eq!(out.status.code(), Some(101), "{label}-{op}: {err}");
            assert!(!err.contains("panicked") && err.contains("src/main.rs"), "{err}");
        }
        let out = f.invoke(&format!("{label}-sdk"), Command::new(&oracle).current_dir(&f.root).env_remove("LD_LIBRARY_PATH")
            .args(["--edition=2024", "--emit=metadata", "--extern"]).arg(format!("model={}", metadata.display())).arg(&main));
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success() && err.contains(code) && !err.contains("panicked"), "{label}: {err}");
    }
    f.source("src/main.rs", app);
    f.source(storage, &fields.replace("disk: Quota<T>", "disk: crate::Quota<T>"));
    for op in ["check", "build"] {
        let out = f.invoke(&format!("rebound-{op}"), f.native_cargo().args([op, "--offline"]));
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(101), "{err}");
        assert!(!err.contains("panicked") && err.contains("src/main.rs"), "{err}");
    }
    f.source("src/main.rs", &app.replace("model::storage::Quota", "model::Quota").replace("20u32", "21u32"));
    f.compare_library_readers("repaired", "policy", "model", &main, &exe, b"43\n");
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn cargo_native_record_visibility_follows_the_defining_module() {
    let f = Fixture::new("record-visibility");
    f.source("Cargo.toml", "[package]\nname='client'\nversion='0.1.0'\nedition='2024'\n[workspace]\n[dependencies]\nmodel={package='policy',path='policy'}\n");
    f.source("policy/Cargo.toml", "[package]\nname='policy'\nversion='0.1.0'\nedition='2024'\n");
    let root = "#![no_std]\nmod auth;\npub use auth::Grant;\n/// Checked request.\npub struct Request<T> {\n    /// Selected authority.\n    pub grant: Grant<T>,\n}\n";
    f.source("policy/src/lib.rs", root);
    let auth = "policy/src/auth.rs";
    let initial = "/** Ownership information. */\npub struct Grant<T> {\n    /// Bytes owned.\n    pub value: T,\n    /// Allocation slot.\n    pub slot: u64,\n}\n";
    f.source(auth, initial);
    let app = r#"fn main() {
    let request = model::Request { grant: model::Grant { value: 40u64, slot: 2u64 } };
    println!("{}", request.grant.value + request.grant.slot);
}
"#;
    let main = f.source("src/main.rs", app);
    let exe = f.root.join("target/debug/client");
    f.compare_library_readers("open", "policy", "model", &main, &exe, b"42\n");
    f.source(auth, &initial.replace("pub slot", "slot"));
    let public_access = "fn amount(request: model::Request<u64>) -> u64 { request.grant.value }\nfn main() { println!(\"{}\", 7u64); }\n";
    f.source("src/main.rs", public_access);
    f.compare_library_readers("restricted", "policy", "model", &main, &exe, b"7\n");
    let metadata = std::fs::read_to_string(f.root.join("restricted-check.stdout")).unwrap().lines().find_map(|line| {
        let artifact: serde_json::Value = serde_json::from_str(line).ok()?;
        if artifact["reason"] != "compiler-artifact" || artifact["target"]["name"] != "policy" { return None; }
        artifact["filenames"].as_array()?.iter().filter_map(|p| p.as_str()).find(|p| p.ends_with(".rmeta")).map(PathBuf::from)
    }).expect("checked policy metadata");
    let oracle = std::env::var_os("LUSTR_TEST_ORACLE").unwrap();
    for (label, invalid, code) in [
        ("read", public_access.replace(".value", ".slot"), "E0616"),
        ("construct", app.replace("request.grant.value + request.grant.slot", "request.grant.value"), "E0451"),
    ] {
        f.source("src/main.rs", &invalid);
        for op in ["check", "build"] {
            let out = f.invoke(&format!("{label}-{op}"), f.native_cargo().args([op, "--offline"]));
            let err = String::from_utf8_lossy(&out.stderr);
            assert_eq!(out.status.code(), Some(101), "{label}-{op}: {err}");
            assert!(err.contains("private") && err.contains("slot") && !err.contains("panicked"), "{err}");
        }
        let out = f.invoke(&format!("{label}-sdk"), Command::new(&oracle).current_dir(&f.root).env_remove("LD_LIBRARY_PATH")
            .args(["--edition=2024", "--emit=metadata", "--extern"]).arg(format!("model={}", metadata.display())).arg(&main));
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success() && err.contains(code) && !err.contains("panicked"), "{label}: {err}");
    }
    f.source(auth, initial);
    f.source("src/main.rs", app);
    f.compare_library_readers("repaired", "policy", "model", &main, &exe, b"42\n");
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn cargo_native_unit_enums_keep_variants_ownership_and_discriminants() {
    let f = Fixture::new("unit-enums");
    f.source("Cargo.toml", "[package]\nname='client'\nversion='0.1.0'\nedition='2024'\n[workspace]\n[dependencies]\nmodel={package='policy',path='policy'}\n");
    f.source("policy/Cargo.toml", "[package]\nname='policy'\nversion='0.1.0'\nedition='2024'\n");
    let root = "#![no_std]\nmod decision;\npub use decision::Placement as Choice;\npub struct Request { pub site: decision::Placement }\npub enum State { Local, Peer }\n";
    f.source("policy/src/lib.rs", root);
    let path = "policy/src/decision.rs";
    let initial = "/// Selected execution site.\npub enum Placement {\n    /// On this machine.\n    Local, Peer,\n}\n";
    f.source(path, initial);
    let app = r#"use model::Choice;
fn score(request: model::Request) -> u32 {
    match request.site { Choice::Local => 7, Choice::Peer => 41 }
}
fn main() {
    let request = model::Request { site: Choice::Peer };
    println!("{} {} {}", score(request), Choice::Peer as u32, model::State::Peer as u32);
}
"#;
    let main = f.source("src/main.rs", app);
    let exe = f.root.join("target/debug/client");
    f.compare_library_readers("initial", "policy", "model", &main, &exe, b"41 1 1\n");
    f.source(path, &initial.replace("Local, Peer", "Peer, Local"));
    f.compare_library_readers("reordered", "policy", "model", &main, &exe, b"41 0 1\n");
    let oracle = std::env::var_os("LUSTR_TEST_ORACLE").unwrap();
    let metadata = std::fs::read_to_string(f.root.join("reordered-check.stdout")).unwrap().lines().find_map(|line| {
        let artifact: serde_json::Value = serde_json::from_str(line).ok()?;
        if artifact["reason"] != "compiler-artifact" || artifact["target"]["name"] != "policy" { return None; }
        artifact["filenames"].as_array()?.iter().filter_map(|p| p.as_str()).find(|p| p.ends_with(".rmeta")).map(PathBuf::from)
    }).expect("checked policy metadata");
    let reject = |label: &str, invalid: &str, code: &str| {
        f.source("src/main.rs", invalid);
        for op in ["check", "build"] {
            let out = f.invoke(&format!("{label}-{op}"), f.native_cargo().args([op, "--offline"]));
            let err = String::from_utf8_lossy(&out.stderr);
            assert_eq!(out.status.code(), Some(101), "{label}-{op}: {err}");
            assert!(err.contains("src/main.rs") && !err.contains("panicked"), "{err}");
        }
        let out = f.invoke(&format!("{label}-sdk"), Command::new(&oracle).current_dir(&f.root).env_remove("LD_LIBRARY_PATH")
            .args(["--edition=2024", "--emit=metadata", "--extern"]).arg(format!("model={}", metadata.display())).arg(&main));
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success() && err.contains(code) && !err.contains("panicked"), "{label}: {err}");
    };
    reject("wrong-owner", &app.replace("site: Choice::Peer", "site: model::State::Peer"), "E0308");
    reject("hidden", &app.replace("site: Choice::Peer", "site: model::decision::Placement::Peer"), "E0603");
    reject("missing", &app.replace("site: Choice::Peer", "site: Choice::Absent"), "E0599");
    f.source(path, &initial.replace("Local, Peer", "Peer, Local, Remote"));
    reject("nonexhaustive", app, "E0004");
    f.source("src/main.rs", &app.replace("Peer => 41", "Peer => 42, Choice::Remote => 43"));
    f.compare_library_readers("repaired", "policy", "model", &main, &exe, b"42 0 1\n");
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn cargo_native_module_methods_retain_their_owner_and_impl_order() {
    let f = Fixture::new("module-methods");
    f.source("Cargo.toml", "[package]\nname='client'\nversion='0.1.0'\nedition='2024'\n[workspace]\n[dependencies]\nmodel={package='policy',path='policy'}\n");
    f.source("policy/Cargo.toml", "[package]\nname='policy'\nversion='0.1.0'\nedition='2024'\n");
    let grant = "pub struct Grant { pub value: u64 }\n";
    let amount = "impl Grant { pub fn amount(self) -> u64 { self.value ^ 19 } }\n";
    let low = "impl Grant { pub fn low(self) -> bool { self.value < 10 } }\n";
    let free = "pub fn amount(x: u64) -> u64 { x ^ 21 }\n";
    let root = "#![no_std]\npub mod storage;\nmod transfer;\npub use transfer::Grant as Rate;\n";
    f.source("policy/src/lib.rs", &format!("{root}{grant}{}", amount.replace("19", "17")));
    let storage = "policy/src/storage.rs";
    f.source(storage, &format!("{grant}{amount}{low}{free}"));
    f.source("policy/src/transfer.rs", &format!("{grant}{}", amount.replace("19", "18")));
    let app = r#"fn main() {
    let a = model::storage::Grant { value: 57 }.amount();
    let b = model::Rate { value: 57 }.amount();
    let c = model::Grant { value: 57 }.amount();
    let d = model::storage::Grant { value: 4 }.low();
    let e = model::storage::amount(57);
    println!("{a} {b} {c} {d} {e}");
}
"#;
    let main = f.source("src/main.rs", app);
    let exe = f.root.join("target/debug/client");
    f.compare_library_readers("initial", "policy", "model", &main, &exe, b"42 43 40 true 44\n");
    f.source(storage, &format!("{grant}{low}{}{free}", amount.replace("19", "16")));
    f.compare_library_readers("reordered", "policy", "model", &main, &exe, b"41 43 40 true 44\n");
    f.source("src/main.rs", &app.replace("storage::Grant { value: 4 }", "Rate { value: 4 }"));
    for op in ["check", "build"] {
        let out = f.invoke(&format!("wrong-owner-{op}"), f.native_cargo().args([op, "--offline"]));
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(101), "{err}");
        assert!(err.contains("low") && err.contains("src/main.rs") && !err.contains("panicked"), "{err}");
    }
    f.source("src/main.rs", app);
    f.source(storage, &format!("{grant}{amount}{low}{free}"));
    f.compare_library_readers("repaired", "policy", "model", &main, &exe, b"42 43 40 true 44\n");
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn cargo_native_generic_transfers_specialize_checked_moves_in_both_readers() {
    let f = Fixture::new("generic-transfers");
    f.source("Cargo.toml", "[package]\nname='client'\nversion='0.1.0'\nedition='2024'\n[workspace]\n[dependencies]\nmodel={package='policy',path='policy'}\n");
    f.source("policy/Cargo.toml", "[package]\nname='policy'\nversion='0.1.0'\nedition='2024'\n");
    let source = r#"#![no_std]
pub struct Entry<T> { pub left: T, pub right: T }
pub fn place<V>(first: V, second: V) -> Entry<V> { Entry { right: second, left: first } }
pub fn forward<U>(arg: U) -> U { arg }
pub fn mask(value: u64) -> u64 { value ^ 19 }
"#;
    let provider = "policy/src/lib.rs";
    f.source(provider, source);
    let client = r#"fn main() {
    let a = model::place(57_u64, 2);
    let b = model::place::<bool>(false, true);
    let n = model::mask(a.left);
    let flag = model::forward(b.right);
    println!("{n} {flag}");
}
"#;
    let main = f.source("src/main.rs", client);
    let exe = f.root.join("target/debug/client");
    f.compare_library_readers("initial", "policy", "model", &main, &exe, b"42 true\n");
    // This invocation carries its full metadata inside the archive.
    // Supply no sidecar to the independent compiler.
    let archive = f.root.join("libpolicy.rlib");
    let mut publish = f.command("rustc");
    publish.env("LUSTR_DENY_RUST_DRIVER", "1").args([
        "--crate-name", "policy", "--crate-type=rlib", "--edition=2024",
        "-Zembed-metadata=yes", "-Cembed-bitcode=no", "--emit=link", provider, "-o",
    ]).arg(&archive);
    f.succeeds("embedded", &mut publish);
    assert!(!archive.with_extension("rmeta").exists());
    let sdk = std::env::var_os("LUSTR_TEST_ORACLE").expect("independent SDK");
    let sdk_exe = f.root.join("sdk-embedded");
    f.succeeds("sdk-embedded", Command::new(sdk).current_dir(&f.root).env_remove("LD_LIBRARY_PATH")
        .args(["--edition=2024", "-O", "--extern"]).arg(format!("model={}", archive.display()))
        .arg(&main).arg("-o").arg(&sdk_exe));
    assert_eq!(f.succeeds("sdk-embedded-run", &mut Command::new(sdk_exe)).stdout, b"42 true\n");
    f.source(provider, &source.replace("right: second, left: first", "left: second, right: first"));
    f.compare_library_readers("moves-only", "policy", "model", &main, &exe, b"17 false\n");
    f.source("src/main.rs", &client.replace("57_u64, 2", "57_u64, false"));
    for op in ["check", "build"] {
        let out = f.invoke(&format!("invalid-client-{op}"), f.native_cargo().args([op, "--offline"]));
        assert_eq!(out.status.code(), Some(101));
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(err.contains("E0308") && err.contains("main.rs"), "{err}");
    }
    f.source("src/main.rs", client);
    f.source(provider, &source.replace("left: first", "left: second"));
    let out = f.invoke("reuse-moved", f.native_cargo().args(["check", "--offline"]));
    assert_eq!(out.status.code(), Some(101));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("E0382") && err.contains("lib.rs"), "{err}");
    f.source(provider, source);
    f.compare_library_readers("repaired", "policy", "model", &main, &exe, b"42 true\n");
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE and LUSTR_TEST_OUTPUT"]
fn cargo_native_generic_move_proofs_change_with_the_checked_body() {
    let f = Fixture::new("transfer-proof");
    f.source("Cargo.toml", "[package]\nname='policy'\nversion='0.1.0'\nedition='2024'\n[workspace]\n");
    let provider = r#"#![no_std]
pub struct Pair<T> { pub first: T, pub second: T }
pub fn place<V>(a: V, b: V) -> Pair<V> { Pair { first: b, second: a } }
pub fn direct<T>(a: T) -> T { a }
"#;
    let log = f.root.join("proofs.jsonl");
    let build = |op: &str| {
        let mut c = f.native_cargo();
        c.args([op, "--lib", "--offline"]).env("LUST_DAEMON_IDLE", "120")
            .env("CARGO_ENCODED_RUSTFLAGS", "--lustr-verify=pure").env("LUSTR_PROOF_PATH", &log);
        c
    };
    for (label, body, order) in [
        ("initial", provider.to_owned(), [1, 0]),
        ("changed", provider.replace("first: b, second: a", "first: a, second: b"), [0, 1]),
    ] {
        f.source("src/lib.rs", &body);
        for op in ["check", "build"] {
            f.succeeds(&format!("{label}-{op}"), &mut build(op));
            let rows = std::fs::read_to_string(&log).unwrap();
            let last: serde_json::Value = serde_json::from_str(rows.lines().last().unwrap()).unwrap();
            assert_eq!(last["mode"], op);
            assert_eq!(last["schema"], "lustr-purity-v2");
            assert_eq!(last["scope"], "scalar-ir-and-linear-transfers");
            assert_eq!(last["backend_verified"], false);
            assert_eq!(last["functions"], 2);
            assert_eq!(last["linear_transfers"], serde_json::json!([
                {"name":"place", "inputs":2, "moves":order},
                {"name":"direct", "inputs":1, "moves":[0]},
            ]));
        }
    }
    let prior = std::fs::read(&log).unwrap();
    for (label, rejected) in [
        ("double-use", provider.replace("second: a", "second: b")),
        ("unsafe", provider.replace("-> T { a }", "-> T { unsafe { a } }")),
        ("may-loop", provider.replace("-> T { a }", "-> T { loop {} }")),
    ] {
        f.source("src/lib.rs", &rejected);
        for op in ["check", "build"] {
            let out = f.invoke(&format!("{label}-{op}"), &mut build(op));
            assert_eq!(out.status.code(), Some(101));
            let errors = String::from_utf8_lossy(&out.stderr);
            assert!(errors.contains(if label == "double-use" { "E0382" } else { "verification failed" }), "{errors}");
            assert_eq!(std::fs::read(&log).unwrap(), prior);
        }
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn cargo_native_scalar_aliases_publish_checked_types_and_track_local_shadowing() {
    let f = Fixture::new("scalar-type-alias");
    f.source("Cargo.toml", "[package]\nname='client'\nversion='0.1.0'\nedition='2024'\n[workspace]\n[dependencies]\nmodel={package='policy',path='policy'}\n");
    f.source("policy/Cargo.toml", "[package]\nname='policy'\nversion='0.1.0'\nedition='2024'\n");
    let provider = "policy/src/lib.rs";
    let source = r#"#![no_std]
type Raw = u32;
/// Number of available bytes.
pub type Quantity = Raw;
pub use Quantity as Bytes;
pub fn take(value: Quantity) -> Bytes { value ^ 19 }
"#;
    let app = r#"fn main() {
    let unit: model::Quantity = 57u32;
    let free: model::Bytes = model::take(unit);
    println!("{free}");
}
"#;
    f.source(provider, source);
    let main = f.source("src/main.rs", app);
    let exe = f.root.join("target/debug/client");
    f.compare_library_readers("initial", "policy", "model", &main, &exe, b"42\n");
    f.source(provider, &source.replace("Raw = u32", "Raw = u64"));
    for op in ["check", "build"] {
        let out = f.invoke(&format!("changed-{op}"), f.native_cargo().args([op, "--offline"]));
        assert_eq!(out.status.code(), Some(101));
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(err.contains("E0308") && err.contains("main.rs"), "{err}");
    }
    f.source("src/main.rs", &app.replace("57u32", "57u64"));
    f.compare_library_readers("repaired", "policy", "model", &main, &exe, b"42\n");
    f.source("src/main.rs", &app.replace("57u32", "57u64").replace("model::Bytes", "model::Raw"));
    let out = f.invoke("private", f.native_cargo().args(["check", "--offline"]));
    assert_eq!(out.status.code(), Some(101));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("Raw") && err.contains("main.rs"), "{err}");
    f.source("src/main.rs", &app.replace("model::Bytes", "u32").replace("model::Quantity", "u32"));
    for (name, binding) in [
        ("shadowed", "#[allow(non_camel_case_types)] type u64 = u32;"),
        ("imported", "type Word = u32; use crate::{Word as u64};"),
        ("expanded", "macro_rules! word { () => { #[allow(non_camel_case_types)] type u64 = u32; }; } word!();"),
    ] {
        f.source(provider, &format!("#![no_std]\n{binding}\npub fn take(value: u64) -> u64 {{ value ^ 19 }}\n"));
        f.compare_library_readers(name, "policy", "model", &main, &exe, b"42\n");
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn cargo_native_struct_constructors_preserve_type_value_and_field_identity() {
    let f = Fixture::new("struct-constructors");
    f.source("Cargo.toml", "[package]\nname='client'\nversion='0.1.0'\nedition='2024'\n[workspace]\n[dependencies]\nmodel={package='policy',path='policy'}\n");
    f.source("policy/Cargo.toml", "[package]\nname='policy'\nversion='0.1.0'\nedition='2024'\n");
    let provider = "policy/src/lib.rs";
    let source = r#"#![no_std]
pub struct Number(pub u64);
pub struct Grant<T>(pub T, pub bool);
pub struct Ticket;
pub struct Empty();
pub struct Envelope { pub grant: Grant<Number>, pub ticket: Ticket }
"#;
    let app = r#"use model::{Grant, Number, Ticket};
fn main() {
    let token: Ticket = Ticket;
    let zero = model::Empty();
    let input = model::Envelope { grant: Grant(Number(42u64), true), ticket: token };
    let Grant(value, allowed) = input.grant;
    println!("{} {}", value.0, allowed);
}
"#;
    f.source(provider, source);
    let main = f.source("src/main.rs", app);
    let exe = f.root.join("target/debug/client");
    f.compare_library_readers("initial", "policy", "model", &main, &exe, b"42 true\n");
    let sdk = std::env::var_os("LUSTR_TEST_ORACLE").expect("independent SDK");
    let reify = f.source("reify.rs", r#"const BASE: model::Number = model::Number(41);
fn main() {
    let wrap: fn(u64) -> model::Number = model::Number;
    let grant: fn(model::Number, bool) -> model::Grant<model::Number> = model::Grant;
    let val = grant(wrap(BASE.0 + 1), true);
    println!("{} {}", val.0.0, val.1);
}
"#);
    let archive = f.root.join("libpolicy.rlib");
    let mut publish = f.command("rustc");
    publish.env("LUSTR_DENY_RUST_DRIVER", "1").args([
        "--crate-name", "policy", "--crate-type=rlib", "--edition=2024",
        "-Zembed-metadata=yes", "-Cembed-bitcode=no", "--emit=link", provider, "-o",
    ]).arg(&archive);
    f.succeeds("embedded", &mut publish);
    assert!(!archive.with_extension("rmeta").exists());
    let reified = f.root.join("reified");
    f.succeeds("sdk-constructor-pointer", Command::new(sdk).env_remove("LD_LIBRARY_PATH").arg("--edition=2024")
        .arg("--extern").arg(format!("model={}", archive.display())).arg(&reify).arg("-o").arg(&reified));
    assert_eq!(f.succeeds("sdk-reified", &mut Command::new(&reified)).stdout, b"42 true\n");
    for (label, bad) in [
        ("private", source.replace("Number(pub u64)", "Number(u64)")),
        ("wrong-type", source.replace("Number(pub u64)", "Number(pub u32)")),
        ("no-constructor", source.replace("struct Ticket;", "struct Ticket {}")),
    ] {
        f.source(provider, &bad);
        for op in ["check", "build"] {
            let out = f.invoke(&format!("{label}-{op}"), f.native_cargo().args([op, "--offline"]));
            assert_eq!(out.status.code(), Some(101));
            let err = String::from_utf8_lossy(&out.stderr);
            assert!(err.contains("main.rs") && !err.contains("Unintegrated"), "{err}");
        }
    }
    f.source(provider, &source.replace("Number(pub u64)", "Number(pub u32)"));
    f.source("src/main.rs", &app.replace("42u64", "17u32"));
    f.compare_library_readers("edited", "policy", "model", &main, &exe, b"17 true\n");
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn cargo_native_array_constants_preserve_ctfe_shape_visibility_and_values() {
    let f = Fixture::new("array-constants");
    f.source("Cargo.toml", "[package]\nname='client'\nversion='0.1.0'\nedition='2024'\n[workspace]\n[dependencies]\nmodel={package='policy',path='policy'}\n");
    f.source("policy/Cargo.toml", "[package]\nname='policy'\nversion='0.1.0'\nedition='2024'\n");
    let provider = "policy/src/lib.rs";
    let source = r#"#![no_std]
pub const VALUES: [u64; 2] = [19, 23];
pub const FLAGS: [bool; 2] = [true; 2];
pub const EMPTY: [u32; 0] = [];
pub const SIGNED: [i16; 2] = [-7, 1];
pub use VALUES as BYTES;
"#;
    let client = r#"const ANSWER: u64 = model::VALUES[0] + model::BYTES[1];
fn main() {
    let data: [u64; 2] = model::VALUES;
    let flags: [bool; 2] = model::FLAGS;
    let _empty: [u32; 0] = model::EMPTY;
    let signed: [i16; 2] = model::SIGNED;
    println!("{} {} {} {}", ANSWER, data[1], flags[1], signed[0]);
}
"#;
    f.source(provider, source);
    let main = f.source("src/main.rs", client);
    let exe = f.root.join("target/debug/client");
    f.compare_library_readers("initial", "policy", "model", &main, &exe, b"42 23 true -7\n");
    let edited = source.replace("[19, 23]", "[19, 72]").replace("[true; 2]", "[true, false]");
    f.source(provider, &edited);
    f.compare_library_readers("elements", "policy", "model", &main, &exe, b"91 72 false -7\n");
    for (case, changed) in [
        ("length", source.replace("u64; 2", "u64; 3").replace("[19, 23]", "[19, 23, 9]")),
        ("element-type", source.replace("i16", "u16").replace("-7", "7")),
        ("visibility", source.replace("pub const FLAGS", "const FLAGS")),
    ] {
        f.source(provider, &changed);
        for op in ["check", "build"] {
            let out = f.invoke(&format!("{case}-{op}"), f.native_cargo().args([op, "--offline"]));
            assert_eq!(out.status.code(), Some(101));
            let err = String::from_utf8_lossy(&out.stderr);
            assert!(err.contains("main.rs") && !err.contains("Unintegrated"), "{err}");
        }
    }
    f.source(provider, source);
    f.compare_library_readers("repaired", "policy", "model", &main, &exe, b"42 23 true -7\n");
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn cargo_native_primitive_spelling_in_value_namespace_uses_the_source_name() {
    let f = Fixture::new("primitive-spelling");
    f.source("Cargo.toml", "[package]\nname='client'\nversion='0.1.0'\nedition='2024'\n[workspace]\n[dependencies]\nmodel={package='policy',path='policy'}\n");
    f.source("policy/Cargo.toml", "[package]\nname='policy'\nversion='0.1.0'\nedition='2024'\n");
    f.source("policy/src/lib.rs", "#![no_std]\npub fn f16(n: u32) -> u32 { n ^ 19 }\npub fn f32<T>(x: T) -> T { x }\n");
    let main = f.source("src/main.rs", "fn main(){let n: u32 = model::f32(model::f16(57)); println!(\"{n}\");}\n");
    f.compare_library_readers("names", "policy", "model", &main, &f.root.join("target/debug/client"), b"42\n");
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn cargo_native_borrowed_inputs_preserve_regions_and_mutability_through_edits() {
    let f = Fixture::new("borrowed-inputs");
    f.source("Cargo.toml", "[package]\nname='client'\nversion='0.1.0'\nedition='2024'\n[workspace]\n[dependencies]\nmodel={package='policy',path='policy'}\n");
    f.source("policy/Cargo.toml", "[package]\nname='policy'\nversion='0.1.0'\nedition='2024'\n");
    let provider = "policy/src/lib.rs";
    let source = r#"#![no_std]
pub fn read(value: &u64) -> u64 { *value }
pub fn pair(a: &u64, key: u64, b: &mut u64) -> u64 { *a ^ key ^ *b }
pub fn active(flag: &bool) -> bool { *flag }
"#;
    let client = r#"fn main() {
    let x = 40u64;
    let mut y = 1u64;
    let result = model::pair(&x, 3, &mut y);
    let value = model::read(&x);
    let flag = model::active(&true);
    println!("{} {} {}", result, value, flag);
}
"#;
    f.source(provider, source);
    let main = f.source("src/main.rs", client);
    let exe = f.root.join("target/debug/client");
    f.compare_library_readers("initial", "policy", "model", &main, &exe, b"42 40 true\n");
    f.source(provider, &source.replace("*value }", "*value ^ 19 }"));
    f.compare_library_readers("body", "policy", "model", &main, &exe, b"42 59 true\n");
    for (case, changed, invalid) in [
        ("mutability", source.replace("value: &u64", "value: &mut u64"), client.to_owned()),
        ("element", source.replace("flag: &bool", "flag: &u64").replace("bool { *flag", "bool { *flag == 1"), client.to_owned()),
        ("alias", source.to_owned(), client.replace("pair(&x", "pair(&y")),
        ("shared", source.to_owned(), client.replace("&mut y", "&y")),
    ] {
        f.source(provider, &changed);
        f.source("src/main.rs", &invalid);
        for op in ["check", "build"] {
            let out = f.invoke(&format!("{case}-{op}"), f.native_cargo().args([op, "--offline"]));
            assert_eq!(out.status.code(), Some(101));
            let err = String::from_utf8_lossy(&out.stderr);
            assert!(err.contains("main.rs") && !err.contains("Unintegrated"), "{err}");
        }
    }
    f.source(provider, source);
    f.source("src/main.rs", client);
    f.compare_library_readers("repaired", "policy", "model", &main, &exe, b"42 40 true\n");
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn cargo_native_borrowing_methods_keep_nominal_adjustments_and_loans() {
    let f = Fixture::new("borrowed-methods");
    f.source("Cargo.toml", "[package]\nname='client'\nversion='0.1.0'\nedition='2024'\n[workspace]\n[dependencies]\nmodel={package='policy',path='policy'}\n");
    f.source("policy/Cargo.toml", "[package]\nname='policy'\nversion='0.1.0'\nedition='2024'\n");
    let provider = "policy/src/lib.rs";
    let source = r#"#![no_std]
pub struct Token { pub value: u64 }
impl Token {
    pub fn read(&self) -> u64 { self.value }
    pub fn combine(&mut self, key: u64) -> u64 { self.value ^ key }
    pub fn test(&self, other: &u64) -> bool { self.value == *other }
    pub fn take(self) -> u64 { self.value }
}
"#;
    let client = r#"fn main() {
    let mut t = model::Token { value: 42 };
    let r = &t;
    let a = r.read();
    let b = t.combine(t.read());
    let yes = t.test(&a);
    let get = || t.read();
    let c = get();
    let d = t.take();
    println!("{} {} {} {} {}", a, b, yes, c, d);
}
"#;
    f.source(provider, source);
    let main = f.source("src/main.rs", client);
    let exe = f.root.join("target/debug/client");
    f.compare_library_readers("first", "policy", "model", &main, &exe, b"42 0 true 42 42\n");
    f.source(provider, &source.replace("read(&self) -> u64 { self.value }", "read(&self) -> u64 { self.value ^ 3 }"));
    f.compare_library_readers("edit", "policy", "model", &main, &exe, b"41 3 false 41 42\n");
    for (case, changed, invalid) in [
        ("immutable", source.to_owned(), client.replace("let mut t", "let t")),
        ("move", source.replace("test(&self", "test(self"), client.to_owned()),
        ("conflict", source.to_owned(), client.replace("t.test(&a)", "r.test(&a)")),
        ("after-move", source.to_owned(), client.replace("let d = t.take();", "let _old = t.take(); let d = t.read();")),
    ] {
        f.source(provider, &changed);
        f.source("src/main.rs", &invalid);
        for op in ["check", "build"] {
            let out = f.invoke(&format!("{case}-{op}"), f.native_cargo().args([op, "--offline"]));
            assert_eq!(out.status.code(), Some(101), "{case} {op}");
            let err = String::from_utf8_lossy(&out.stderr);
            assert!(err.contains("main.rs") && !err.contains("Unintegrated"), "{err}");
        }
    }
    f.source(provider, source);
    f.source("src/main.rs", client);
    f.compare_library_readers("repair", "policy", "model", &main, &exe, b"42 0 true 42 42\n");
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn cargo_native_trait_implementations_follow_defining_records_and_invalidate_bounds() {
    let f = Fixture::new("trait-predicates");
    f.source("Cargo.toml", "[package]\nname='client'\nversion='0.1.0'\nedition='2024'\n[workspace]\n[dependencies]\nmodel={package='policy',path='policy'}\n");
    f.source("policy/Cargo.toml", "[package]\nname='policy'\nversion='0.1.0'\nedition='2024'\n");
    let provider = "policy/src/lib.rs";
    let source = r#"pub struct Token;
pub struct Other;
pub trait Read {}
pub trait Write {}
impl Read for Token {}
impl Read for Other {}
impl Write for Token {}
pub fn mask(x: u64) -> u64 { x ^ 42 }
"#;
    let client = r#"use model::{Read, Write};
fn reader<T: Read>(_token: T) -> u64 { 0 }
fn writer<T: Write>(_token: T) -> u64 { 0 }
fn main() {
    let a = reader(model::Token);
    let b = reader(model::Other);
    let c = writer(model::Token);
    println!("{}", model::mask(a ^ b ^ c));
}
"#;
    f.source(provider, source);
    let main = f.source("src/main.rs", client);
    let exe = f.root.join("target/debug/client");
    f.compare_library_readers("initial", "policy", "model", &main, &exe, b"42\n");
    f.source(provider, &source.replace("42", "43"));
    f.compare_library_readers("body", "policy", "model", &main, &exe, b"43\n");
    for (case, changed, invalid) in [
        ("wrong-owner", source.replace("Write for Token", "Write for Other"), client.to_owned()),
        ("missing-impl", source.replace("impl Read for Other {}", ""), client.to_owned()),
        ("wrong-trait", source.replace("Write", "Load"), client.to_owned()),
        ("foreign-impl", source.to_owned(), format!("{client}\nimpl model::Write for model::Other {{}}\n")),
    ] {
        f.source(provider, &changed);
        f.source("src/main.rs", &invalid);
        for op in ["check", "build"] {
            let out = f.invoke(&format!("{case}-{op}"), f.native_cargo().args([op, "--offline"]));
            assert_eq!(out.status.code(), Some(101), "{case} {op}");
            let err = String::from_utf8_lossy(&out.stderr);
            assert!(err.contains("main.rs") && !err.contains("Unintegrated"), "{err}");
        }
    }
    f.source(provider, &format!("#![no_std]\n{source}"));
    f.source("src/main.rs", client);
    f.compare_library_readers("repair", "policy", "model", &main, &exe, b"42\n");
}

#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE and LUSTR_TEST_OUTPUT"]
fn cargo_native_rechecks_direct_metadata_after_provider_and_consumer_edits() {
    // Mirror the original local impl witness, with a second provider to
    // distinguish per-artifact reuse from keeping or replacing a whole graph.
    for sibling in [false, true] {
        let f = Fixture::new(if sibling { "impl-with-sibling" } else { "native-local-impl" });
        let mut manifest = String::from("[package]\nname='reader'\nversion='0.1.0'\nedition='2024'\n[workspace]\n[dependencies]\nschema={path='schema'}\n");
        let argument = if sibling {
            manifest.push_str("helper={path='helper'}\n");
            f.source("helper/Cargo.toml", "[package]\nname='helper'\nversion='0.1.0'\nedition='2024'\n");
            f.source("helper/src/lib.rs", "pub fn seed(x: u64) -> u64 { x ^ 7 }\n");
            "helper::seed"
        } else { "" };
        f.source("Cargo.toml", &manifest);
        f.source("schema/Cargo.toml", "[package]\nname='schema'\nversion='0.1.0'\nedition='2024'\n");
        let provider = "pub struct Token; pub trait Read {} impl Read for Token {}\npub fn mask(x: u64) -> u64 { x ^ 42 }\n";
        let check = |name: &str, n: u64| {
            let input = if sibling { format!("{argument}({n})") } else { n.to_string() };
            f.source("src/main.rs", &format!("fn main() {{ println!(\"{{}}\", schema::mask({input})); }}\n"));
            let observed = f.root.join(format!("{name}.jsonl"));
            let cargo = f.succeeds(name, f.native_cargo().args(["check", "--offline", "-p", "reader", "--message-format=json"])
                .env("LUST_DAEMON_IDLE", "120").env("LUSTR_WORK_PATH", &observed));
            let metadata = cargo.stdout.split(|&byte| byte == b'\n').find_map(|line| {
                let row: serde_json::Value = serde_json::from_slice(line).ok()?;
                if row["reason"] != "compiler-artifact" || row["target"]["name"] != "schema" { return None; }
                row["filenames"].as_array()?.iter().filter_map(|v| v.as_str())
                    .find(|name| name.ends_with(".rmeta")).map(std::path::PathBuf::from)
            }).expect("schema check metadata");
            let events = std::fs::read_to_string(observed).unwrap().lines()
                .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap()).collect::<Vec<_>>();
            assert!(events.iter().all(|e| e["event"] == "native" && e["role"] == "check"), "{events:?}");
            let consumers = events.iter().filter(|e| e["crate"] == "reader").collect::<Vec<_>>();
            assert_eq!(consumers.len(), 1, "{events:?}");
            let event = consumers[0];
            let bytes = std::fs::read(&metadata).unwrap();
            assert!(!bytes.is_empty());
            (metadata, bytes, event.clone())
        };
        let total = 1 + usize::from(sibling);
        let work = |event: &serde_json::Value, opened: usize| {
            assert_eq!(event["direct_metadata_opened"], opened, "{event}");
            assert_eq!(event["direct_metadata_reused"], total - opened, "{event}");
        };
        f.source("schema/src/lib.rs", provider);
        let (path, original, first) = check("prime", 1);
        work(&first, total);
        let (_, unchanged, edit) = check("client", 2);
        assert_eq!(unchanged, original);
        assert_eq!(edit["pid"], first["pid"]);
        work(&edit, 0);
        let replacement = path.with_extension("replacement");
        std::fs::write(&replacement, &original).unwrap();
        std::fs::rename(replacement, &path).unwrap();
        let (_, identical, replaced) = check("replaced", 12);
        assert_eq!(identical, original);
        work(&replaced, 0);
        f.source("schema/src/lib.rs", &provider.replace("42", "43"));
        let (_, body, changed) = check("provider-change", 3);
        work(&changed, usize::from(body != original));
        f.source("schema/src/lib.rs", &provider.replace("Read", "Load"));
        let (_, renamed, changed) = check("impl-change", 4);
        assert!(renamed != body && renamed != original);
        work(&changed, 1);
        f.source("schema/src/lib.rs", "#![no_std]\npub fn mask(x: u64) -> u64 { x ^ 43 }\n");
        let (_, removed, changed) = check("remove", 5);
        assert_ne!(removed, renamed);
        work(&changed, 1);
    }
}

#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn cargo_native_primitive_trait_subjects_share_the_concrete_impl_index() {
    let f = Fixture::new("primitive-trait-subjects");
    f.source("Cargo.toml", "[package]\nname='client'\nversion='0.1.0'\nedition='2024'\n[workspace]\n[dependencies]\nmodel={path='model'}\n");
    f.source("model/Cargo.toml", "[package]\nname='model'\nversion='0.1.0'\nedition='2024'\n");
    let provider = r#"#![no_std]
pub struct Token;
pub trait Allowed {}
impl Allowed for u64 {}
impl Allowed for i32 {}
impl Allowed for bool {}
impl Allowed for char {}
impl Allowed for Token {}
"#;
    let client = r#"use model::Allowed;
fn points<T: Allowed>(_value: T) -> u64 { 8 }
fn main() {
    let sum = points(4u64) + points(-1i32) + points(true) + points('x') + points(model::Token);
    println!("{}", sum + 2);
}
"#;
    f.source("model/src/lib.rs", provider);
    let main = f.source("src/main.rs", client);
    let exe = f.root.join("target/debug/client");
    f.compare_library_readers("initial", "model", "model", &main, &exe, b"42\n");
    for (step, changed) in [
        ("signedness", provider.replace("for u64", "for i64")),
        ("width", provider.replace("for i32", "for i16")),
        ("missing", provider.replace("impl Allowed for bool {}", "")),
    ] {
        f.source("model/src/lib.rs", &changed);
        for op in ["check", "build"] {
            let out = f.invoke(&format!("{step}-{op}"), f.native_cargo().args([op, "--offline"]));
            let err = String::from_utf8_lossy(&out.stderr);
            assert_eq!(out.status.code(), Some(101), "{err}");
            assert!(err.contains("main.rs") && err.contains("Allowed") && !err.contains("Unintegrated"), "{err}");
        }
    }
    f.source("model/src/lib.rs", &provider.replace("#![no_std]", ""));
    f.compare_library_readers("restored", "model", "model", &main, &exe, b"42\n");
}

#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn cargo_native_required_trait_methods_use_the_selected_implementation() {
    let f = Fixture::new("required-trait-methods");
    f.source("Cargo.toml", "[package]\nname='client'\nversion='0.1.0'\nedition='2024'\n[workspace]\n[dependencies]\nmodel={path='model'}\n");
    f.source("model/Cargo.toml", "[package]\nname='model'\nversion='0.1.0'\nedition='2024'\n");
    let provider = r#"#![no_std]
pub struct Token { pub bits: u64 }
pub trait Count { fn count(self) -> u64; fn active(self) -> bool; }
impl Count for u64 {
    fn active(self) -> bool { self != 0 }
    fn count(self) -> u64 { self + 1 }
}
impl Count for Token {
    fn count(self) -> u64 { self.bits ^ 19 }
    fn active(self) -> bool { self.bits == 0 }
}
"#;
    let client = r#"use model::{Count, Token};
fn main() {
    let a = 41u64.count();
    let b = Token { bits: 57 }.count();
    let c = 1u64.active();
    let d = Token { bits: 1 }.active();
    println!("{a} {b} {c} {d}");
}
"#;
    f.source("model/src/lib.rs", provider);
    let main = f.source("src/main.rs", client);
    let exe = f.root.join("target/debug/client");
    f.compare_library_readers("initial", "model", "model", &main, &exe, b"42 42 true false\n");
    let edited = provider.replace("self + 1", "self + 2").replace("bits ^ 19", "bits ^ 18");
    f.source("model/src/lib.rs", &edited);
    f.compare_library_readers("edit", "model", "model", &main, &exe, b"43 43 true false\n");
    for (case, library, source) in [
        ("missing-trait", provider.to_string(), client.replace("{Count, Token}", "Token")),
        ("wrong-receiver", provider.to_string(), client.replace("41u64", "41u32")),
        ("removed-method", provider.replace("count(self)", "measure(self)"), client.to_string()),
        ("ambiguous", format!("{provider}\npub trait Other {{ fn count(self) -> u64; }}\nimpl Other for u64 {{ fn count(self) -> u64 {{ self }} }}\n"),
            client.replace("Count, Token", "Count, Other, Token")),
    ] {
        f.source("model/src/lib.rs", &library);
        f.source("src/main.rs", &source);
        for op in ["check", "build"] {
            let out = f.invoke(&format!("{case}-{op}"), f.native_cargo().args([op, "--offline"]));
            let err = String::from_utf8_lossy(&out.stderr);
            assert_eq!(out.status.code(), Some(101), "{case} {op} {err}");
            assert!(err.contains("main.rs") && err.contains("count") && !err.contains("Unintegrated"), "{err}");
        }
    }
    f.source("model/src/lib.rs", &provider.replace("#![no_std]", ""));
    f.source("src/main.rs", client);
    f.compare_library_readers("repair", "model", "model", &main, &exe, b"42 42 true false\n");
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn cargo_native_library_checked_arithmetic_preserves_rust_unwind_and_wrapping() {
    let f = Fixture::new("library-overflow");
    let manifest = "[package]\nname='client'\nversion='0.1.0'\nedition='2024'\n[workspace]\n[dependencies]\nmodel={path='model'}\n[profile.dev]\ndebug=0\noverflow-checks=";
    f.source("Cargo.toml", &format!("{manifest}true\n"));
    f.source("model/Cargo.toml", "[package]\nname='model'\nversion='0.1.0'\nedition='2024'\n");
    f.source("model/src/lib.rs", r#"#![no_std]
pub fn credit(x: u64, n: u64) -> u64 { x + n }
pub fn debit(x: i32, n: i32) -> i32 { x - n }
pub fn scale(x: u16, n: u16) -> u16 { x * n }
"#);
    let checked = r#"fn main() {
    assert_eq!(model::credit(12, 30), 42);
    assert_eq!(model::debit(45, 3), 42);
    assert_eq!(model::scale(6, 7), 42);
    let a = std::panic::catch_unwind(|| model::credit(u64::MAX, 1));
    let b = std::panic::catch_unwind(|| model::debit(i32::MIN, 1));
    let c = std::panic::catch_unwind(|| model::scale(32768, 2));
    println!("{} {} {}", a.is_err(), b.is_err(), c.is_err());
}
"#;
    let main = f.source("src/main.rs", checked);
    let exe = f.root.join("target/debug/client");
    f.compare_library_readers("checked", "model", "model", &main, &exe, b"true true true\n");
    for lane in ["checked-run", "checked-sdk-run"] {
        let err = std::fs::read_to_string(f.root.join(format!("{lane}.stderr"))).unwrap();
        for (line, action) in [(2, "add"), (3, "subtract"), (4, "multiply")] {
            assert!(err.contains(&format!("lib.rs:{line}:")) && err.contains(&format!("attempt to {action} with overflow")), "{err}");
        }
    }
    f.source("Cargo.toml", &format!("{manifest}false\n"));
    f.source("src/main.rs", r#"fn main() {
    let a = model::credit(u64::MAX, 1);
    let b = model::debit(i32::MIN, 1);
    let c = model::scale(32768, 2);
    println!("{a} {b} {c}");
}
"#);
    f.compare_library_readers("wrapping", "model", "model", &main, &exe, b"0 2147483647 0\n");
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn cargo_native_trait_paths_and_bounds_select_the_same_definition() {
    let f = Fixture::new("trait-paths");
    f.source("Cargo.toml", "[package]\nname='calls'\nversion='0.1.0'\nedition='2024'\n[workspace]\n[dependencies]\nmodel={path='model'}\n");
    f.source("model/Cargo.toml", "[package]\nname='model'\nversion='0.1.0'\nedition='2024'\n");
    f.source("model/src/lib.rs", r#"#![no_std]
pub trait Count { fn count(self) -> u64; }
pub struct Token { pub bits: u64 }
impl Count for u64 { fn count(self) -> u64 { self ^ 19 } }
impl Count for Token { fn count(self) -> u64 { self.bits ^ 18 } }
"#);
    let source = r#"use model::{Count, Token};
struct Local(u64);
impl Count for Local { fn count(self) -> u64 { self.0 } }
fn via_bound<T: Count>(x: T) -> u64 { x.count() }
fn main() {
    let a = <u64 as Count>::count(57);
    let t = Token { bits: 56 };
    let b = Count::count(t);
    // A wildcard pattern does not read the moved place (also checked by the SDK).
    let _ = t.bits;
    let c = via_bound(57u64);
    let d = via_bound(Local(42));
    let e = <Token as Count>::count(Token { bits: 56 });
    let f: fn(u64) -> u64 = <u64 as Count>::count;
    println!("{a} {b} {c} {d} {e} {}", f(57));
}
"#;
    let main = f.source("src/main.rs", source);
    let exe = f.root.join("target/debug/calls");
    f.compare_library_readers("paths", "model", "model", &main, &exe, b"42 42 42 42 42 42\n");
    for (label, client, message) in [
        ("bad-ret", source.replace("-> u64 { self.0 }", "-> bool { false }"), "incompatible type"),
        ("missing", source.replace("fn count(self) -> u64 { self.0 }", ""), "missing the trait method"),
        ("wrong-type", source.replace("<u64 as Count>::count(57)", "<u64 as Count>::count(false)"), "u64"),
        ("moved", source.replace("let _ = t.bits;", "println!(\"{}\", t.bits);"), "moved"),
    ] {
        f.source("src/main.rs", &client);
        for op in ["check", "build"] {
            let out = f.invoke(&format!("{label}-{op}"), f.native_cargo().args([op, "--offline"]));
            let err = String::from_utf8_lossy(&out.stderr);
            assert_eq!(out.status.code(), Some(101), "{err}");
            assert!(err.contains(message) && err.contains("main.rs") && !err.contains("panicked"), "{err}");
        }
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn cargo_native_local_transfer_calls_share_the_published_move_and_proof() {
    let f = Fixture::new("local-linear-transfer");
    f.source("Cargo.toml", "[package]\nname='calls'\nversion='0.1.0'\nedition='2024'\n[workspace]\n[dependencies]\nmodel={path='model'}\n");
    f.source("model/Cargo.toml", "[package]\nname='model'\nversion='0.1.0'\nedition='2024'\n");
    let lib = r#"#![no_std]
pub fn carry<T>(input: T) -> T { input }
pub fn relay(n: u64) -> u64 { carry(n) }
pub fn signed(n: i32) -> i32 { carry::<i32>(n) }
"#;
    let main = f.source("src/main.rs", r#"fn main() {
    println!("{} {} {}", model::carry(42u32), model::relay(7), model::signed(-8));
}
"#);
    let exe = f.root.join("target/debug/calls");
    let log = f.root.join("proofs.jsonl");
    let proof = |op: &str| {
        let mut cmd = f.native_cargo();
        cmd.args([op, "--manifest-path", "model/Cargo.toml", "--lib", "--offline"])
            .env("CARGO_TARGET_DIR", f.root.join("verified"))
            .env("CARGO_ENCODED_RUSTFLAGS", "--lustr-verify=pure")
            .env("LUSTR_PROOF_PATH", &log);
        cmd
    };
    for (label, source, expected) in [
        ("initial", lib.to_owned(), b"42 7 -8\n".as_slice()),
        ("nested", lib.replace("carry(n)", "carry(carry(n ^ 1))"), b"42 6 -8\n".as_slice()),
    ] {
        f.source("model/src/lib.rs", &source);
        f.compare_library_readers(label, "model", "model", &main, &exe, expected);
        for op in ["check", "build"] {
            f.succeeds(&format!("{label}-proof-{op}"), &mut proof(op));
            let rows = std::fs::read_to_string(&log).unwrap();
            let last: serde_json::Value = serde_json::from_str(rows.lines().last().unwrap()).unwrap();
            assert_eq!(last["mode"], op);
            assert_eq!(last["scope"], "scalar-ir-and-linear-transfers");
            assert_eq!(last["backend_verified"], false);
            assert_eq!(last["functions"], 3);
            assert_eq!(last["linear_transfers"], serde_json::json!([
                {"name":"carry", "inputs":1, "moves":[0]}
            ]));
        }
    }
    let prior = std::fs::read(&log).unwrap();
    f.source("model/src/lib.rs", &lib.replace("{ input }", "{ unsafe { input } }"));
    for op in ["check", "build"] {
        let out = f.invoke(&format!("unsafe-{op}"), &mut proof(op));
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(101), "{err}");
        assert!(err.contains("verification failed"), "{err}");
        assert_eq!(std::fs::read(&log).unwrap(), prior);
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn cargo_native_module_transfers_are_bound_to_their_files_and_reexports() {
    let f = Fixture::new("module-transfers");
    f.source("Cargo.toml", "[package]\nname='calls'\nversion='0.1.0'\nedition='2024'\n[workspace]\n[dependencies]\nmodel={path='model'}\n");
    f.source("model/Cargo.toml", "[package]\nname='model'\nversion='0.1.0'\nedition='2024'\n");
    f.source("model/src/lib.rs", "#![no_std]\npub mod storage;\nmod compute;\npub use compute::carry as schedule;\n");
    f.source("model/src/storage.rs", "/// Preserve a resource.\npub fn carry<T>(value: T) -> T { value }\n");
    let provider = "model/src/compute.rs";
    let direct = "pub fn carry<T>(value: T) -> T { value }\n";
    f.source(provider, direct);
    let app = r#"fn main() {
    println!("{} {}", model::storage::carry(42u64), model::schedule(-8i32));
}
"#;
    let main = f.source("src/main.rs", app);
    let exe = f.root.join("target/debug/calls");
    f.compare_library_readers("both", "model", "model", &main, &exe, b"42 -8\n");
    let log = f.root.join("proofs.jsonl");
    for op in ["check", "build"] {
        f.succeeds(&format!("proof-{op}"), f.native_cargo()
            .args([op, "--manifest-path", "model/Cargo.toml", "--lib", "--offline"])
            .env("CARGO_TARGET_DIR", f.root.join("verified"))
            .env("CARGO_ENCODED_RUSTFLAGS", "--lustr-verify=pure")
            .env("LUSTR_PROOF_PATH", &log));
        let rows = std::fs::read_to_string(&log).unwrap();
        let last: serde_json::Value = serde_json::from_str(rows.lines().last().unwrap()).unwrap();
        assert_eq!(last["mode"], op);
        assert_eq!(last["module_sources"].as_array().unwrap().len(), 2);
        assert_eq!(last["functions"], 2);
        assert_eq!(last["backend_verified"], false);
        let mut names = last["linear_transfers"].as_array().unwrap().iter().map(|t| {
            assert_eq!(t["moves"], serde_json::json!([0]));
            t["name"].as_str().unwrap()
        }).collect::<Vec<_>>();
        names.sort_unstable();
        assert_eq!(names, ["compute::carry", "storage::carry"]);
    }
    for (label, path) in [("hidden", "compute::carry"), ("absent", "carry")] {
        f.source("src/main.rs", &app.replace("schedule", path));
        for op in ["check", "build"] {
            let out = f.invoke(&format!("{label}-{op}"), f.native_cargo().args([op, "--offline"]));
            let err = String::from_utf8_lossy(&out.stderr);
            assert_eq!(out.status.code(), Some(101), "{err}");
            assert!(err.contains("main.rs") && !err.contains("panicked"), "{err}");
        }
    }
    // Keep the defining path and signature while changing the move order.
    let pair = r#"pub struct Pair<T> { pub first: T, pub second: T }
pub fn carry<T>(x: T, y: T) -> Pair<T> { Pair { first: x, second: y } }
"#;
    f.source("model/src/lib.rs", "#![no_std]\npub mod storage;\npub mod compute;\npub use compute::carry as schedule;\n");
    f.source("src/main.rs", &app.replace("schedule(-8i32)", "schedule(-8i32, 9).first"));
    for (label, body, expected) in [
        ("ordered", pair.to_owned(), b"42 -8\n".as_slice()),
        ("swapped", pair.replace("first: x, second: y", "first: y, second: x"), b"42 9\n".as_slice()),
    ] {
        f.source(provider, &body);
        f.compare_library_readers(label, "model", "model", &main, &exe, expected);
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn cargo_native_trait_loans_preserve_adjustments_lifetimes_and_scope() {
    let f = Fixture::new("trait-loans");
    f.source("Cargo.toml", "[package]\nname='calls'\nversion='0.1.0'\nedition='2024'\n[workspace]\n[dependencies]\nmodel={path='model'}\n");
    f.source("model/Cargo.toml", "[package]\nname='model'\nversion='0.1.0'\nedition='2024'\n");
    let lib = r#"#![no_std]
pub struct Counter(pub u64);
pub trait Value { fn value(&self) -> u64; }
pub trait Reserve { fn reserve(&mut self) -> u64; }
impl Value for Counter { fn value(&self) -> u64 { self.0 } }
impl Value for u64 { fn value(&self) -> u64 { *self } }
impl Reserve for Counter { fn reserve(&mut self) -> u64 { self.0 } }
"#;
    f.source("model/src/lib.rs", lib);
    let app = r#"use model::{Counter, Value, Reserve};
struct Local(u64);
impl Value for Local { fn value(&self) -> u64 { self.0 } }
fn through_bound<T: Value>(c: &T) -> u64 { c.value() }
fn main() {
    let mut c = Counter(42);
    let a = c.value();
    let b = c.reserve();
    let loan = &c;
    let d = loan.value();
    let e = <Counter as Value>::value(loan);
    let f = through_bound(&c);
    let g = through_bound(&Local(42));
    let h = 42u64.value();
    println!("{a} {b} {d} {e} {f} {g} {h}");
}
"#;
    let main = f.source("src/main.rs", app);
    let exe = f.root.join("target/debug/calls");
    f.compare_library_readers("loan", "model", "model", &main, &exe, b"42 42 42 42 42 42 42\n");
    for (label, client) in [
        ("immutable", app.replace("let mut c =", "let c =")),
        ("conflicting", app.replace("let a = c.value();", "let r = &c;")
            .replace("let loan = &c;", "let a = r.value(); let loan = &c;")),
        ("wrong-impl", app.replace("fn value(&self)", "fn value(self)")),
        ("missing-trait", "fn main() { let _ = model::Counter(42).value(); }".into()),
    ] {
        f.source("src/main.rs", &client);
        for op in ["check", "build"] {
            let out = f.invoke(&format!("{label}-{op}"), f.native_cargo().args([op, "--offline"]));
            let err = String::from_utf8_lossy(&out.stderr);
            assert_eq!(out.status.code(), Some(101), "{err}");
            assert!(err.contains("main.rs") && !err.contains("panicked"), "{err}");
        }
    }
    f.source("src/main.rs", "fn main() { let c = model::Counter(42); println!(\"{}\", model::Value::value(&c)); }\n");
    f.compare_library_readers("qualified", "model", "model", &main, &exe, b"42\n");
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn cargo_native_const_debits_obey_checked_paths_in_both_readers() {
    let f = Fixture::new("checked-constant-debits");
    let manifest = "[package]\nname='debits'\nversion='0.1.0'\nedition='2024'\n[workspace]\n[dependencies]\nmodel={path='model'}\n[profile.dev]\noverflow-checks=";
    f.source("Cargo.toml", &format!("{manifest}true\n"));
    f.source("model/Cargo.toml", "[package]\nname='model'\nversion='0.1.0'\nedition='2024'\n");
    let lib = r#"#![no_std]
pub const fn debit(x: u64, n: u64) -> u64 { x - n }
pub const fn twice(x: u64, n: u64) -> u64 { x - n - n }
pub const fn allowed(skip: bool, enabled: bool, x: u64, n: u64) -> bool {
    skip || enabled && x - n > 0
}
"#;
    f.source("model/src/lib.rs", lib);
    let good = r#"const A: u64 = model::debit(50, 8);
const B: u64 = model::twice(60, 9);
const C: bool = model::allowed(true, true, 0, 1);
const D: bool = model::allowed(false, false, 0, 1);
fn main() { println!("{A} {B} {C} {D}"); }
"#;
    let main = f.source("src/main.rs", good);
    let exe = f.root.join("target/debug/debits");
    f.compare_library_readers("initial", "model", "model", &main, &exe, b"42 42 true false\n");
    let meta = std::fs::read_to_string(f.root.join("initial-check.stdout")).unwrap().lines().find_map(|line| {
        let entry: serde_json::Value = serde_json::from_str(line).ok()?;
        if entry["reason"] != "compiler-artifact" || entry["target"]["name"] != "model" { return None; }
        entry["filenames"].as_array()?.iter().filter_map(|x| x.as_str())
            .find(|x| x.ends_with(".rmeta")).map(PathBuf::from)
    }).unwrap();
    let sdk = std::env::var_os("LUSTR_TEST_ORACLE").unwrap();
    let underflow = good.replace("debit(50, 8)", "debit(0, 1)");
    for (name, bad) in [
        ("first", underflow.clone()),
        ("second", good.replace("twice(60, 9)", "twice(12, 9)")),
        ("reachable", good.replace("true, true", "false, true")),
    ] {
        f.source("src/main.rs", &bad);
        for op in ["check", "build"] {
            let out = f.invoke(&format!("{name}-{op}"), f.native_cargo().args([op, "--offline"]));
            let err = String::from_utf8_lossy(&out.stderr);
            assert_eq!(out.status.code(), Some(101), "{err}");
            assert!(err.contains("E0080") && err.contains("overflow") && err.contains("main.rs"), "{err}");
        }
        let result = f.invoke(&format!("{name}-sdk"), Command::new(&sdk).current_dir(&f.root)
            .env_remove("LD_LIBRARY_PATH").args(["--edition=2024", "--emit=metadata", "--extern"])
            .arg(format!("model={}", meta.display())).arg(&main));
        let err = String::from_utf8_lossy(&result.stderr);
        assert!(!result.status.success() && err.contains("E0080") && err.contains("overflow"), "{err}");
    }
    f.source("src/main.rs", &underflow);
    f.source("Cargo.toml", &format!("{manifest}false\n"));
    f.compare_library_readers("unchecked", "model", "model", &main, &exe, b"18446744073709551615 42 true false\n");
    f.source("Cargo.toml", &format!("{manifest}true\n"));
    f.source("src/main.rs", good);
    f.compare_library_readers("repaired", "model", "model", &main, &exe, b"42 42 true false\n");
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn cargo_native_generic_transfers_keep_transitive_definition_dependencies() {
    let f = Fixture::new("dependent-transfer");
    f.source("Cargo.toml", "[package]\nname='client'\nversion='0.1.0'\nedition='2024'\n[workspace]\n[dependencies]\nmodel={path='model'}\n");
    f.source("model/Cargo.toml", "[package]\nname='model'\nversion='0.1.0'\nedition='2024'\n[dependencies]\nbase={path='../base'}\n");
    f.source("base/Cargo.toml", "[package]\nname='base'\nversion='0.1.0'\nedition='2024'\n");
    let base = "#![no_std]\npub fn adjust(n: u64) -> u64 { n ^ 19 }\n";
    let model = r#"#![no_std]
pub struct Entry<T> { pub left: T, pub right: T }
pub fn place<T>(a: T, b: T) -> Entry<T> { Entry { left: a, right: b } }
pub fn forward<T>(v: T) -> T { v }
pub fn evaluate(n: u64) -> u64 { base::adjust(n) }
"#;
    let client = r#"fn main() {
    let entry = model::place(57u64, 2);
    let flag = model::forward(true);
    println!("{} {flag}", model::evaluate(entry.left));
}
"#;
    let main = f.source("src/main.rs", client);
    let sdk = std::env::var_os("LUSTR_TEST_ORACLE").expect("independent SDK");
    for (label, dependency, provider, expected) in [
        ("original", base.to_owned(), model.to_owned(), b"42 true\n".as_slice()),
        ("dependency", base.replace("19", "18"), model.to_owned(), b"43 true\n"),
        ("moves", base.replace("19", "18"), model.replace("left: a, right: b", "left: b, right: a"), b"16 true\n"),
    ] {
        f.source("base/src/lib.rs", &dependency);
        f.source("model/src/lib.rs", &provider);
        for op in ["check", "build"] {
            let out = f.succeeds(&format!("{label}-{op}"), f.native_cargo().args([op, "--offline", "--message-format=json"]));
            let suffix = if op == "check" { ".rmeta" } else { ".rlib" };
            let artifact = cargo_library_artifact(&out, "model", suffix);
            let base = cargo_library_artifact(&out, "base", suffix);
            let exe = f.root.join("sdk-client");
            let mut cmd = Command::new(&sdk);
            cmd.current_dir(&f.root).env_remove("LD_LIBRARY_PATH").arg("--edition=2024")
                .arg("-L").arg(format!("dependency={}", base.parent().unwrap().display()))
                .arg("--extern").arg(format!("model={}", artifact.display()))
                .arg(&main).arg("-o").arg(&exe);
            if op == "check" { cmd.arg("--emit=metadata"); }
            else if artifact.with_extension("rmeta").exists() {
                cmd.arg("--extern").arg(format!("model={}", artifact.with_extension("rmeta").display()));
            }
            f.succeeds(&format!("{label}-independent-{op}"), &mut cmd);
            if op == "build" {
                assert_eq!(f.succeeds(&format!("{label}-run"), &mut Command::new(f.root.join("target/debug/client"))).stdout, expected);
                assert_eq!(f.succeeds(&format!("{label}-independent-run"), &mut Command::new(&exe)).stdout, expected);
            }
        }
    }
    for (label, src, code) in [
        ("wrong-argument", client.replace("57u64, 2", "57u64, true"), "E0308"),
        ("hidden-dependency", client.replace("model::evaluate", "base::adjust"), "E0433"),
    ] {
        f.source("src/main.rs", &src);
        for op in ["check", "build"] {
            let out = f.invoke(&format!("{label}-{op}"), f.native_cargo().args([op, "--offline"]));
            let err = String::from_utf8_lossy(&out.stderr);
            assert_eq!(out.status.code(), Some(101), "{err}");
            assert!(err.contains(code) && err.contains("main.rs"), "{err}");
        }
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE and LUSTR_TEST_OUTPUT"]
fn cargo_native_structural_transfers_preserve_typed_move_order() {
    let f = Fixture::new("structural-transfers");
    f.source("Cargo.toml", "[package]\nname='client'\nversion='0.1.0'\nedition='2024'\n[workspace]\n[dependencies]\nmodel={package='policy',path='policy'}\n");
    f.source("policy/Cargo.toml", "[package]\nname='policy'\nversion='0.1.0'\nedition='2024'\n");
    let provider = r#"#![no_std]
pub fn swap<T, U>(first: T, second: U) -> (U, T) { (second, first) }
pub fn reverse<V>(a: V, b: V, c: V) -> [V; 3] { [c, b, a] }
pub fn wrap<T>(value: T) -> (T,) { (value,) }
"#;
    f.source("policy/src/lib.rs", provider);
    let source = r#"struct Ticket(u64);
fn main() {
    let ticket = Ticket(42);
    let result = model::swap(ticket, false);
    let value = model::wrap(result.1);
    let n = value.0.0;
    let flag = result.0;
    let numbers = model::reverse(17u64, 23, 31);
    let first = numbers[0];
    let last = numbers[2];
    println!("{n} {flag} {first} {last}");
}
"#;
    let main = f.source("src/main.rs", source);
    let exe = f.root.join("target/debug/client");
    f.compare_library_readers("initial", "policy", "model", &main, &exe, b"42 false 31 17\n");
    f.source("policy/src/lib.rs", &provider.replace("[c, b, a]", "[a, b, c]"));
    f.compare_library_readers("reordered", "policy", "model", &main, &exe, b"42 false 17 31\n");
    for (label, text, code) in [
        ("moved", source.replace("let n =", "let _again = ticket; let n ="), "E0382"),
        ("wrong-array-element", source.replace("23, 31", "false, 31"), "E0308"),
    ] {
        f.source("src/main.rs", &text);
        let out = f.invoke(label, f.native_cargo().args(["check", "--offline"]));
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(101), "{stderr}");
        assert!(stderr.contains(code), "{stderr}");
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn cargo_native_enum_payloads_keep_variant_fields_and_constructor_mir() {
    let f = Fixture::new("enum-payloads");
    f.source("Cargo.toml", "[package]\nname='client'\nversion='0.1.0'\nedition='2024'\n[workspace]\n[dependencies]\nmodel={package='policy',path='policy'}\n");
    f.source("policy/Cargo.toml", "[package]\nname='policy'\nversion='0.1.0'\nedition='2024'\n");
    f.source("policy/src/lib.rs", "#![no_std]\nmod decision;\npub use decision::Choice;\npub struct Request { pub site: decision::Choice }\n");
    let path = "policy/src/decision.rs";
    let initial = "pub enum Choice { None, Local(u64, u32), Peer { size: u64, ready: bool } }\n";
    f.source(path, initial);
    let src = r#"use model::Choice;
fn cost(kind: Choice) -> u64 {
    match kind {
        Choice::None => 0,
        Choice::Local(bytes, count) => bytes + count as u64,
        Choice::Peer { size, ready } => if ready { size } else { 0 },
    }
}
fn main() {
    let request = model::Request { site: Choice::Peer { size: 42, ready: true } };
    println!("{} {} {}", cost(request.site), cost(Choice::Local(30, 11)), cost(Choice::None));
}
"#;
    let main = f.source("src/main.rs", src);
    let binary = f.root.join("target/debug/client");
    f.compare_library_readers("initial", "policy", "model", &main, &binary, b"42 41 0\n");
    // A call expression can bypass the constructor body. Force the SDK
    // to evaluate the constant and reify a real function pointer too.
    let sdk = std::env::var_os("LUSTR_TEST_ORACLE").unwrap();
    let archive = std::fs::read_to_string(f.root.join("initial-build.stdout")).unwrap().lines().find_map(|line| {
        let item: serde_json::Value = serde_json::from_str(line).ok()?;
        if item["reason"] != "compiler-artifact" || item["target"]["name"] != "policy" { return None; }
        item["filenames"].as_array()?.iter().filter_map(|v| v.as_str()).find(|p| p.ends_with(".rlib")).map(PathBuf::from)
    }).expect("provider archive");
    let ctor = f.source("ctor.rs", r#"use model::Choice;
const SITE: Choice = Choice::Local(22, 3);
fn main() {
    let new: fn(u64, u32) -> Choice = std::hint::black_box(Choice::Local);
    assert!(matches!(new(42, 5), Choice::Local(42, 5)));
    assert!(matches!(SITE, Choice::Local(22, 3)));
}
"#);
    let exe = f.root.join("sdk-constructor");
    let mut reify = Command::new(&sdk);
    reify.current_dir(&f.root).env_remove("LD_LIBRARY_PATH")
        .args(["--edition=2024", "--extern"]).arg(format!("model={}", archive.display()));
    let metadata = archive.with_extension("rmeta");
    if metadata.is_file() { reify.arg("--extern").arg(format!("model={}", metadata.display())); }
    f.succeeds("reify", reify.arg(ctor).arg("-o").arg(&exe));
    f.succeeds("reify-run", &mut Command::new(exe));
    f.source(path, "pub enum Choice { Peer { ready: bool, size: u64 }, None, Local(u64, u32) }\n");
    f.compare_library_readers("reordered", "policy", "model", &main, &binary, b"42 41 0\n");
    for (label, bad) in [
        ("arity", src.replace("30, 11", "30")),
        ("field", src.replace("size: 42", "bytes: 42")),
        ("type", src.replace("ready: true", "ready: 1u64")),
    ] {
        f.source("src/main.rs", &bad);
        for op in ["check", "build"] {
            let rejected = f.invoke(&format!("{label}-{op}"), f.native_cargo().args([op, "--offline"]));
            let err = String::from_utf8_lossy(&rejected.stderr);
            assert_eq!(rejected.status.code(), Some(101), "{err}");
            assert!(err.contains("src/main.rs") && !err.contains("panicked"), "{err}");
        }
    }
    f.source("src/main.rs", src);
    f.source(path, &initial.replace("u32", "bool"));
    let stale = f.invoke("field-change", f.native_cargo().args(["check","--offline"]));
    assert!(!stale.status.success() && String::from_utf8_lossy(&stale.stderr).contains("src/main.rs"));
    f.source(path, initial);
    f.compare_library_readers("repaired", "policy", "model", &main, &binary, b"42 41 0\n");
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn cargo_native_generic_enums_preserve_variant_substitutions_and_moves() {
    let f = Fixture::new("generic-enum");
    f.source("Cargo.toml", "[package]\nname='client'\nversion='0.1.0'\nedition='2024'\n[workspace]\n[dependencies]\nmodel={package='policy',path='policy'}\n");
    f.source("policy/Cargo.toml", "[package]\nname='policy'\nversion='0.1.0'\nedition='2024'\n");
    let path = "policy/src/lib.rs";
    let lib = "#![no_std]\npub enum Reply<A, B> { Empty, Ready(A), Failed { error: B, code: u32 } }\npub struct Message<T> { pub reply: Reply<T, bool> }\npub fn forward<A, B>(r: Reply<A, B>) -> Reply<A, B> { r }\n";
    f.source(path, lib);
    let client = r#"use model::Reply;
fn number(x: Reply<u64, bool>) -> u64 {
    match x {
        Reply::Empty => 0,
        Reply::Ready(n) => n,
        Reply::Failed { error, code } => if error { code as u64 } else { 0 },
    }
}
fn main() {
    let m: model::Message<u64> = model::Message { reply: Reply::Ready(42u64) };
    let failure: Reply<u64, bool> = Reply::Failed { error: true, code: 7 };
    let empty: Reply<u64, bool> = Reply::Empty;
    println!("{} {} {}", number(model::forward(m.reply)), number(failure), number(empty));
}
"#;
    let main = f.source("src/main.rs", client);
    let exe = f.root.join("target/debug/client");
    f.compare_library_readers("initial", "policy", "model", &main, &exe, b"42 7 0\n");
    f.source(path, &lib.replace("Ready(A)", "Ready(B)").replace("error: B", "error: A"));
    for op in ["check", "build"] {
        let out = f.invoke(&format!("swapped-{op}"), f.native_cargo().args([op, "--offline"]));
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.code() == Some(101) && err.contains("src/main.rs") && !err.contains("panicked"), "{err}");
    }
    f.source(path, lib);
    f.compare_library_readers("repaired", "policy", "model", &main, &exe, b"42 7 0\n");
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn cargo_native_generic_associated_functions_preserve_the_inherent_owner() {
    let f = Fixture::new("generic-inherent");
    f.source("Cargo.toml", "[package]\nname='client'\nversion='0.1.0'\nedition='2024'\n[workspace]\n[dependencies]\nmodel={package='policy',path='policy'}\n");
    f.source("policy/Cargo.toml", "[package]\nname='policy'\nversion='0.1.0'\nedition='2024'\n");
    let path = "policy/src/lib.rs";
    let library = r#"#![no_std]
pub struct Offer { pub size: u64 }
pub struct Grant { pub size: u64 }
pub fn pair<T>(a: T, b: T) -> (T, T) { (a, b) }
impl Offer {
    pub fn pair<T>(a: T, b: T) -> (T, T) { (b, a) }
    pub fn size(self) -> u64 { self.size }
}
impl Grant { pub fn pair<T>(a: T, b: T) -> (T, T) { (a, b) } }
impl Offer { pub fn id<T>(x: T) -> T { x } }
"#;
    f.source(path, library);
    let client = r#"use model::{Offer, Grant};
fn main() {
    let m = Offer::id(Offer { size: 42 });
    let (x, y) = Offer::pair::<u64>(9, 7);
    let (z, _) = Grant::pair(1u32, 2u32);
    let (a, _) = model::pair(3u64, 4u64);
    println!("{} {} {} {} {}", m.size(), x, y, z, a);
}
"#;
    let main = f.source("src/main.rs", client);
    let exe = f.root.join("target/debug/client");
    f.compare_library_readers("initial", "policy", "model", &main, &exe, b"42 7 9 1 3\n");
    f.source(path, &library.replace("(b, a)", "(a, b)"));
    f.compare_library_readers("edited", "policy", "model", &main, &exe, b"42 9 7 1 3\n");
    for (label, invalid) in [
        ("owner", client.replace("Offer::id(", "Grant::id(")),
        ("root", client.replace("Offer::id(", "model::id(")),
        ("mismatch", client.replace("9, 7", "9, false")),
    ] {
        f.source("src/main.rs", &invalid);
        let out = f.invoke(label, f.native_cargo().args(["check","--offline"]));
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.code() == Some(101) && err.contains("src/main.rs") && !err.contains("panicked"), "{err}");
    }
    f.source("src/main.rs", client);
    f.source(path, library);
    f.compare_library_readers("repaired", "policy", "model", &main, &exe, b"42 7 9 1 3\n");
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn cargo_native_associated_transfer_proofs_keep_nominal_and_module_scope() {
    let f = Fixture::new("associated-proof");
    f.source("Cargo.toml", "[package]\nname='calls'\nversion='0.1.0'\nedition='2024'\n[workspace]\n[dependencies]\nmodel={path='model'}\n");
    f.source("model/Cargo.toml", "[package]\nname='model'\nversion='0.1.0'\nedition='2024'\n");
    f.source("model/src/lib.rs", r#"#![no_std]
pub mod store;
pub struct Offer { pub value: u64, pub ready: bool }
impl Offer { pub fn pair<T>(a: T, b: T) -> (T, T) { (b, a) } }
"#);
    f.source("model/src/store.rs", r#"pub struct Grant { pub value: u64 }
impl Grant { pub fn pair<T>(a: T, b: T) -> (T, T) { (a, b) } }
"#);
    let app = r#"use model::Offer as Request;
use model::store::Grant;
fn main() {
    let (a, b) = Request::pair(1u64, 2u64);
    let (x, y) = Grant::pair(3u32, 4u32);
    println!("{} {} {} {}", a, b, x, y);
}
"#;
    let main = f.source("src/main.rs", app);
    let exe = f.root.join("target/debug/calls");
    f.compare_library_readers("both", "model", "model", &main, &exe, b"2 1 3 4\n");
    let log = f.root.join("proofs.jsonl");
    for op in ["check", "build"] {
        f.succeeds(&format!("proof-{op}"), f.native_cargo()
            .args([op, "--manifest-path", "model/Cargo.toml", "--lib", "--offline"])
            .env("CARGO_TARGET_DIR", f.root.join("verified"))
            .env("CARGO_ENCODED_RUSTFLAGS", "--lustr-verify=pure")
            .env("LUSTR_PROOF_PATH", &log));
        let rows = std::fs::read_to_string(&log).unwrap();
        let last: serde_json::Value = serde_json::from_str(rows.lines().last().unwrap()).unwrap();
        assert_eq!(last["mode"], op);
        assert_eq!(last["module_sources"].as_array().unwrap().len(), 1);
        assert_eq!(last["functions"], 2);
        assert_eq!(last["backend_verified"], false);
        let mut moves = last["linear_transfers"].as_array().unwrap().clone();
        moves.sort_by_key(|t| t["name"].as_str().unwrap().to_string());
        assert_eq!(moves, [
            serde_json::json!({"name":"Offer::pair", "inputs":2, "moves":[1,0]}),
            serde_json::json!({"name":"store::Grant::pair", "inputs":2, "moves":[0,1]}),
        ]);
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn cargo_native_generic_receiver_consumes_the_entire_owner_once() {
    let f = Fixture::new("generic-receiver");
    f.source("Cargo.toml", "[package]\nname='calls'\nversion='0.1.0'\nedition='2024'\n[workspace]\n[dependencies]\nmodel={path='model'}\n");
    f.source("model/Cargo.toml", "[package]\nname='model'\nversion='0.1.0'\nedition='2024'\n");
    let library = r#"#![no_std]
pub struct Grant { pub id: u64, pub quota: u32 }
impl Grant {
    pub fn with<T>(self, data: T) -> (T, Grant) { (data, self) }
    pub fn attach<T>(grant: Grant, data: T) -> (T, Grant) { (data, grant) }
}
"#;
    let path = "model/src/lib.rs";
    f.source(path, library);
    let client = r#"use model::Grant;
fn main() {
    let g = Grant { id: 41, quota: 8 };
    let (n, h) = g.with::<u64>(1);
    let (b, k) = Grant::with(h, true);
    let (m, r) = Grant::attach(k, 7u32);
    println!("{} {} {} {}", r.id + n, b, r.quota, m);
}
"#;
    let main = f.source("src/main.rs", client);
    let exe = f.root.join("target/debug/calls");
    f.compare_library_readers("initial", "model", "model", &main, &exe, b"42 true 8 7\n");
    for (phase, invalid, code) in [
        ("after-move", client.replace("r.id + n", "g.id + n"), "L0301"),
        ("not-method", client.replace("Grant::attach(k, ", "k.attach("), "L0104"),
        ("wrong-type", client.replace("::<u64>(1)", "::<u64>(false)"), "L0110"),
    ] {
        f.source("src/main.rs", &invalid);
        for op in ["check", "build"] {
            let out = f.invoke(&format!("{phase}-{op}"), f.native_cargo().args([op, "--offline"]));
            let err = String::from_utf8_lossy(&out.stderr);
            assert!(out.status.code() == Some(101) && err.contains("src/main.rs") && err.contains(code) && !err.contains("panicked"), "{err}");
        }
    }
    // Keep the exact same function name, input and output types.
    // The method call must be invalidated on this receiver-only edit.
    f.source("src/main.rs", client);
    f.source(path, &library.replace("(self,", "(grant: Grant,").replace("(data, self)", "(data, grant)"));
    let out = f.invoke("lost-receiver", f.native_cargo().args(["check", "--offline"]));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.code() == Some(101) && err.contains("src/main.rs") && err.contains("L0104") && !err.contains("panicked"), "{err}");
    f.source(path, library);
    f.compare_library_readers("repair", "model", "model", &main, &exe, b"42 true 8 7\n");
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn cargo_native_generic_impl_keeps_parent_and_method_substitutions_distinct() {
    let f = Fixture::new("generic-impl");
    f.source("Cargo.toml", "[package]\nname='calls'\nversion='0.1.0'\nedition='2024'\n[workspace]\n[dependencies]\nmodel={path='model'}\n");
    f.source("model/Cargo.toml", "[package]\nname='model'\nversion='0.1.0'\nedition='2024'\n");
    let path = "model/src/lib.rs";
    let provider = r#"#![no_std]
pub struct Grant<T> { pub token: T }
impl<A> Grant<A> {
    pub fn new(token: A) -> Grant<A> { Grant { token } }
    pub fn with<B>(self, data: B) -> (B, Grant<A>) { (data, self) }
    pub fn both<B>(a: A, b: B) -> (A, B) { (a, b) }
}
impl<T> Grant<T> { pub fn retain(self) -> Self { self } }
"#;
    f.source(path, provider);
    let client = r#"use model::Grant;
fn main() {
    let g = Grant::<u64>::new(42);
    let (n, h) = g.with::<bool>(true);
    let (b, r) = Grant::with(h.retain(), 7u32);
    let (x, y) = Grant::<u32>::both::<u64>(5, 9);
    let other = Grant::new(false);
    println!("{} {} {} {} {} {}", r.token, n, b, x, y, other.token);
}
"#;
    let main = f.source("src/main.rs", client);
    let exe = f.root.join("target/debug/calls");
    f.compare_library_readers("initial", "model", "model", &main, &exe, b"42 true 7 5 9 false\n");
    for (phase, invalid) in [
        ("moved", client.replace("r.token,", "g.token,")),
        ("owner", client.replace("::<u64>::new(42)", "::<bool>::new(42)")),
        ("method", client.replace("::<bool>(true)", "::<u64>(true)")),
        ("extra-owner", client.replace("::<u64>::new(42)", "::<u64, u64>::new(42)")),
        ("extra-method", client.replace("::<bool>(true)", "::<bool, bool>(true)")),
    ] {
        f.source("src/main.rs", &invalid);
        for op in ["check", "build"] {
            let out = f.invoke(&format!("{phase}-{op}"), f.native_cargo().args([op, "--offline"]));
            let err = String::from_utf8_lossy(&out.stderr);
            assert!(out.status.code() == Some(101) && err.contains("src/main.rs") && !err.contains("panicked"), "{err}");
        }
    }
    f.source("src/main.rs", client);
    f.source(path, &provider.replace("-> (A, B) { (a, b) }", "-> (B, A) { (b, a) }"));
    f.compare_library_readers("edited", "model", "model", &main, &exe, b"42 true 7 9 5 false\n");
    f.source(path, provider);
    f.compare_library_readers("repair", "model", "model", &main, &exe, b"42 true 7 5 9 false\n");
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn cargo_native_generic_field_moves_preserve_private_ownership_and_order() {
    let f = Fixture::new("generic-fields");
    f.source("Cargo.toml", "[package]\nname='calls'\nversion='0.1.0'\nedition='2024'\n[workspace]\n[dependencies]\nmodel={path='model'}\n");
    f.source("model/Cargo.toml", "[package]\nname='model'\nversion='0.1.0'\nedition='2024'\n");
    let path = "model/src/lib.rs";
    let provider = r#"#![no_std]
pub struct Checked<T>(T);
impl<T> Checked<T> {
    pub fn new(value: T) -> Self { Checked(value) }
    pub fn into_target(self) -> T { self.0 }
}
pub struct Joint<A, B>(A, B);
impl<A, B> Joint<A, B> {
    pub fn new(a: A, b: B) -> Self { Joint(a, b) }
    pub fn into_targets(self) -> (A, B) { (self.0, self.1) }
}
"#;
    f.source(path, provider);
    let client = r#"use model::{Checked, Joint};
fn main() {
    let owner = Checked::new(45u64);
    let targets = Joint::new(owner, Checked::new(7u32));
    let (a, b) = targets.into_targets();
    println!("{} {}", a.into_target(), Checked::into_target(b));
}
"#;
    let main = f.source("src/main.rs", client);
    let exe = f.root.join("target/debug/calls");
    f.compare_library_readers("initial", "model", "model", &main, &exe, b"45 7\n");
    for (phase, invalid) in [
        ("moved", client.replace("a.into_target()", "owner.into_target()")),
        ("twice", client.replace("a.into_target()", "targets.into_targets().0.into_target()")),
        ("private", client.replace("a.into_target()", "a.0")),
    ] {
        f.source("src/main.rs", &invalid);
        for op in ["check", "build"] {
            let out = f.invoke(&format!("{phase}-{op}"), f.native_cargo().args([op, "--offline"]));
            let err = String::from_utf8_lossy(&out.stderr);
            assert!(out.status.code() == Some(101) && err.contains("src/main.rs") && !err.contains("panicked"), "{err}");
        }
    }
    f.source("src/main.rs", client);
    f.source(path, &provider.replace("(A, B) { (self.0, self.1)", "(B, A) { (self.1, self.0)"));
    f.compare_library_readers("edited", "model", "model", &main, &exe, b"7 45\n");
    f.source(path, provider);
    f.compare_library_readers("repair", "model", "model", &main, &exe, b"45 7\n");
    let log = f.root.join("proofs.jsonl");
    for op in ["check", "build"] {
        f.succeeds(&format!("proof-{op}"), f.native_cargo()
            .args([op, "--manifest-path", "model/Cargo.toml", "--lib", "--offline"])
            .env("CARGO_TARGET_DIR", f.root.join("verified"))
            .env("CARGO_ENCODED_RUSTFLAGS", "--lustr-verify=pure")
            .env("LUSTR_PROOF_PATH", &log));
        let rows = std::fs::read_to_string(&log).unwrap();
        let last: serde_json::Value = serde_json::from_str(rows.lines().last().unwrap()).unwrap();
        assert_eq!(last["mode"], op);
        assert_eq!(last["schema"], "lustr-purity-v3");
        assert_eq!(last["functions"], 4);
        assert_eq!(last["backend_verified"], false);
        let mut moves = last["linear_transfers"].as_array().unwrap().clone();
        moves.sort_by_key(|t| t["name"].as_str().unwrap().to_string());
        assert_eq!(moves, [
            serde_json::json!({"name":"Checked::into_target", "inputs":1, "receiver_fields":1, "moves":[0]}),
            serde_json::json!({"name":"Checked::new", "inputs":1, "moves":[0]}),
            serde_json::json!({"name":"Joint::into_targets", "inputs":1, "receiver_fields":2, "moves":[0,1]}),
            serde_json::json!({"name":"Joint::new", "inputs":2, "moves":[0,1]}),
        ]);
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn cargo_native_must_use_survives_metadata_and_removal() {
    let f = Fixture::new("must-use");
    f.source("Cargo.toml", "[package]\nname='calls'\nversion='0.1.0'\nedition='2024'\n[workspace]\n[dependencies]\nmodel={path='model'}\n");
    f.source("model/Cargo.toml", "[package]\nname='model'\nversion='0.1.0'\nedition='2024'\n");
    let provider = r#"#![no_std]
/// Owns a reservation.
#[must_use]
pub struct Checked<T>(T);
impl<T> Checked<T> {
    pub fn new(value: T) -> Self { Checked(value) }
    pub fn into_target(self) -> T { self.0 }
}
"#;
    f.source("src/main.rs", "use model::Checked; fn main() { let x = Checked::new(45u64); println!(\"{}\", x.into_target()); }");
    let ignored = f.source("ignored.rs", "fn main() { model::Checked::new(45u64); }");
    let sdk = std::env::var_os("LUSTR_TEST_ORACLE").expect("independent SDK");
    for (phase, required) in [("marked", true), ("removed", false), ("restored", true)] {
        let src = if required { provider.to_owned() } else { provider.replace("#[must_use]", "") };
        f.source("model/src/lib.rs", &src);
        for (op, ext) in [("check", ".rmeta"), ("build", ".rlib")] {
            let label = format!("{phase}-{op}");
            let output = f.succeeds(&label, f.native_cargo().args([op, "--offline", "--message-format=json"]));
            let artifact = cargo_library_artifact(&output, "model", ext);
            let mut reader = Command::new(&sdk);
            reader.current_dir(&f.root).env_remove("LD_LIBRARY_PATH")
                .args(["--edition=2024", "--emit=metadata", "-Dunused-must-use", "--extern"])
                .arg(format!("model={}", artifact.display()));
            if op == "build" && artifact.with_extension("rmeta").exists() {
                let sidecar = cargo_library_artifact(&output, "model", ".rmeta");
                assert_eq!(sidecar, artifact.with_extension("rmeta"));
                reader.arg("--extern").arg(format!("model={}", sidecar.display()));
            }
            let result = f.invoke(&format!("{label}-oracle"),
                reader.arg(&ignored).arg("-o").arg(f.root.join("lint.rmeta")));
            let err = String::from_utf8_lossy(&result.stderr);
            if required {
                assert!(result.status.code() == Some(1) && err.contains("must be used") && err.contains("Checked"), "{err}");
            } else {
                assert!(result.status.success(), "{err}");
            }
        }
        assert_eq!(f.succeeds(&format!("{phase}-run"), &mut Command::new(f.root.join("target/debug/calls"))).stdout, b"45\n");
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn cargo_native_all_stable_x86_feature_implications_match_sdk() {
    let f = Fixture::new("target-feature-closure");
    let oracle = std::env::var_os("LUSTR_TEST_ORACLE").expect("independent SDK");
    for &(feature, _) in transport_protocol::library_contract::X86_FEATURES {
        let mut cases = vec![vec![format!("-Ctarget-feature=+{feature}")]];
        if !matches!(feature, "sse" | "sse2" | "fxsr") {
            cases.push(vec![format!("-Ctarget-feature=+{feature},+avx512vl"), format!("-Ctarget-feature=-{feature}")]);
        }
        for (case, flags) in cases.iter().enumerate() {
            let get = |lane: &str, command: &mut Command| f.succeeds(&format!("{lane}-{feature}-{case}"),
                command.current_dir(&f.root).env_remove("LD_LIBRARY_PATH").arg("--print=cfg").args(flags)).stdout;
            assert_eq!(get("native", f.command("rustc").env("LUSTR_DENY_RUST_DRIVER", "1")),
                get("sdk", &mut Command::new(&oracle)), "{flags:?}");
        }
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn cargo_native_target_features_match_discovery_and_invalidate_consumers() {
    let f = Fixture::new("target-features");
    let oracle = std::env::var_os("LUSTR_TEST_ORACLE").expect("independent SDK");
    for (i, flags) in [
        &["-C", "target-feature=+aes"][..],
        &["-Ctarget-feature=+avx2,+bmi1"],
        &["--codegen=target-feature=+avx2,-sse4.2"],
        &["-Ctarget-feature=+aes", "-Ctarget-feature=-aes,+sha"],
        &["-Ctarget-feature=+avx512f,+vaes", "--cfg", "helper"],
        &["-Ctarget-feature=+sse2,+xsaveopt"],
    ].iter().enumerate() {
        let mut discovery = f.command("rustc");
        discovery.env("LUSTR_DENY_RUST_DRIVER", "1");
        let get = |label: &str, cmd: &mut Command| f.succeeds(&format!("{label}-{i}"),
            cmd.current_dir(&f.root).env_remove("LD_LIBRARY_PATH").arg("--print=cfg").args(*flags)).stdout;
        assert_eq!(get("native", &mut discovery), get("sdk", &mut Command::new(&oracle)));
    }
    f.source("Cargo.toml", "[package]\nname='calls'\nversion='0.1.0'\nedition='2024'\n[workspace]\n[dependencies]\nmodel={path='model'}\n");
    f.source("model/Cargo.toml", "[package]\nname='model'\nversion='0.1.0'\nedition='2024'\n");
    f.source("model/src/lib.rs", r#"#![no_std]
#[cfg(target_feature="aes")]
pub fn value() -> u64 { 42 }
#[cfg(not(target_feature="aes"))]
pub fn value() -> u64 { 7 }
"#);
    f.source("src/main.rs", r#"fn main() {
    println!("{} {} {}", model::value(), cfg!(target_feature="aes"), cfg!(target_feature="sse4.2"));
}"#);
    for (case, flags, expected) in [
        ("aes", "+aes", "42 true false\n"),
        ("changed", "-aes,+avx2", "7 false true\n"),
        ("restored", "+aes,+avx2,-sse4.2", "42 true false\n"),
    ] {
        let out = f.succeeds(case, f.native_cargo().args(["run", "--offline"])
            .env("CARGO_ENCODED_RUSTFLAGS", format!("-Ctarget-feature={flags}")));
        assert_eq!(out.stdout, expected.as_bytes());
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn cargo_native_c_union_layout_and_metadata_follow_field_edits() {
    let f = Fixture::new("union-abi");
    f.source("Cargo.toml", "[package]\nname='calls'\nversion='0.1.0'\nedition='2024'\n[workspace]\n[dependencies]\nmodel={path='model'}\n");
    f.source("model/Cargo.toml", "[package]\nname='model'\nversion='0.1.0'\nedition='2024'\n");
    let path = "model/src/lib.rs";
    let provider = r#"#![no_std]
#[repr(C)]
pub union Word { pub bytes: [u8; 8], pub integer: u64 }
#[repr(C)]
pub struct Frame { pub header: u8, pub payload: Word }
pub fn bytes() -> usize { core::mem::size_of::<Word>() }
pub fn alignment() -> usize { core::mem::align_of::<Frame>() }
"#;
    let main = f.source("src/main.rs", r#"use model::{Frame, Word};
fn main() {
    let a = core::mem::size_of::<Word>();
    let b = core::mem::align_of::<Word>();
    let c = core::mem::size_of::<Frame>();
    assert_eq!(model::bytes(), a);
    assert_eq!(model::alignment(), b);
    println!("{} {} {}", a, b, c);
}
"#);
    let exe = f.root.join("target/debug/calls");
    for (phase, count, expected) in [
        ("initial", 8, "8 8 16\n"), ("edited", 12, "16 8 24\n"), ("repair", 8, "8 8 16\n")
    ] {
        f.source(path, &provider.replace("[u8; 8]", &format!("[u8; {count}]")));
        f.compare_library_readers(phase, "model", "model", &main, &exe, expected.as_bytes());
    }
    f.source(path, "#![no_std]\npub struct Token(pub u64);\n#[repr(C)] pub union Bad { pub token: Token }\n");
    let rejected = f.invoke("non-copy", f.native_cargo().args(["check", "--offline", "-p", "model"]));
    assert_eq!(rejected.status.code(), Some(101));
    assert!(String::from_utf8_lossy(&rejected.stderr).contains("a union field must implement Copy"));
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn cargo_native_c_functions_preserve_the_calling_convention_across_edits() {
    let f = Fixture::new("abi-c-fns");
    f.source("Cargo.toml", "[package]\nname='calls'\nversion='0.1.0'\nedition='2024'\n[workspace]\n[dependencies]\nmodel={path='model'}\n");
    f.source("model/Cargo.toml", "[package]\nname='model'\nversion='0.1.0'\nedition='2024'\n");
    let oracle = std::env::var_os("LUSTR_TEST_ORACLE").expect("independent SDK");
    let path = "model/src/lib.rs";
    let provider = r#"#![no_std]
pub extern "C" fn mask(n: u64) -> u64 { n ^ 19 }
pub extern "C" fn join(a: i32, b: i32) -> i32 { a | b }
"#;
    let client = r#"fn apply(cb: extern "C" fn(u64) -> u64, x: u64) -> u64 { cb(x) }
fn main() {
    let cb: extern "C" fn(i32, i32) -> i32 = model::join;
    println!("{} {}", apply(model::mask, 57), cb(-8, 3));
}
"#;
    let exe = f.root.join("target/debug/calls");
    for (phase, c) in [("initial", true), ("changed", false), ("restored", true)] {
        let rust = |s: &str| s.replace("extern \"C\" ", "");
        f.source(path, &if c { provider.to_owned() } else { rust(provider) });
        let main = f.source("src/main.rs", &if c { client.to_owned() } else { rust(client) });
        f.compare_library_readers(phase, "model", "model", &main, &exe, b"42 -5\n");
        let check = f.succeeds(&format!("{phase}-provider"), f.native_cargo()
            .args(["check", "--offline", "-p", "model", "--message-format=json"]));
        let artifact = cargo_library_artifact(&check, "model", ".rmeta");
        f.source("src/main.rs", &if c { rust(client) } else { client.to_owned() });
        let mismatch = f.invoke(&format!("{phase}-mismatch"), f.native_cargo().args(["check", "--offline"]));
        assert_eq!(mismatch.status.code(), Some(101));
        assert!(String::from_utf8_lossy(&mismatch.stderr).contains("E0308"));
        let mismatch = f.invoke(&format!("{phase}-sdk-mismatch"), Command::new(&oracle)
            .current_dir(&f.root).env_remove("LD_LIBRARY_PATH").args(["--edition=2024", "--emit=metadata", "--extern"])
            .arg(format!("model={}", artifact.display())).arg(&main));
        assert!(!mismatch.status.success());
        assert!(String::from_utf8_lossy(&mismatch.stderr).contains("E0308"));
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn cargo_native_callback_abi_survives_library_edits() {
    let f = Fixture::new("abi-callbacks");
    f.source("Cargo.toml", "[package]\nname='calls'\nversion='0.1.0'\nedition='2024'\n[workspace]\n[dependencies]\nmodel={path='model'}\n");
    f.source("model/Cargo.toml", "[package]\nname='model'\nversion='0.1.0'\nedition='2024'\n");
    let provider = r#"#![no_std]
pub fn apply(call: extern "C" fn(u64) -> u64, value: u64) -> u64 { call(value) }
pub fn combine(x: i32, f: extern "C" fn(i32, i32) -> i32, y: i32) -> i32 { f(x, y) }
"#;
    let client = r#"extern "C" fn mask(x: u64) -> u64 { x ^ 19 }
extern "C" fn join(x: i32, y: i32) -> i32 { x | y }
fn main() {
    println!("{} {}", model::apply(mask, 57), model::combine(-8, join, 3));
}
"#;
    let exe = f.root.join("target/debug/calls");
    for (phase, c) in [("initial", true), ("changed", false), ("restored", true)] {
        let adapt = |s: &str| if c { s.to_owned() } else { s.replace("extern \"C\" ", "") };
        f.source("model/src/lib.rs", &adapt(provider));
        if phase != "initial" {
            let mismatch = f.invoke(&format!("{phase}-mismatch"), f.native_cargo().args(["check", "--offline"]));
            assert_eq!(mismatch.status.code(), Some(101));
            assert!(String::from_utf8_lossy(&mismatch.stderr).contains("E0308"));
        }
        let main = f.source("src/main.rs", &adapt(client));
        f.compare_library_readers(phase, "model", "model", &main, &exe, b"42 -5\n");
    }
    // An unconstrained callback can carry effects even with an integer ABI.
    let log = f.root.join("callback.jsonl");
    let denied = f.invoke("pure", f.native_cargo().args(["check", "--offline", "-p", "model"])
        .env("CARGO_ENCODED_RUSTFLAGS", "--lustr-verify=pure")
        .env("CARGO_TARGET_DIR", f.root.join("checked")).env("LUSTR_PROOF_PATH", &log));
    assert_eq!(denied.status.code(), Some(101));
    assert!(String::from_utf8_lossy(&denied.stderr).contains("verification failed for pure contract: apply"));
    assert!(!log.try_exists().unwrap() || std::fs::read(&log).unwrap().is_empty());

    let plain = f.succeeds("no-debug", f.native_cargo().args(["run", "--offline", "--quiet"])
        .env("CARGO_TARGET_DIR", f.root.join("plain")).env("CARGO_PROFILE_DEV_DEBUG", "0"));
    assert_eq!(plain.stdout, b"42 -5\n");

    f.source("model/src/lib.rs", r#"#![no_std]
fn increment(i: u64) -> u64 { i + 1 }
pub extern "C" fn forward(i: u64) -> u64 { increment(i) }
"#);
    let unwinding = f.invoke("overflow", f.native_cargo().args(["build", "--offline", "-p", "model"])
        .env("CARGO_TARGET_DIR", f.root.join("unwinding")));
    assert_eq!(unwinding.status.code(), Some(101));
    assert!(String::from_utf8_lossy(&unwinding.stderr).contains("C boundary requires panic termination"));
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn cargo_native_symbol_names_follow_checked_export_attributes() {
    let f = Fixture::new("abi-export");
    f.source("Cargo.toml", "[package]\nname='calls'\nversion='0.1.0'\nedition='2024'\n[workspace]\n[dependencies]\nmodel={path='model'}\n");
    f.source("model/Cargo.toml", "[package]\nname='model'\nversion='0.1.0'\nedition='2024'\n");
    let path = "model/src/lib.rs";
    let provider = r#"#![no_std]
#[unsafe(no_mangle)]
pub fn exported_mask(x: u64) -> u64 { x ^ 19 }
#[unsafe(no_mangle)]
pub extern "C" fn exported_union(x: i32, y: i32) -> i32 { x | y }
"#;
    let main = f.source("src/main.rs", r#"fn main() {
    println!("{} {}", model::exported_mask(57), model::exported_union(-8, 3));
}
"#);
    let exe = f.root.join("target/debug/calls");
    for (phase, exposed) in [("initial", true), ("mangled", false), ("repair", true)] {
        f.source(path, &if exposed { provider.to_owned() } else { provider.replace("#[unsafe(no_mangle)]", "") });
        f.compare_library_readers(phase, "model", "model", &main, &exe, b"42 -5\n");
        let output = f.succeeds(&format!("{phase}-artifact"), f.native_cargo()
            .args(["build", "--offline", "--message-format=json", "-p", "model"]));
        let lib = cargo_library_artifact(&output, "model", ".rlib");
        let nm = f.succeeds(&format!("{phase}-nm"), Command::new("nm").args(["--defined-only", "-g"]).arg(lib));
        for name in ["exported_mask", "exported_union"] {
            let count = String::from_utf8_lossy(&nm.stdout).lines().filter(|line| line.split_whitespace().last() == Some(name)).count();
            assert_eq!(count, usize::from(exposed), "{phase} {name}");
        }
    }
    f.source(path, &format!("#![forbid(unsafe_code)]\n{provider}"));
    let disallowed = f.invoke("forbidden", f.native_cargo().args(["check", "--offline", "-p", "model"]));
    assert_eq!(disallowed.status.code(), Some(101));
    assert!(String::from_utf8_lossy(&disallowed.stderr).contains("no_mangle"));
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "requires LUSTR_TEST_PACKAGE, LUSTR_TEST_OUTPUT and independent LUSTR_TEST_ORACLE"]
fn cargo_native_c_literal_views_preserve_raw_utf8_bytes_and_terminators() {
    let f = Fixture::new("abi-c-bytes");
    f.source("Cargo.toml", "[package]\nname='calls'\nversion='0.1.0'\nedition='2024'\n[workspace]\n[dependencies]\nmodel={path='model'}\n");
    f.source("model/Cargo.toml", "[package]\nname='model'\nversion='0.1.0'\nedition='2024'\n");
    let path = "model/src/lib.rs";
    let provider = r##"#![no_std]
pub fn size() -> usize { c"é\xff".to_bytes().len() }
pub fn raw() -> usize { cr#"a\n"#.to_bytes_with_nul().len() }
pub fn empty() -> bool { c"".to_bytes().is_empty() }
"##;
    let main = f.source("src/main.rs", r#"fn main() {
    let bytes: &[u8] = c"中\xfe".to_bytes_with_nul();
    println!("{} {} {} {} {} {}", model::size(), model::raw(), model::empty(), bytes[0], bytes[3], bytes[4]);
}
"#);
    let exe = f.root.join("target/debug/calls");
    for (phase, s, expected) in [
        ("initial", "é", "3 4 true 228 254 0\n"),
        ("edited", "q", "2 4 true 228 254 0\n"),
        ("repair", "é", "3 4 true 228 254 0\n"),
    ] {
        f.source(path, &provider.replace("é", s));
        f.compare_library_readers(phase, "model", "model", &main, &exe, expected.as_bytes());
    }
    f.source(path, &provider.replace("é", "\\x00"));
    let rejected = f.invoke("nul", f.native_cargo().args(["check", "--offline", "-p", "model"]));
    assert_eq!(rejected.status.code(), Some(101));
    assert!(String::from_utf8_lossy(&rejected.stderr).contains("C string"));
}
