//! Parse direct Rust compiler requests and the pinned Cargo unit options.
//! Unsupported options remain refusals; this adapter never reads Rust source.
use crate::{
    Native,
    library_contract::{
        DebugInfo, Edition, ExecutableExtern, ExternMetadata, LibraryKey, LibraryOptions,
        CompilerCfg, OptLevel, SDK_RECEIPT, SplitDebug, Strip, TARGET, classify_cfg,
    },
};
use std::{collections::{BTreeMap,BTreeSet}, ffi::OsString, path::PathBuf};

pub(crate) fn parse(args: &[OsString], invalid_metadata_option: &mut bool) -> Option<Native> {
    if !crate::library_contract::supported_host() {return None;}
    let mut source = None;
    let mut name = None;
    let mut kind = None;
    let mut test = false;
    let mut custom_test = false;
    let mut allow_dead_code_pub_in_binary = false;
    let mut edition = None;
    let mut target = None;
    let mut out_dir = None;
    let mut output_file = None;
    let mut no_color = false;
    let mut emits = Vec::new();
    let mut error_format = None;
    let mut json = None;
    let mut cfg = BTreeSet::new();
    let mut target_options = Vec::new();
    let mut check_cfg = Vec::new();
    let mut features = BTreeSet::new();
    let mut search_paths = Vec::new();
    let mut externs = Vec::new();
    let mut codegen = BTreeMap::new();
    let mut options = LibraryOptions::default();
    let mut unstable_options = false;
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].to_str()?;
        let mut value = |flag: &str| -> Option<&str> {
            if arg == flag { i += 1; args.get(i)?.to_str() }
            else { arg.strip_prefix(flag)?.strip_prefix('=') }
        };
        let mut unique = |slot: &mut Option<String>, flag: &str| -> Option<()> {
            if slot.is_some() { return None; }
            *slot = Some(value(flag)?.to_owned()); Some(())
        };
        if arg == "--crate-name" || arg.starts_with("--crate-name=") { unique(&mut name,"--crate-name")?; }
        else if arg == "--crate-type" || arg.starts_with("--crate-type=") { unique(&mut kind,"--crate-type")?; }
        else if arg == "--test" {
            if test { return None; }
            test = true;
        }
        else if arg == "--cfg" || arg.starts_with("--cfg=") {
            match classify_cfg(value("--cfg")?)? {
                CompilerCfg::Test => custom_test = true,
                CompilerCfg::Feature(name) => { features.insert(name); }
                CompilerCfg::Custom(spec) => { cfg.insert(spec.to_owned()); }
            }
        }
        else if arg == "--edition" || arg.starts_with("--edition=") { unique(&mut edition,"--edition")?; }
        else if arg == "--target" || arg.starts_with("--target=") { unique(&mut target,"--target")?; }
        else if arg == "--out-dir" || arg.starts_with("--out-dir=") { unique(&mut out_dir,"--out-dir")?; }
        else if let Some(path) = arg.strip_prefix("-o") {
            if output_file.is_some() { return None; }
            output_file = Some(if path.is_empty() { i += 1; args.get(i)?.clone() } else { path.into() });
        }
        else if arg == "--color" || arg.starts_with("--color=") {
            if no_color || value("--color")? != "never" { return None; }
            no_color = true;
        }
        else if arg == "--emit" || arg.starts_with("--emit=") { emits.extend(value("--emit")?.split(',')); }
        else if arg == "--error-format" || arg.starts_with("--error-format=") { unique(&mut error_format,"--error-format")?; }
        else if arg == "--json" || arg.starts_with("--json=") { unique(&mut json,"--json")?; }
        else if arg == "--check-cfg" || arg.starts_with("--check-cfg=") { check_cfg.push(value("--check-cfg")?.to_owned()); }
        else if arg == "--extern" || arg.starts_with("--extern=") {
            externs.push(value("--extern")?);
        }
        else if arg == "-L" || arg.starts_with("-L") {
            let value = if arg == "-L" { i += 1; args.get(i)?.to_str()? } else { &arg[2..] };
            search_paths.push(std::path::absolute(value.strip_prefix("dependency=")?).ok()?);
        } else if arg == "-g" {
            options.debug.info = DebugInfo::Full;
        } else if arg == "-O" {
            if codegen.insert("opt-level".into(), "2".into()).is_some() { return None; }
        } else if arg.starts_with("-C") || arg == "--codegen" || arg.starts_with("--codegen=") {
            let value = if arg.starts_with("--") { value("--codegen")? }
                else if arg == "-C" { i += 1; args.get(i)?.to_str()? } else { &arg[2..] };
            let (key,value) = value.split_once('=')?;
            match key {
                // Rust resolves -g and the explicit level in argument order.
                "target-feature" | "target_feature" => target_options.push(value),
                "debuginfo" => options.debug.info = DebugInfo::parse(value)?,
                "split-debuginfo" => options.debug.split = SplitDebug::parse(value)?,
                "strip" => options.debug.strip = Strip::parse(value)?,
                _ if codegen.insert(key.to_owned(),value.to_owned()).is_some() => return None,
                _ => {}
            }
        } else if arg == "-Z" || arg.starts_with("-Z") {
            let value = if arg == "-Z" { i += 1; args.get(i)?.to_str()? } else { &arg[2..] };
            if value == "checksum-hash-algorithm=blake3" {
                options.checksum_blake3 = true;
            } else if value == "unstable-options" && !unstable_options {
                unstable_options = true;
            } else {
                let setting = match value.strip_prefix("embed-metadata=")? {
                    "y" | "yes" | "on" | "true" => true,
                    "n" | "no" | "off" | "false" => false,
                    _ => {
                        *invalid_metadata_option = true;
                        return None;
                    }
                };
                // cargo rustc appends the user's override after its own
                // -Zembed-metadata=no. Validate every value, then use the last.
                options.embed_metadata = Some(setting);
            }
        } else if arg == "--warn" || arg.starts_with("--warn=") {
            // Cargo spells out the default level alongside its check-cfg
            // declarations. Keep those declarations on the resolver key.
            // The native resolver still stops on an unknown name (L0520).
            if !matches!(value("--warn")?, "unexpected_cfgs" | "unexpected-cfgs") { return None; }
        } else if arg == "--force-warn" || arg.starts_with("--force-warn=") {
            if options.force_warn_unused_crate_dependencies || value("--force-warn")? != "unused_crate_dependencies" { return None; }
            options.force_warn_unused_crate_dependencies = true;
        } else if arg == "--deny" || arg.starts_with("--deny=") || arg.starts_with("-D") {
            // As for [lints.rust] in resolve/cargo.rs, the native parser
            // rejects unsafe blocks, declarations and unsafe attributes.
            // Leave the original request intact for all other lint policies.
            let lint = if arg == "-D" { i += 1; args.get(i)?.to_str()? }
                else if let Some(lint) = arg.strip_prefix("-D") { lint }
                else { value("--deny")? };
            if !matches!(lint, "unsafe_code" | "unsafe-code") { return None; }
        } else if arg == "-Adead_code_pub_in_binary" {
            // Cargo gives library test executables the pinned Rust lint's
            // default Allow level. No dead-code lint is enabled by this request.
            allow_dead_code_pub_in_binary = true;
        } else if (arg == "-" || !arg.starts_with('-') && arg.ends_with(".rs")) && source.is_none() { source = Some(arg.to_owned()); }
        else { return None; }
        i += 1;
    }
    let custom_test = custom_test && !test;
    let test_target = test || custom_test;
    let library = matches!(kind.as_deref(), Some("lib" | "rlib"));
    let static_library = kind.as_deref() == Some("staticlib");
    if static_library && test_target { return None; }
    let binary = static_library || matches!(kind.as_deref(), None | Some("bin"));
    if !(library || binary) || (test_target && library) || (allow_dead_code_pub_in_binary && !test_target)
        || target.as_deref().is_some_and(|v| v != TARGET) { return None; }
    let edition = match edition.as_deref()? {
        "2024" => Edition::Rust2024,
        "2021" if binary => Edition::Rust2021,
        _ => return None,
    };
    let mut explicit_emit_path = false;
    if let [field] = emits.as_mut_slice() && let Some((emit, path)) = field.split_once('=') {
        if path.is_empty() || output_file.is_some() { return None; }
        output_file = Some(path.into());
        explicit_emit_path = true;
        *field = emit;
    }
    // Plain binary requests keep the lightweight direct driver. Cargo's
    // multi-output units always include dep-info, even when passed via rustc.
    let emit_object = binary && emits == ["obj"];
    let standalone = !test_target && !emits.contains(&"dep-info")
        && (library || emit_object || !externs.is_empty()
            || (edition == Edition::Rust2021 && (output_file.is_some() || !emits.is_empty())) || name.is_some() || out_dir.is_some() || explicit_emit_path
            || (output_file.is_some() && emits == ["metadata"]));
    if (unstable_options && !standalone) || ((unstable_options || options.checksum_blake3 || options.embed_metadata.is_some())
        && std::env::var_os("RUSTC_BOOTSTRAP").is_some_and(|value| value == "-1")) {
        return None;
    }
    if !standalone && !test_target && kind.is_none() { return None; }
    if standalone && emits.is_empty() { emits.push("link"); }
    let check = match (emits.len(), emits.into_iter().collect::<BTreeSet<_>>()) {
        (1, fields) if standalone && fields.contains("metadata") => true,
        (1, fields) if standalone && (fields.contains("link") || emit_object) => false,
        (2, fields) if standalone && library && fields == BTreeSet::from(["link", "metadata"]) => {
            if output_file.is_some() { return None; }
            options.metadata_sidecar = true;
            false
        }
        (2, fields) if binary && fields == BTreeSet::from(["dep-info", "link"]) => false,
        (2, fields) if fields == BTreeSet::from(["dep-info", "metadata"]) => true,
        (3, fields) if !binary && fields == BTreeSet::from(["dep-info", "metadata", "link"]) => false,
        _ => return None,
    };
    if (check || binary) && options.embed_metadata.is_some() { return None; }
    let cargo_json = match error_format.as_deref() {
        None | Some("human") if json.is_none() => false,
        Some("json") => {
            let fields = json?.split(',').map(str::to_owned).collect::<Vec<_>>();
            if fields.len() != 4 || fields.iter().map(String::as_str).collect::<BTreeSet<_>>()
                != BTreeSet::from(["diagnostic-rendered-ansi","artifacts","future-incompat","unused-externs-silent"]) { return None; }
            true
        },
        _ => return None,
    };
    let metadata = if standalone { codegen.remove("metadata").unwrap_or_default() } else { codegen.remove("metadata")? };
    let extra_filename = codegen.remove("extra-filename").unwrap_or_default();
    let panic = match codegen.remove("panic").as_deref() {
        Some("abort") => "panic=abort",
        None | Some("unwind") => "panic=unwind",
        _ => return None,
    };
    // Cargo omits embed-bitcode=no when the final executable requests
    // ThinLTO. Preserve that distinction and reject incompatible flags.
    let thin_lto = match codegen.remove("lto").as_deref() {
        None => false,
        Some("thin") => true,
        _ => return None,
    };
    match (thin_lto, codegen.remove("embed-bitcode").as_deref()) {
        (true, None | Some("yes"|"on"|"true"|"y")) => {}
        (false, Some("no"|"off"|"false"|"n")) => {}
        // A linked Rust library embeds LLVM bitcode by default. Until
        // native objects carry that bitcode, require an explicit opt-out.
        (false, None) if standalone && (binary || check) => {}
        (false, Some("yes"|"on"|"true"|"y")) if standalone && check => {}
        _ => return None,
    }
    let optimization = match codegen.remove("opt-level") {
        Some(value) => OptLevel::parse(&value)?,
        None => OptLevel::None,
    };
    let single_codegen_unit = match codegen.remove("codegen-units").as_deref() {
        None => false,
        Some("1") if standalone => true,
        _ => return None,
    };
    for (key,value) in &codegen {
        let represented = match key.as_str() {
            // Cargo also supplies this directory for panic=abort. The
            // native session owns incremental reuse for either strategy.
            // Keep the standalone request restrictions independent.
            "incremental" => (!standalone || check || !binary || panic == "panic=unwind")
                && std::path::Path::new(value).is_absolute(),
            "overflow-checks" | "debug-assertions" => matches!(value.as_str(),"yes"|"no"|"on"|"off"|"true"|"false"|"y"|"n"),
            _ => false,
        };
        if !represented { return None; }
    }
    let source = source?;
    let stdin = source == "-";
    if stdin && (!standalone || library) { return None; }
    let source = if stdin { "<anon>".to_owned() } else { source };
    let source_path = std::path::absolute(&source).ok()?;
    let name = match name {
        Some(name) => name,
        None if stdin => "rust_out".into(),
        None if standalone => source_path.file_stem()?.to_str()?.replace('-', "_"),
        None => return None,
    };
    let (external, executable_dependencies) = if binary {
        (Vec::new(), Some(executable_externs(externs, check)?))
    } else {
        let mut dependencies = externs.into_iter().map(ExternMetadata::parse).collect::<Option<Vec<_>>>()?;
        // Cargo's explicit --extern archives are supplied by the selected
        // compiler unit, not discovered by the manifest graph adapter.
        if !standalone && dependencies.iter().any(|input| input.artifact.extension().is_some_and(|ext| ext == "rlib"))
            && (std::env::var_os("CARGO_MANIFEST_PATH").is_none() || std::env::var("CARGO_CRATE_NAME").ok()? != name) {
            return None;
        }
        dependencies.sort_by(|a, b| a.alias.cmp(&b.alias));
        if dependencies.windows(2).any(|pair| pair[0].alias == pair[1].alias) { return None; }
        (dependencies, None)
    };
    let target_features = crate::library_contract::host_target_features(target_options)?;
    let context = LibraryKey { target_features, edition, emit_object, static_library, crate_name:name, metadata, extra_filename, source_path,
        working_directory: std::env::current_dir().ok()?, cfg: cfg.into_iter().collect(), check_cfg, search_paths, external, executable_dependencies,
        standalone, optimization, single_codegen_unit, thin_lto, custom_test, sdk_receipt:SDK_RECEIPT.into() };
    if test && panic != "panic=unwind" { return None; }
    if !context.valid() { return None; }
    if !standalone && std::env::var("CARGO_CRATE_NAME").is_ok_and(|v|v != context.crate_name) { return None; }
    let output = if standalone {
        options.create_out_dir = out_dir.is_some() && output_file.is_none();
        match (output_file, out_dir) {
            (Some(path), None) if path != "-" && (explicit_emit_path || context.extra_filename.is_empty()) =>
                std::path::absolute(path).ok()?,
            (None, dir) => std::path::absolute(dir.unwrap_or_else(|| ".".into())).ok()?
                .join(if emit_object { format!("{}.o", context.binary_name()) }
                    else if check { context.metadata_name() } else if binary { context.binary_name() } else { context.archive_name() }),
            (Some(_), _) => return None,
        }
    } else {
        if output_file.is_some() { return None; }
        let out_dir = std::path::absolute(out_dir?).ok()?;
        out_dir.join(if check { context.metadata_name() } else if binary { context.binary_name() } else { context.archive_name() })
    };
    if !context.valid_output(&output, check, options) { return None; }
    let mut native = vec![(if check { "check" } else { "build" }).into(),source,"-o".into(),output.to_str()?.into(),
        "--target".into(),TARGET.into(),"-C".into(),panic.into()];
    if standalone {
        native.push(if binary { "--lustr-standalone-executable" } else { "--lustr-standalone-library" }.into());
        if options.metadata_sidecar { native.push("--lustr-metadata-sidecar".into()); }
        if options.create_out_dir { native.push("--lustr-create-out-dir".into()); }
    } else if static_library {
        native.extend(["--lib".into(), "--lustr-static-library".into()]);
    } else if binary {
        let target = std::env::var("CARGO_BIN_NAME").unwrap_or_else(|_| context.crate_name.clone());
        if !context.matches_target_name(&target) { return None; }
        native.extend(["--bin".into(), target]);
    }
    else { native.push("--lib".into()); }
    if edition == Edition::Rust2021 { native.push("--lustr-edition-2021".into()); }
    if emit_object { native.push("--lustr-emit-object".into()); }
    if test { native.push("--lustr-executable-test".into()); }
    if custom_test { native.push("--lustr-custom-test".into()); }
    // Rust enables debug assertions by default only at O0. Omitted overflow checks
    // inherit the effective debug assertion setting (Session::overflow_checks),
    // including an explicit override. The actual Rust request owns both values;
    // the native Cargo profile must not substitute its defaults afterwards.
    let debug = codegen.get("debug-assertions")
        .map_or(if optimization == OptLevel::None { "on" } else { "off" }, String::as_str);
    let overflow = codegen.get("overflow-checks").map_or(debug, String::as_str);
    for (key, value) in [("overflow-checks", overflow), ("debug-assertions", debug)] {
        native.extend(["-C".into(),format!("{key}={value}")]);
    }
    let cargo_manifest = std::env::var_os("CARGO_MANIFEST_PATH").map(PathBuf::from);
    let resolved_by_cargo = cargo_manifest.is_some();
    let manifest = cargo_manifest.or_else(|| {
        std::env::var_os("CARGO_MANIFEST_DIR").map(|directory| PathBuf::from(directory).join("Cargo.toml"))
    });
    if standalone {
        native.push("--no-default-features".into());
        if !features.is_empty() {
            native.extend(["--features".into(), features.into_iter().collect::<Vec<_>>().join(",")]);
        }
    } else if let Some(manifest) = manifest {
        native.extend(["--manifest-path".into(),std::path::absolute(manifest).ok()?.to_str()?.into()]);
        // The outer Cargo invocation has already resolved this package.
        // Internal graph queries must neither fetch inputs nor change its lockfile.
        if resolved_by_cargo {
            native.push("--frozen".into());
        }
        // Cargo already resolved the active features, including the literal
        // "default" feature when enabled. Keep that set through planning
        // and prevent Lust's developer config from substituting another set.
        native.push("--no-default-features".into());
        if !features.is_empty() {
            native.extend(["--features".into(), features.into_iter().collect::<Vec<_>>().join(",")]);
        }
    } else if !features.is_empty() {
        return None;
    }
    if cargo_json { native.push("--json".into()); }
    if options.checksum_blake3 {
        native.push("--lustr-library-checksum-blake3".into());
    }
    if let Some(embed) = options.embed_metadata {
        native.extend(["--lustr-library-embed-metadata".into(),if embed {"yes"} else {"no"}.into()]);
    }
    if options.force_warn_unused_crate_dependencies {
        native.push("--lustr-library-force-warn-unused-crate-dependencies".into());
    }
    if options.debug != Default::default() {
        native.extend(["--lustr-library-debug-options".into(), String::from_utf8(options.debug.encode().to_vec()).ok()?]);
    }
    if optimization != OptLevel::None {
        native.extend(["--lustr-opt-level".into(), optimization.value().into()]);
    }
    if thin_lto { native.push("--lustr-thin-lto".into()); }
    if single_codegen_unit { native.push("--lustr-single-codegen-unit".into()); }
    for (flag,value) in [("--lustr-library-name",context.crate_name.as_str()),
        ("--lustr-library-metadata",context.metadata.as_str()),("--lustr-library-extra-filename",context.extra_filename.as_str()),
        ("--lustr-library-cwd",context.working_directory.to_str()?)] {
        native.extend([flag.into(),value.into()]);
    }
    for feature in context.target_features { native.extend(["--lustr-library-target-feature".into(),feature]); }
    for cfg in context.cfg { native.extend(["--lustr-library-cfg".into(),cfg]); }
    for cfg in context.check_cfg { native.extend(["--lustr-library-check-cfg".into(),cfg]); }
    for path in context.search_paths { native.extend(["--lustr-library-search".into(),path.to_str()?.into()]); }
    for dependency in context.external {
        native.extend(["--lustr-library-extern-metadata".into(), format!("{}={}", dependency.alias, dependency.artifact.to_str()?)]);
    }
    if let Some(dependencies) = context.executable_dependencies {
        native.push("--lustr-executable-artifacts".into());
        for input in dependencies {
            let archive = match &input.archive { Some(path) => path.to_str()?, None => "" };
            native.extend(["--lustr-executable-extern".into(),
                format!("{}={}", input.metadata.alias, input.metadata.artifact.to_str()?),
                archive.into()]);
        }
    }
    Some(Native {args:native,output,stdin})
}

