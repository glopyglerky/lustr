// Links the pinned libtcc built by scripts/build-tcc.sh, and bakes in its runtime path.
// Also bakes in a build hash (compiler sources plus the tcc binary and runtime files at build
// time). The disk cache uses it as part of the compiler id, so a rebuilt compiler never reads
// entries made by an older one.
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};

/// Appends `file` to `out` with each `#include` of a file next to it or in `dirs` replaced
/// by that file's text. Each file goes in once (`seen`): mimalloc's
/// headers have include guards, so later copies would be empty. False when a file cannot be
/// read.
fn inline_includes(file: &Path, dirs: &[PathBuf], seen: &mut Vec<PathBuf>, out: &mut String) -> bool {
    let Ok(text) = std::fs::read_to_string(file) else { return false };
    seen.push(file.to_path_buf());
    for line in text.lines() {
        // `#include "x"`, or `#include <x>` of a header in `dirs` (mimalloc.h names its own
        // mimalloc-stats.h that way); system headers stay.
        let t = line.trim_start();
        let name = t.strip_prefix("#include \"").and_then(|r| r.split('"').next()).or_else(|| t.strip_prefix("#include <").and_then(|r| r.split('>').next()));
        let found = name.and_then(|n| {
            let here = file.parent().map(|d| d.join(n));
            here.into_iter().chain(dirs.iter().map(|d| d.join(n))).find(|p| p.is_file())
        });
        match found {
            Some(p) if !seen.contains(&p) => {
                if !inline_includes(&p, dirs, seen, out) {
                    return false;
                }
            }
            Some(_) => {}
            None => {
                out.push_str(line);
                out.push('\n');
            }
        }
    }
    true
}

/// Hashes every file under `dir` (names and bytes, sorted) into `h`.
fn hash_tree(h: &mut std::collections::hash_map::DefaultHasher, dir: &Path) {
    let mut files: Vec<PathBuf> = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        if let Ok(rd) = std::fs::read_dir(&d) {
            for e in rd.flatten() {
                let p = e.path();
                if p.is_dir() {
                    stack.push(p);
                } else {
                    files.push(p);
                }
            }
        }
    }
    files.sort();
    for f in files {
        f.strip_prefix(dir).unwrap_or(&f).to_string_lossy().hash(h);
        if let Ok(bytes) = std::fs::read(&f) {
            bytes.hash(h);
        }
    }
}

