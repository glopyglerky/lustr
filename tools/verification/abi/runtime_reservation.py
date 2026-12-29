#!/usr/bin/env python3
"""Compare the same optimized cross-crate reservation loop on Linux x86-64."""
import argparse
import json
import os
from pathlib import Path
import resource
import shutil
import statistics
import subprocess
import tempfile
import time

from partition import digest, extract, require, sha
import reservation


CLIENT = """fn main() {
    let mut i = 0u64;
    let mut total = 0u64;
    while i < 16777216 {
        let sample = i & 65535;
        let limit = (sample * 229) & 65535;
        let used = (sample * 197) & 65535;
        let charge = (sample * 13) & 4095;
        total += policy::allocate(limit, used, charge);
        i += 1;
    }
    println!("{}", total);
}
"""
FLAGS = ["--edition=2024", "-Cpanic=abort", "-Copt-level=3", "-Cembed-bitcode=no", "--crate-name=timed"]
PAIRS = 36


def expected():
    total = 0
    for sample in range(65536):
        limit, used, charge = (sample * 229) % 65536, (sample * 197) % 65536, (sample * 13) % 4096
        total += used + charge if used + charge <= limit else used
    return f"{256 * total}\n".encode()


def compile_pair(root, kit, sdk, solver):
    receipt = json.loads((kit / "lib/lustr-build.json").read_bytes())
    require(receipt["rust_driver"] is False and all(digest(kit / k) == v for k, v in receipt["sha256"].items())
            and (kit.parent / "BUILD-PROFILE.txt").read_text().startswith("Cargo artifact profile: release\n")
            and digest(kit / "bin/cargo") == digest(sdk / "bin/cargo")
            and digest(sdk / "bin/rustc") == "ca9d833d09469a534ca1449e71ca9961608409cdb257df96cf8035338fac28de",
            "compiler or profile mismatch")
    provider = reservation.build(root, kit, solver)
    original = list((root / "target/release").rglob("libpolicy-*.rlib"))
    require(len(original) == 1, "ambiguous native provider")
    archive = original[0]
    # Cargo uses a metadata stub inside this rlib. Require the published
    # sidecar and archive from the exact same verified build.
    require([digest(archive), digest(archive.with_suffix(".rmeta"))] == provider["proofs"][0]["artifact_sha256"],
            "wrong native metadata/archive pair")
    src = root / "time.rs"
    src.write_text(CLIENT)
    native = dict(PATH=f"{kit}/bin:/usr/bin:/bin", HOME=str(root / "home"), LUSTR_DENY_RUST_DRIVER="1",
                  LUST_DAEMON_SOCKET=str(root / "timed.sock"), LUST_DAEMON_IDLE="2", LUST_CACHE_DIR=str(root / "cache"),
                  LUSTR_TRACE_PATH=str(root / "runtime.trace"))
    stock = dict(PATH=f"{sdk}/bin:/usr/bin:/bin", HOME=str(root / "home"), RUSTC=str(sdk / "bin/rustc"),
                 CARGO_HOME=str(root / "cargo"), CARGO_TARGET_DIR=str(root / "stock"), LD_LIBRARY_PATH=str(sdk / "lib"))
    command = [sdk / "bin/cargo", "build", "--release", "--frozen", "--jobs", "1", "--message-format=json"]
    lib, _, done = map(json.loads, subprocess.check_output(command, cwd=root, env=stock).splitlines())
    require(done["success"] and lib["target"]["name"] == "policy" and lib["profile"]["opt_level"] == "3",
            "wrong stock provider")
    stock_archive, = (Path(f) for f in lib["filenames"] if f.endswith(".rlib"))
    for lane, toolchain, env, lib in (("lustr", kit, native, archive), ("rustc", sdk, stock, stock_archive)):
        command = [toolchain / "bin/rustc", *FLAGS, "--extern", f"policy={lib}",
                   "--extern", f"policy={lib.with_suffix('.rmeta')}", src, "-o", root / lane]
        subprocess.run(command, cwd=root, env=env, check=True, timeout=120)
    trace = list(map(json.loads, (root / "runtime.trace").read_bytes().splitlines()))
    require(trace == [{"engine": "lust", "entry": "daemon"}], "wrong timed client route")
    readobj = Path(shutil.which("llvm-readobj") or "").resolve(strict=True)
    code = extract(root / "lustr", provider["symbol"], readobj, True)
    require(code.hex() == provider["solver"]["code"], "verified function changed in the timed program")
    require(src.read_text() == CLIENT and (root / "policy/src/lib.rs").read_text() == reservation.PROVIDER,
            "workload changed")
    return dict(package=receipt, stock_rustc_sha256=digest(sdk / "bin/rustc"), provider=provider,
                client_sha256=digest(src), client_flags=FLAGS, stock_archive_sha256=digest(stock_archive),
                native_trace=trace, native_function_sha256=sha(code))


def run(root, lane, output):
    before = resource.getrusage(resource.RUSAGE_CHILDREN)
    start = time.monotonic_ns()
    observed = subprocess.check_output([root / lane], cwd=root, env={}, timeout=30)
    elapsed = time.monotonic_ns() - start
    after = resource.getrusage(resource.RUSAGE_CHILDREN)
    require(observed == output, "incorrect runtime checksum")
    cpu = (after.ru_utime - before.ru_utime) + (after.ru_stime - before.ru_stime)
    return dict(lane=lane, wall_ns=elapsed, cpu_us=round(cpu * 1e6))


def measure(root):
    output = expected()
    lanes = ("lustr", "rustc")
    binaries = {lane: digest(root / lane) for lane in lanes}
    for lane in lanes:
        run(root, lane, output)
    rows = [dict(pair=i, **run(root, lane, output)) for i in range(PAIRS)
            for lane in (lanes if i % 2 == 0 else lanes[::-1])]
    require(all(digest(root / k) == v for k, v in binaries.items()), "timed binary changed")
    medians = {lane: {key: statistics.median(row[key] for row in rows if row["lane"] == lane)
                      for key in ("wall_ns", "cpu_us")} for lane in lanes}
    return dict(binary_sha256=binaries, checksum=int(output), calls=16777216, pairs=PAIRS,
                median=medians, observations=rows, performance_qualified=False, client_verified=False,
                scope="One simulated allocation loop with process startup. Only the native provider has a translation proof.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for option in ("kit", "sdk", "z3"):
        parser.add_argument("--" + option, required=True, type=Path)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="lustr-runtime-") as tmp:
        root = Path(tmp)
        record = compile_pair(root, args.kit.resolve(), args.sdk.resolve(), args.z3.resolve())
        record.update(measure(root), harness_sha256=digest(Path(__file__)))
        print(json.dumps(record, indent=2))


if __name__ == "__main__":
    main()