fn executable_externs(arguments: Vec<&str>, check: bool) -> Option<Vec<ExecutableExtern>> {
    let mut pairs = BTreeMap::<&str, (Option<ExternMetadata>, Option<PathBuf>)>::new();
    for argument in arguments {
        let (alias, path) = argument.split_once('=')?;
        let (metadata, archive) = pairs.entry(alias).or_default();
        match PathBuf::from(path).extension()?.to_str()? {
            "rmeta" if metadata.is_none() => *metadata = Some(ExternMetadata::parse(argument)?),
            "so" if metadata.is_none() => *metadata = Some(ExecutableExtern::parse(argument, "")?.metadata),
            "rlib" if archive.is_none() => *archive = Some(std::path::absolute(path).ok()?),
            _ => return None,
        }
    }
    pairs.into_iter().map(|(alias, (metadata, archive))| {
        if let Some(metadata) = metadata {
            let has_archive = archive.is_some();
            let external = ExecutableExtern { metadata, archive };
            if external.is_host_macro() {
                (!has_archive).then_some(external)
            } else {
                (check || has_archive).then_some(external)
            }
        } else {
            let archive = archive?;
            let metadata = ExternMetadata { alias: alias.into(), artifact: archive.clone() };
            Some(ExecutableExtern { metadata, archive: (!check).then_some(archive) })
        }
    }).collect()
}

