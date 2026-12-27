#!/usr/bin/env python3
"""Compare Cargo edits with and without scalar proofs, optionally against an independent Rust SDK."""
import argparse
import hashlib
import importlib.util
import itertools
import json
import os
from pathlib import Path
import statistics
import subprocess
import tempfile
import time

spec = importlib.util.spec_from_file_location("work", Path(__file__).resolve().parents[1] / "test-retained-cargo-work.py")
work = importlib.util.module_from_spec(spec)
spec.loader.exec_module(work)


def source(n, value):
    # Every helper is called, every helper divides, and the edited token
    # has fixed width. The driver checks all bodies even if output is dead.
    functions = [f"fn f{i}(x: u32) -> u32 {{ if x == 0 {{ 1 }} else {{ {value if i == n//2 else 5000+i} / x }} }}"
                 for i in range(n)]
    calls = [f"    let x = f{i}(x);" for i in range(n)]
    return "\n".join(functions + ["fn main() {", "    let x = 1u32;"] + calls + ["    let _result = x;", "}", ""])


def run(package, root, operation, count, rounds, output, sdk=None):
    env = {k: v for k, v in os.environ.items() if not k.startswith(("LUST", "RUST", "CARGO_", "LD_LIBRARY_PATH"))}
    cargo = package / "bin/cargo"
    env.update(PATH=str(package / "bin") + os.pathsep + env["PATH"], RUSTC=str(package / "bin/rustc"),
               CARGO_HOME=str(root / "home"), CARGO_INCREMENTAL="1", LUSTR_DENY_RUST_DRIVER="1",
               LUST_DAEMON_IDLE="120")
    (root / "src").mkdir(parents=True)
    path = root / "src/main.rs"
    path.write_text(source(count, 1000))
    (root / "Cargo.toml").write_text('[package]\nname="verify_bench"\nversion="0.1.0"\nedition="2024"\n[workspace]\n')
    subprocess.run([cargo, "generate-lockfile", "--offline"], cwd=root, env=env, check=True)
    pids, samples = {}, {"ordinary": [], "verified": []}
    if sdk:
        samples["rustc"] = []
        orders = list(itertools.permutations(samples))
    for pair in range(rounds + 1):
        if pair:
            path.write_text(source(count, 1000 + pair))
        sha = hashlib.sha256(path.read_bytes()).hexdigest()
        order = list(samples)
        if sdk:
            order = orders[(pair - 1) % len(orders)]
        elif pair % 2:
            order.reverse()
        for lane in order:
            directory = root / lane
            directory.mkdir(exist_ok=True)
            work_log, trace, proof = (directory / n for n in ("work", "entry", "proof"))
            for log in (work_log, trace, proof):
                log.write_text("")
            current = dict(env, CARGO_TARGET_DIR=str(directory / "target"),
                           LUST_DAEMON_SOCKET=str(directory / "sock"), LUST_CACHE_DIR=str(directory / "cache"),
                           LUSTR_WORK_PATH=str(work_log), LUSTR_TRACE_PATH=str(trace), LUSTR_PROOF_PATH=str(proof))
            if lane == "verified":
                current["CARGO_ENCODED_RUSTFLAGS"] = "--lustr-verify=pure"
            if lane == "rustc":
                current = {k: v for k, v in current.items() if not k.startswith("LUST")}
                current.update(PATH=str(sdk / "bin") + os.pathsep + os.environ["PATH"],
                               LD_LIBRARY_PATH=str(sdk / "lib"), RUSTC=str(sdk / "bin/rustc"))
            args = [cargo, operation, "--frozen", "--quiet", "-j1"]
            if sdk:
                args.append("--message-format=json")
            start = time.monotonic_ns()
            result = subprocess.run(args,
                                    cwd=root, env=current, capture_output=True, timeout=180)
            elapsed = time.monotonic_ns() - start
            work.require(result.returncode == 0, result.stderr.decode(errors="replace"))
            if sdk:
                messages = list(map(json.loads, result.stdout.splitlines()))
                artifacts = [m for m in messages if m.get("reason") == "compiler-artifact"]
                work.require(len(artifacts) == 1 and artifacts[0]["fresh"] is False
                             and Path(artifacts[0]["target"]["src_path"]) == path,
                             "missing compilation or unexpected Cargo cache hit")
            if lane == "rustc":
                # The SDK has no Lustr body counters. Do not infer them.
                event = dict(checked=None, functions=None, reemitted=None)
            else:
                event, = map(json.loads, work_log.read_text().splitlines())
                entry, = map(json.loads, trace.read_text().splitlines())
                work.require(entry.get("engine") == "lust" and event.get("event") == "native"
                             and event.get("role") == operation and event["functions"] == count + 1,
                             "incomplete or non-native request")
                if not pair:
                    pids[lane] = event["pid"]
                work.require(event["pid"] == pids[lane] and event["checked"] == (1 if pair else count + 1),
                             "unexpected invalidation or worker change")
            receipts = list(map(json.loads, proof.read_text().splitlines()))
            work.require(len(receipts) == int(lane == "verified"), "wrong proof inventory")
            if receipts:
                row = receipts[0]
                work.require(row["scope"] == "scalar-ir-total-pure" and row["root_source_sha256"] == sha
                             and row["functions"] == count + 1 and row["checked"] == event["checked"]
                             and row["mode"] == operation, "wrong proof generation")
            if operation == "build":
                exe = directory / "target/debug/verify_bench"
                if receipts:
                    work.require(receipts[0]["artifact_sha256"] == [hashlib.sha256(exe.read_bytes()).hexdigest()],
                                 "binary digest mismatch")
                subprocess.run([exe], check=True, timeout=10)
            if pair:
                samples[lane].append(elapsed)
            print(json.dumps(dict(operation=operation, pair=pair, lane=lane, elapsed_ns=elapsed,
                                  source_sha256=sha, checked=event["checked"], functions=event["functions"],
                                  reemitted=event["reemitted"], proofs=receipts), sort_keys=True), file=output, flush=True)
    result = dict(median_ms={k: statistics.median(v)/1e6 for k, v in samples.items()},
                  verified_over_ordinary=sum(samples["verified"])/sum(samples["ordinary"]))
    if sdk:
        result["rustc_over_verified"] = sum(samples["rustc"])/sum(samples["verified"])
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--package", type=Path, required=True)
    parser.add_argument("--sdk", type=Path, help="independent Rust SDK for a third timing lane")
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--helpers", type=int, default=128)
    parser.add_argument("--rounds", type=int, default=24)
    args = parser.parse_args()
    if not 1 <= args.helpers <= 2048 or not 2 <= args.rounds <= 1000 or args.rounds % 2:
        parser.error("use 1..2048 helpers and an even number of rounds in 2..1000")
    package = args.package.resolve()
    work.verify_native_install(package)
    sdk = args.sdk.resolve() if args.sdk else None
    reference = {}
    if sdk:
        if args.rounds % 6:
            parser.error("use complete blocks of six orders with --sdk")
        rustc = sdk / "bin/rustc"
        work.require(not rustc.samefile(package / "bin/rustc"), "reference compiler must be independent")
        work.require((sdk / "bin/cargo").samefile(package / "bin/cargo")
                     or hashlib.sha256((sdk / "bin/cargo").read_bytes()).digest()
                     == hashlib.sha256((package / "bin/cargo").read_bytes()).digest(), "Cargo versions differ")
        version = subprocess.check_output([rustc, "-vV"], env=dict(os.environ, LD_LIBRARY_PATH=str(sdk / "lib")),
                                          text=True, timeout=30)
        reference["rustc"] = dict(sha256=hashlib.sha256(rustc.read_bytes()).hexdigest(), version=version)
    with tempfile.TemporaryDirectory(prefix="proof-") as tmp, args.output.open("x") as output:
        results = {op: run(package, Path(tmp) / op, op, args.helpers, args.rounds, output, sdk)
                   for op in ("check", "build")}
    receipt = json.loads((package / "lib/lustr-build.json").read_text())
    print(json.dumps(dict(schema="lustr-proof-comparison-v1" if sdk else "lustr-proof-overhead-v1",
                          package=receipt, helpers=args.helpers, **reference,
                          rounds=args.rounds, results=results,
                          rows_sha256=hashlib.sha256(args.output.read_bytes()).hexdigest()), indent=2, sort_keys=True))


if __name__ == "__main__":
    main()