fn main() {
    let root = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let tcc = std::env::var("LUST_TCC_HOME").map(PathBuf::from).unwrap_or_else(|_| root.join("third_party/tcc"));
    let lib = tcc.join("lib");
    if !lib.join("libtcc.a").exists() {
        panic!("libtcc.a not found in {}. Run scripts/build-tcc.sh first.", lib.display());
    }
    println!("cargo:rustc-link-search=native={}", lib.display());
    println!("cargo:rustc-link-lib=static=tcc");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("linux") {
        println!("cargo:rustc-link-lib=dylib=dl");
        println!("cargo:rustc-link-lib=dylib=pthread");
        println!("cargo:rustc-link-lib=dylib=m");
    }
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        // Darwin caps the main stack's setrlimit growth. Reserve the same
        // 256 MiB as pool::STACK_SIZE in the Mach-O entry point, so accepted
        // deep expressions also fit on the compiler's main thread.
        println!("cargo:rustc-link-arg-bin=lust-core=-Wl,-stack_size,0x10000000");
    }
    println!("cargo:rustc-env=LUST_TCC_LIB_PATH={}", lib.join("tcc").display());
    println!("cargo:rustc-env=LUST_TCC_BIN={}", tcc.join("bin/tcc").display());
    println!("cargo:rerun-if-env-changed=LUST_TCC_HOME");
    println!("cargo:rerun-if-changed=build.rs");
    // mimalloc, the allocator of musl release builds (src/cc.rs `mimalloc_unit`): its
    // static.c with every local include inlined, one C text, from the libmimalloc-sys this
    // crate builds with. Empty when its include dir is unknown (no unit then).
    let out_dir = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let amalg = std::env::var("DEP_MIMALLOC_INCLUDE_DIR").ok().and_then(|inc| {
        let base = Path::new(&inc).parent()?.to_path_buf();
        let mut text = String::new();
        inline_includes(&base.join("src/static.c"), &[base.join("src"), base.join("include")], &mut Vec::new(), &mut text).then_some(text)
    });
    std::fs::write(out_dir.join("mimalloc.c"), amalg.unwrap_or_default()).unwrap();
    // Build hash: compiler sources, the shipped library sources (built into
    // the binary by src/stdload.rs, S5), the manifest, and the tcc tree.
    let mut h = std::collections::hash_map::DefaultHasher::new();
    let exclusive_native = std::env::var_os("CARGO_FEATURE_EXCLUSIVE_NATIVE").is_some();
    println!("cargo:rustc-env=LUST_EXCLUSIVE_NATIVE={}", u8::from(exclusive_native));
    // A product helper must never reuse an oracle-enabled daemon or artifact,
    // even when both binaries were built from the same source tree.
    ("exclusive-native", exclusive_native).hash(&mut h);
    hash_tree(&mut h, &root.join("src"));
    let host_runtime = root.join("../../src/host_runtime.rs");
    ("lustr-host-runtime", std::fs::read(&host_runtime).expect("native host adapter is required")).hash(&mut h);
    println!("cargo:rerun-if-changed={}", host_runtime.display());
    let mixed = root.join("../../crates/lustr-native-core/src/mixed_unit.rs");
    if mixed.is_file() {
        std::fs::read(&mixed).expect("read mixed compiler boundary").hash(&mut h);
        println!("cargo:rerun-if-changed={}", mixed.display());
    }
    let mixed_symbols = root.join("../../crates/lustr-native-core/src/mixed_symbols.rs");
    ("lustr-mixed-symbols", std::fs::read(&mixed_symbols).expect("mixed object symbol validator is required")).hash(&mut h);
    println!("cargo:rerun-if-changed={}", mixed_symbols.display());
    // External native completion and artifact modules participate in the same
    // daemon identity. Changing the caller/serializer must not reach old state.
    for relative in ["../../src/library_contract.rs","../../src/library_request.rs",
        "../../crates/lustr-native-core/src/native_library.rs",
        "../../crates/lustr-native-core/src/library_history.rs",
        "../../crates/lustr-native-core/src/native_completion.rs",
        "../../crates/lustr-native-core/src/library_artifact.rs",
        "../../crates/lustr-native-core/src/metadata_archive.rs",
        "../../crates/lustr-native-core/src/public_library.rs",
        "../../crates/lustr-native-core/src/public_library_import.rs",
        "../../crates/lustr-native-core/src/public_library_imports.rs",
        "../../crates/lustr-native-core/src/public_executable_import.rs",
        "../../crates/lustr-native-core/src/public_macro_import.rs",
        "../../crates/lustr-native-core/src/public_metadata_query.rs",
        "../../crates/lustr-native-core/src/unit_object.rs",
        "../../crates/lustr-native-core/src/unit_publication.rs",
        "../../crates/lustr-native-core/src/publication_order.rs",
        "../../upstream/metadata-artifact-tools.json",
        "../../docs/compiler-set/evidence/metadata-sdk-receipt-20261120/receipt.json"] {
        let path=root.join(relative);
        (relative,std::fs::read(&path).expect("public library source input is required")).hash(&mut h);
        println!("cargo:rerun-if-changed={}",path.display());
    }
    for relative in ["../../crates/lustr-metadata-encoder/src","../../crates/lustr-metadata-sdk/src"] {
        let path=root.join(relative);hash_tree(&mut h,&path);
        println!("cargo:rerun-if-changed={}",path.display());
    }
    hash_tree(&mut h, &root.join("library"));
    if let Ok(bytes) = std::fs::read(root.join("Cargo.toml")) {
        bytes.hash(&mut h);
    }
    // Identifier semantics are implemented by the exact upstream dependency
    // closure. Both build entry points must invalidate old artifacts if their
    // resolved source identities change, even when this file is unchanged.
    for lock in [root.join("Cargo.lock"), root.join("../../crates/lustr-native-core/Cargo.lock")] {
        std::fs::read(&lock).expect("native compiler dependency lockfile is required").hash(&mut h);
        println!("cargo:rerun-if-changed={}", lock.display());
    }
    // The explicit owned cache-policy join is a compiler input for both the
    // standalone build and the native-core wrapper that runs this helper.
    let input_policy = root.join("../../crates/lustr-native-core/src/native_cache_inputs.rs");
    ("lustr-native-cache-inputs", std::fs::read(&input_policy).expect("native cache input policy is required")).hash(&mut h);
    println!("cargo:rerun-if-changed={}", input_policy.display());
    hash_tree(&mut h, &tcc.join("bin"));
    hash_tree(&mut h, &lib);
    println!("cargo:rustc-env=LUST_BUILD_HASH={:016x}", h.finish());
    println!("cargo:rerun-if-changed=src");
    println!("cargo:rerun-if-changed=library");
    println!("cargo:rerun-if-changed=Cargo.toml");
    println!("cargo:rerun-if-changed={}", tcc.join("bin").display());
    println!("cargo:rerun-if-changed={}", lib.display());
}