#[cfg(all(test, target_arch = "x86_64", target_os = "linux", target_env = "gnu"))]
mod tests {
    use super::*;

    fn request(emit: &str, extra: &[&str]) -> Option<Native> {
        let mut args = vec![
            "--crate-name", "peer", "--crate-type", "bin", "--edition", "2024",
            "--out-dir", "/tmp/lustr-levels", "-Cmetadata=peer", "-Cembed-bitcode=no", "--emit", emit, "main.rs",
        ];
        args.extend(extra);
        parse(&args.into_iter().map(OsString::from).collect::<Vec<_>>(), &mut false)
    }

    fn sent_options(request: Native) -> [u8; 3] {
        request.args.windows(2)
            .find(|pair| pair[0] == "--lustr-library-debug-options")
            .map_or(*b"000", |pair| pair[1].as_bytes().try_into().unwrap())
    }

    #[test]
    fn native_target_features_respect_order_and_keep_the_required_abi() {
        let args = request("dep-info,link", &["-Ctarget-feature=+aes,+avx2", "--codegen", "target-feature=-sse4.2"]).unwrap().args;
        let enabled: Vec<_> = args.windows(2).filter(|pair| pair[0] == "--lustr-library-target-feature")
            .map(|pair| pair[1].as_str()).collect();
        assert_eq!(enabled, ["aes", "sse3", "sse4.1", "ssse3"]);
        for flag in ["-sse", "-sse2", "-fxsr", "-x87", "avx2", "+unknown", "+aes,", "+aes,-", ""] {
            assert!(request("dep-info,link", &[&format!("-Ctarget-feature={flag}")]).is_none());
        }
    }

