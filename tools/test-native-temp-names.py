#!/usr/bin/env python3
"""Qualify the actual native temp ownership parser and sweep independently.

No compiler request is routed here. The unmodified production functions are
extracted verbatim and source-hashed for this dependency-free host qualifier.
The installed startup/retained-graph contract remains a separate required gate.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--repository", type=Path, default=Path(__file__).resolve().parents[1])
    p.add_argument("--rustc", type=Path, required=True)
    p.add_argument("--output", type=Path, required=True)
    a = p.parse_args()
    root, out = a.repository.resolve(), a.output.absolute()
    out.mkdir(parents=True, exist_ok=False, mode=0o700)
    native = root / "compiler/native/src/daemon.rs"
    text = native.read_text()
    functions = []
    for name in ("stale_temp_pid", "pid_alive", "sweep_stale_temp_dirs"):
        start = text.index("\nfn " + name + "(") + 1
        end = text.index("\n}", start) + 2
        functions.append(text[start:end])
    source = out / "qualification.rs"
    source.write_text(f'''#![allow(dead_code)]
#[path={json.dumps(str(root / "src/host_runtime.rs"))}] pub mod host_runtime;
mod protocol {{ pub use crate::host_runtime; }}
#[path={json.dumps(str(root / "tests/support/opaque_temp_entry.rs"))}] mod opaque_temp_entry;
use std::os::unix::{{ffi::OsStrExt,fs::MetadataExt}};
unsafe extern "C" {{ fn getuid() -> u32; }}
''' + "\n".join(functions) + r'''
#[test]
fn qualified_opaque_names_never_gain_ownership() {
    for name in [b"lust-4000000002\xff".as_slice(), b"lust-daemon-12\xff", b"lust-test-\xfe", b"lust-rustc-check-1\xff.rmeta"] {
        let name=std::ffi::OsStr::from_bytes(name);
        assert_eq!(name.to_str().and_then(stale_temp_pid),None);
    }
    assert_eq!(stale_temp_pid("lust-12"),Some(12));
    assert_eq!(stale_temp_pid("lust-daemon-12"),Some(12));
    assert_eq!(stale_temp_pid("lust-12-unowned"),None);
}
#[test]
fn qualified_actual_sweep_and_representable_fixture() {
    let directory=std::env::current_dir().unwrap().join("private-temp");
    std::fs::create_dir(&directory).unwrap();
    let dead=directory.join("lust-daemon-4000000001");
    std::fs::create_dir(&dead).unwrap();std::fs::write(dead.join("unit.o"),b"stale").unwrap();
    let live=directory.join(format!("lust-daemon-{}",std::process::id()));
    std::fs::create_dir(&live).unwrap();std::fs::write(live.join("unit.o"),b"live").unwrap();
    let link=directory.join("lust-4000000003");std::os::unix::fs::symlink(live.join("unit.o"),&link).unwrap();
    let opaque=opaque_temp_entry::create(&directory).unwrap();
    assert_eq!(opaque.path.file_name().unwrap().to_str().and_then(stale_temp_pid),None);
    println!("opaque_name_on_disk={}",opaque.opaque_name_on_disk);
    // A preexisting fixture must remain an error, not trigger another fallback.
    assert!(opaque_temp_entry::create(&directory).is_err());
    unsafe { std::env::set_var("TMPDIR",&directory); }
    sweep_stale_temp_dirs();
    assert!(!dead.exists());
    assert_eq!(std::fs::read(live.join("unit.o")).unwrap(),b"live");
    assert!(link.is_symlink());
    assert_eq!(std::fs::read(&opaque.path).unwrap(),b"unrelated");
    assert!(opaque_temp_entry::create(&directory.join("missing-parent")).is_err());
}
''')
    executable = out / "qualification"
    compiler = [str(a.rustc.absolute()), "--edition=2024", "--test", str(source), "-o", str(executable)]
    if os.environ.get("RUSTC_WRAPPER"):
        compiler.insert(0, os.environ["RUSTC_WRAPPER"])
    report = {"schema": "lustr-native-temp-names-v1", "passed": False,
              "native_source_sha256": hashlib.sha256(native.read_bytes()).hexdigest(),
              "extracted_functions_sha256": hashlib.sha256("\n".join(functions).encode()).hexdigest(),
              "fixture_sha256": hashlib.sha256((root / "tests/support/opaque_temp_entry.rs").read_bytes()).hexdigest(),
              "installed_contract_qualified": False, "commands": []}
    for label, argv in [("build", compiler), ("run", [str(executable), "qualified_", "--nocapture", "--test-threads=1"])]:
        result = subprocess.run(argv, cwd=out, capture_output=True, timeout=60)
        (out / (label + ".stdout")).write_bytes(result.stdout)
        (out / (label + ".stderr")).write_bytes(result.stderr)
        report["commands"].append({"label": label, "argv": argv, "exit": result.returncode})
        (out / "report.json").write_text(json.dumps(report, indent=2) + "\n")
        if result.returncode:
            raise RuntimeError(label + " failed; streams retained")
    report["passed"] = True
    report["opaque_name_on_disk"] = b"opaque_name_on_disk=true" in result.stdout
    (out / "report.json").write_text(json.dumps(report, indent=2) + "\n")
    print(json.dumps({"passed": True, "qualified_tests": 2, "opaque_name_on_disk": report["opaque_name_on_disk"]}))


if __name__ == "__main__":
    main()
