#!/usr/bin/env python3
"""Exercise explicit wrapper identity and the real constructor's refusals."""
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
    p.add_argument("--constructor", type=Path, required=True)
    p.add_argument("--output", type=Path, required=True)
    a = p.parse_args()
    root, out = a.repository.resolve(), a.output.absolute()
    out.mkdir(mode=0o700, parents=True, exist_ok=False)
    source = out / "wrapper-control.rs"
    source.write_text(f'''#[path={json.dumps(str(root / "tools/host-sdk.rs"))}] mod host_sdk;
#[path={json.dumps(str(root / "tools/construction-wrapper.rs"))}] mod construction_wrapper;
use construction_wrapper::Wrapper;
fn main() {{
 let args:Vec<_>=std::env::args_os().collect();
 let path=std::path::PathBuf::from(&args[1]);
 let hash=host_sdk::sha256(&path).unwrap();
 assert!(Wrapper::declared(None,hash.clone().into()).is_err());
 assert!(Wrapper::declared(Some(path.clone().into_os_string()),"bad".into()).is_err());
 assert!(Wrapper::declared(Some(path.clone().into_os_string()),"0".repeat(64).into()).is_err());
 let wrapper=Wrapper::declared(Some(path.clone().into_os_string()),hash.clone().into()).unwrap();
 let alias=path.with_file_name("alias");
 std::os::unix::fs::symlink(&path,&alias).unwrap();
 assert!(Wrapper::declared(Some(alias.into_os_string()),hash.into()).is_err());
 let mut original=std::process::Command::new("/bin/sh");
 original.args(["-c","printf '%s|%s|%s' \\\"$PWD\\\" \\\"$WRAPPER_CONTROL\\\" \\\"$1\\\"; exit 72","--","one space"])
     .env("WRAPPER_CONTROL","preserved").current_dir(path.parent().unwrap());
 let result=wrapper.command(&original).output().unwrap();
 assert_eq!(result.status.code(),Some(72));
 assert_eq!(String::from_utf8(result.stdout).unwrap(),format!("{{}}|preserved|one space",path.parent().unwrap().display()));
 assert!(result.stderr.is_empty());
 std::fs::write(&path,b"#!/bin/sh\\nexit 0\\n").unwrap();
 assert!(wrapper.verify().is_err());
 println!("wrapper identity and argv/env/cwd/status controls passed");
}}
''')
    controls = []

    def run(label, argv, env=None):
        result = subprocess.run(list(map(str, argv)), cwd=out, env=env, capture_output=True, timeout=60)
        (out / (label + ".stdout")).write_bytes(result.stdout)
        (out / (label + ".stderr")).write_bytes(result.stderr)
        controls.append({"case": label, "exit": result.returncode})
        return result

    executable = out / "wrapper-control"
    compiler = [str(a.rustc.absolute()), "--edition=2024", str(source), "-o", str(executable)]
    if os.environ.get("RUSTC_WRAPPER"):
        compiler.insert(0, os.environ["RUSTC_WRAPPER"])
    assert run("guarded-control-build", compiler).returncode == 0
    wrapper = out / "admission wrapper"
    wrapper.write_text('#!/bin/sh\nexec "$@"\n')
    wrapper.chmod(0o700)
    assert run("exact-wrapper-boundary", [executable, wrapper]).returncode == 0
    sdk = a.rustc.absolute().parent.parent
    for label, env, flags, expected in [
        ("undeclared", dict(os.environ, RUSTC_WRAPPER=str(wrapper)), [], "unreviewed compiler-construction override RUSTC_WRAPPER"),
        ("wrong-digest", dict(os.environ, RUSTC_WRAPPER=str(wrapper)), ["--compiler-wrapper-sha256", "0" * 64], "compiler wrapper differs"),
        ("absent", dict(os.environ, RUSTC_WRAPPER=""), ["--compiler-wrapper-sha256", "0" * 64], "declared compiler wrapper is absent"),
    ]:
        target = out / label
        result = run(label, [a.constructor.absolute(), root, sdk, out, target, "--debug", *flags], env)
        assert result.returncode == 101 and expected.encode() in result.stderr and not target.exists()
    (out / "report.json").write_text(json.dumps({"passed": True, "controls": controls,
        "constructor_sha256": hashlib.sha256(a.constructor.read_bytes()).hexdigest()}, indent=2) + "\n")
    print(json.dumps({"passed": True, "controls": len(controls)}))


if __name__ == "__main__":
    main()