    #[test]
    fn checksums_are_explicit_output_options() {
        let emit = "dep-info,link";
        for flags in [vec!["-Zchecksum-hash-algorithm=blake3"], vec!["-Z", "checksum-hash-algorithm=blake3"]] {
            assert!(request(emit, &flags).unwrap().args.iter().any(|a| a == "--lustr-library-checksum-blake3"));
        }
        assert!(!request(emit, &[]).unwrap().args.iter().any(|a| a == "--lustr-library-checksum-blake3"));
        assert!(request(emit, &["-Zchecksum-hash-algorithm=invalid"]).is_none());
    }

    #[test]
    fn only_accept_deny_lints_enforced_by_the_native_parser() {
        let emit = "dep-info,metadata";
        assert!(request(emit, &["--warn=unexpected_cfgs", "--check-cfg", "cfg(model)"]).is_some());
        assert!(request(emit, &["--warn=dead_code"]).is_none());
        assert!(request(emit, &["--deny=unexpected_cfgs"]).is_none());
        for flags in [&["--deny=unsafe_code"][..], &["--deny", "unsafe-code"], &["-Dunsafe_code"], &["-D", "unsafe-code"]] {
            assert!(request(emit, flags).is_some(), "{flags:?}");
        }
        for flags in [&["--deny=warnings"][..], &["-Ddead_code"], &["--deny"], &["--deny=unsafe_code", "-Dunused"], &["--forbid=unsafe_code"]] {
            assert!(request(emit, flags).is_none(), "{flags:?}");
        }
    }

