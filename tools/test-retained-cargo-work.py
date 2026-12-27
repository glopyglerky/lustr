#!/usr/bin/env python3
"""Exercise the installed compiler with driver entry forbidden. Timings are diagnostic."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
import tempfile
import time


def source(count, value):
    functions = [f"fn step{i}(x: u64) -> u64 {{ x ^ {value if i == count // 2 else i + 1000} }}"
                 for i in range(count)]
    calls = [f"    let x = step{i}(x);" for i in range(count)]
    return "\n".join(functions + ["fn main() {", "    let x = 0u64;"] + calls +
                     ['    println!("{}", x);', '}', ''])


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


def exercise(package, report, operation, count):
    with tempfile.TemporaryDirectory(prefix="lustr-work-") as directory:
        root = Path(directory)
        (root / "Cargo.toml").write_text('[package]\nname="body_edit"\nversion="0.1.0"\nedition="2024"\n[workspace]\n')
        path = root / "src/main.rs"
        path.parent.mkdir()
        path.write_text(source(count, 4310))
        work = root / "work.jsonl"
        routes = root / "entry.jsonl"
        env = {key: value for key, value in os.environ.items()
               if not key.startswith(("RUST", "LUSTR_", "LUST_", "CARGO_", "LD_LIBRARY_PATH"))}
        env.update(PATH=str(package / "bin") + os.pathsep + env["PATH"],
                   RUSTC=str(package / "bin/rustc"), CARGO_INCREMENTAL="1",
                   CARGO_HOME=str(root / "cargo"), CARGO_TARGET_DIR=str(root / "target"),
                   LUST_DAEMON_SOCKET=str(root / "daemon.sock"), LUST_DAEMON_IDLE="5",
                   LUST_CACHE_DIR=str(root / "cache"), LUSTR_DENY_RUST_DRIVER="1",
                   LUSTR_WORK_PATH=str(work), LUSTR_TRACE_PATH=str(routes))
        cargo = package / "bin/cargo"
        subprocess.run([cargo, "generate-lockfile", "--offline"], cwd=root, env=env, check=True)
        binary = root / "target/debug/body_edit"
        pid = None
        for stage, value in [("prime", 4310), ("noop", 4310), ("edit", 4311),
                             ("wider", 54312), ("invalid", "true"), ("repair", 4313)]:
            if stage not in ("prime", "noop"):
                path.write_text(source(count, value))
            work.write_text("")
            routes.write_text("")
            previous = binary.read_bytes() if stage == "invalid" and operation == "build" else None
            start = time.monotonic_ns()
            result = subprocess.run([cargo, operation, "--frozen", "-j2", "--message-format=json"],
                                    cwd=root, env=env, capture_output=True, timeout=120)
            ns = time.monotonic_ns() - start
            events = [json.loads(row) for row in work.read_bytes().splitlines()]
            entries = [json.loads(row) for row in routes.read_bytes().splitlines()]
            messages = [json.loads(line) for line in result.stdout.splitlines() if line.startswith(b"{")]
            fresh = [message["fresh"] for message in messages if message.get("reason") == "compiler-artifact"]
            context = f"{operation}/{count}/{stage}"
            print(json.dumps(dict(operation=operation, functions=count, stage=stage, elapsed_ns=ns,
                                  source_sha256=hashlib.sha256(path.read_bytes()).hexdigest(),
                                  status=result.returncode, work=events, entries=entries,
                                  fresh=fresh), sort_keys=True), file=report, flush=True)
            require(result.returncode == (101 if stage == "invalid" else 0),
                    f"{context}: {result.stderr[-2000:]!r} {result.stdout[-1000:]!r}")
            require(all(e.get("schema") == "lustr-work-v1" and e.get("event") == "native" for e in events)
                    and all(e["engine"] in ("lust", "lust-failed") for e in entries),
                    f"{context}: unexpected owner {events!r} {entries!r}")
            if stage == "invalid":
                require(any(m.get("reason") == "compiler-message" and m["message"]["level"] == "error"
                            and "bool" in str(m["message"]) for m in messages), f"{context}: wrong rejection")
                require(previous is None or binary.read_bytes() == previous, f"{context}: overwrote successful output")
                continue
            require(fresh == [stage == "noop"], f"{context}: wrong Cargo freshness {fresh!r}")
            if stage == "noop":
                require(not events and not entries, f"{context}: unexpected compiler invocation")
            else:
                require(entries and len(events) == 1, f"{context}: missing or duplicate work {events!r}")
                event = events[0]
                require(event["role"] == operation and event["functions"] >= count + 1, f"{context}: {event}")
                if stage == "prime":
                    pid = event["pid"]
                    require(event["checked"] >= count + 1, f"{context}: incomplete initial check")
                if stage in ("edit", "wider"):
                    require(event["pid"] == pid and event["checked"] == 1 and event["reemitted"] <= 1,
                            f"{context}: changed more than one body {event}")
            if operation == "build":
                expected = 0
                for i in range(count):
                    expected ^= value if i == count // 2 else i + 1000
                require(subprocess.check_output([binary], timeout=5) == f"{expected}\n".encode(),
                        f"{context}: stale or incorrect output")


def verify_native_install(package):
    receipt = json.loads((package / "lib/lustr-build.json").read_bytes())
    require(receipt.get("schema") == "lustr-build-v1" and receipt.get("rust_driver") is False,
            "expected an explicit driver-free build receipt")
    require((package / "bin/rustc").samefile(package / "bin/lustr"), "Cargo entry is not Lustr")
    require(not (package / "libexec").exists(), "unexpected host compiler or Rustdoc installation")
    require(not any(package.rglob("librustc_driver*")), "packaged Rust driver library")
    expected = {"bin/cargo", "bin/lust", "bin/lust-core", "bin/lustr", "lib/liblustr_native_core.so"}
    require(set(receipt["sha256"]) == expected, "unexpected component inventory")
    for name, digest in receipt["sha256"].items():
        path = package / name
        require(hashlib.sha256(path.read_bytes()).hexdigest() == digest, f"{name}: digest mismatch")
        dynamic = subprocess.check_output(["readelf", "-d", path])
        require(b"rustc_driver" not in dynamic, f"{name}: depends on a Rust driver")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--package", required=True, type=Path)
    parser.add_argument("--output", required=True, type=Path)
    parser.add_argument("--require-native-only", action="store_true",
                        help="also verify the Linux x86-64 installation and its ELF dependencies")
    args = parser.parse_args()
    if args.require_native_only:
        verify_native_install(args.package.resolve(strict=True))
    with args.output.open("x") as output:
        for count in (1, 512, 2048):
            for op in ("check", "build"):
                exercise(args.package.resolve(strict=True), output, op, count)


if __name__ == "__main__":
    main()