    #[test]
    fn library_dependencies_are_sorted_and_duplicates_rejected() {
        let base = ["--crate-name", "consumer", "--crate-type", "lib", "--edition", "2024",
            "--out-dir", "/tmp/lustr-externs", "-Cmetadata=consumer", "-Cembed-bitcode=no",
            "--emit=dep-info,metadata", "lib.rs"];
        let run = |extra: &[&str]| {
            let mut args = base.into_iter().map(OsString::from).collect::<Vec<_>>();
            args.extend(extra.iter().map(OsString::from));
            parse(&args, &mut false)
        };
        let left = "left=/tmp/libleft-a.rmeta";
        let right = "right=/tmp/libright-b.rmeta";
        let first = run(&["--extern", right, "--extern", left]).unwrap();
        let second = run(&["--extern", left, "--extern", right]).unwrap();
        assert_eq!(first, second);
        let externs = first.args.windows(2).filter(|pair| pair[0] == "--lustr-library-extern-metadata")
            .map(|pair| pair[1].as_str()).collect::<Vec<_>>();
        assert_eq!(externs, [left, right]);
        assert!(run(&["--extern", left, "--extern", left]).is_none());
        assert!(run(&["--extern", left, "--extern", "right=/tmp/libright-b.rlib"]).is_none());
    }

    #[test]
    fn cargo_host_macro_artifact_has_no_link_archive() {
        let path = "renamed=/tmp/libmacro-4ad.so";
        for emit in ["dep-info,metadata", "dep-info,link"] {
            let native = request(emit, &["--extern", path]).unwrap();
            assert!(native.args.windows(3).any(|fields| {
                fields[0] == "--lustr-executable-extern" && fields[1] == path && fields[2].is_empty()
            }));
            assert!(request(emit, &["--extern", path, "--extern", "renamed=/tmp/libmacro-4ad.rlib"]).is_none());
            assert!(request(emit, &["--extern", path, "--extern", path]).is_none());
        }
    }

    #[test]
    fn metadata_only_preserves_pinned_debug_levels_and_last_option_precedence() {
        let check = "dep-info,metadata";
        for (value, expected) in [
            ("none", b"000"), ("0", b"000"), ("line-directives-only", b"100"),
            ("line-tables-only", b"200"), ("1", b"300"), ("limited", b"300"),
            ("2", b"400"), ("full", b"400"),
        ] {
            let arg = format!("-Cdebuginfo={value}");
            assert_eq!(&sent_options(request(check, &[&arg]).unwrap()), expected, "{value}");
        }
        assert_eq!(sent_options(request(check, &["-g", "-C", "debuginfo=1"]).unwrap()), *b"300");
        assert_eq!(sent_options(request(check, &["-Cdebuginfo=0", "-g"]).unwrap()), *b"400");
        let split = ["-Csplit-debuginfo=packed", "-Csplit-debuginfo=unpacked", "-Cstrip=debuginfo", "-Cstrip=symbols"];
        assert_eq!(sent_options(request(check, &split).unwrap()), *b"022");
        for bad in ["-Cdebuginfo=3", "-Csplit-debuginfo=separate", "-Cstrip=all"] {
            assert!(request(check, &[bad, "-g"]).is_none(), "malformed flag {bad}");
        }
    }

    #[test]
    fn cargo_abort_links_keep_their_panic_policy_with_incremental_enabled() {
        let link = "dep-info,link";
        let options = ["-Cpanic=abort", "-Cstrip=debuginfo"];
        let ordinary = request(link, &options).unwrap();
        let cached = request(link, &[options[0], options[1], "-C", "incremental=/tmp/build cache"]).unwrap();
        assert!(cached.args.iter().any(|value| value == "panic=abort"));
        assert_eq!(cached.args, ordinary.args);
        for invalid in ["-Cincremental=", "-Cincremental=relative"] {
            assert!(request(link, &[options[0], invalid]).is_none());
        }
    }

    #[test]
    fn thin_lto_preserves_embed_contract_and_rejects_unrepresented_inputs() {
        let parse_thin = |kind: &str, emit: &str, extra: &[&str]| {
            let mut args = vec![
                "--crate-name", "peer", "--crate-type", kind, "--edition", "2024",
                "--out-dir", "/tmp/lustr-thin", "-Cmetadata=peer", "-Clto=thin", "--emit", emit, "main.rs",
            ];
            args.extend(extra);
            parse(&args.into_iter().map(OsString::from).collect::<Vec<_>>(), &mut false)
        };
        let link = "dep-info,link";
        let flags = ["-Copt-level=3", "-Cstrip=symbols"];
        let native = parse_thin("bin", link, &flags).unwrap();
        assert!(native.args.iter().any(|v| v == "--lustr-thin-lto"));
        assert_eq!(sent_options(native), *b"002");
        assert!(parse_thin("bin", link, &["-Copt-level=s", "-Cembed-bitcode=yes"]).is_some());
        assert!(parse_thin("bin", link, &["-Copt-level=3", "-Cembed-bitcode=no"]).is_none());
        assert!(parse_thin("bin", link, &["-Copt-level=3", "--extern", "dep=/tmp/libdep-a.rlib"]).is_none());
        assert!(parse_thin("lib", "dep-info,metadata,link", &flags).is_none());
        assert!(parse_thin("bin", link, &["-Copt-level=0"]).is_none());
        assert!(request(link, &["-Copt-level=3", "-Clto=fat"]).is_none());
        assert!(!request(link, &flags).unwrap().args.iter().any(|v| v == "--lustr-thin-lto"));
    }

    #[test]
    fn native_full_executable_debug_and_unimplemented_output_modes() {
        let link = "dep-info,link";
        assert!(request(link, &[]).is_some());
        let no_debug = ["-g", "-Cdebuginfo=0", "-Csplit-debuginfo=off", "-Cstrip=debuginfo"];
        assert_eq!(sent_options(request(link, &no_debug).unwrap()), *b"001");
        assert_eq!(sent_options(request(link, &["-g"]).unwrap()), *b"400");
        assert_eq!(sent_options(request(link, &["-Cdebuginfo=2"]).unwrap()), *b"400");
        for unsupported in ["-Cdebuginfo=line-tables-only", "-Cdebuginfo=1", "-Csplit-debuginfo=packed", "-Cstrip=symbols"] {
            assert!(request(link, &[unsupported]).is_none(), "linked mode {unsupported}");
        }
    }
}
