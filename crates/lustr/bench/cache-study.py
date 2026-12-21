#!/usr/bin/env python3
"""Compare native cache admission before/after the token-aware bypass repair.

One small source prints literal macro text, with no external input. This measures
the removed false positive, not general Rust compilation or changed-source reuse.
"""
import argparse
import datetime as dt
import json
import math
import os
from pathlib import Path
import statistics
import sys
import tempfile

import measure as common
from paired import paired_summary

SOURCE = b'fn main() { println!("env!(literal) include_str!(literal)"); }\n'
EXPECTED = b"env!(literal) include_str!(literal)\n"


def study(args, report):
    programs = {name: common.executable(getattr(args, name), name) for name in ("baseline", "candidate", "coordinator", "rustc")}
    identities = {name: {"path": path, "sha256": common.file_digest(Path(path))} for name, path in programs.items()}
    report["identities"] = identities
    with tempfile.TemporaryDirectory(prefix="lustr-cache-study-") as directory:
        work = Path(directory)
        source = work / "main.rs"
        source.write_bytes(SOURCE)
        env = {name: value for name, value in os.environ.items() if not name.startswith("LUST_") and name != "LUSTC"}
        env.update(LUST_NO_DAEMON="1", LUST_NO_CACHE="0", LUST_THREADS="4")
        oracle = common.process([programs["rustc"], "--edition=2024", "-Cpanic=abort", "-Coverflow-checks=on", str(source), "-o", str(work / "oracle")], work, env, args.timeout)
        common.require_success(oracle, "compile reference program")
        executed = common.process([str(work / "oracle")], work, env, args.timeout)
        common.require_success(executed, "execute reference program")
        if executed["stdout"].get("text", "").encode() != EXPECTED:
            raise common.BenchmarkError("reference program output differs")
        report["reference"] = {"build": oracle, "run": executed}

        def command(route, operation, timings=False):
            selected_env = env.copy()
            selected_env.update(LUSTC=programs[route], LUST_CACHE_DIR=str(work / f"cache-{route}"))
            argv = [programs["coordinator"], "--engine", "lust", operation, str(source)]
            if operation == "build":
                argv.extend(["-o", str(work / f"program-{route}")])
            if timings:
                argv.append("--timings")
            result = common.process(argv, work, selected_env, args.timeout)
            common.require_success(result, f"{route} native {operation}")
            return result

        def guard():
            if source.read_bytes() != SOURCE or any(common.file_digest(Path(path)) != identities[name]["sha256"] for name, path in programs.items()):
                raise common.BenchmarkError("source or compiler changed during cache experiment")

        for operation in ("check", "build"):
            # Warm both the OS and each compiler's own cache before measuring.
            for route in ("baseline", "candidate"):
                report["warmups"].append({"scenario": operation, "route": route, "build": command(route, operation)})
                observed = command(route, operation, timings=True)
                hit = "whole-request cache hit" in observed["stderr"].get("text", "")
                if hit != (route == "candidate"):
                    raise common.BenchmarkError("observed cache admission does not match the proposed repair")
                report["cache_verification"].append({"scenario": operation, "route": route, "whole_request_hit": hit, "probe": observed})
            for index in range(args.samples):
                guard()
                for route in (("baseline", "candidate") if index % 2 == 0 else ("candidate", "baseline")):
                    built = command(route, operation)
                    row = {"scenario": operation, "sample": index, "route": route, "build": built}
                    if operation == "build":
                        run = common.process([str(work / f"program-{route}")], work, env, args.timeout)
                        common.require_success(run, "native cached executable")
                        if run["stdout"].get("text", "").encode() != EXPECTED:
                            raise common.BenchmarkError("cached native output differs from rustc")
                        row["runtime"] = run
                    report["samples"].append(row)
                    common.write_report(report, args.output)
                guard()
        for operation in ("check", "build"):
            values = {route: [row["build"]["elapsed_ns"] for row in report["samples"] if row["route"] == route and row["scenario"] == operation] for route in ("baseline", "candidate")}
            report["statistics"][operation] = {"routes": {route: {"samples": len(times), "median_ns": statistics.median(times), "p95_ns": sorted(times)[math.ceil(.95 * len(times)) - 1]} for route, times in values.items()}, "paired": paired_summary(zip(values["baseline"], values["candidate"]))}
        report["passed"] = True


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("baseline", "candidate", "coordinator", "rustc", "output"):
        parser.add_argument("--" + name, required=True)
    parser.add_argument("--samples", type=int, default=16)
    parser.add_argument("--timeout", type=float, default=120)
    args = parser.parse_args()
    if args.samples < 2 or args.samples % 2 or not math.isfinite(args.timeout) or args.timeout <= 0 or Path(args.output).exists():
        parser.error("use a new report, positive timeout and an even sample count of at least two")
    report = {"format_version": 1, "created_utc": dt.datetime.now(dt.timezone.utc).isoformat(), "hardware": common.hardware(), "source": {"text": SOURCE.decode(), "sha256": common.digest(SOURCE)}, "method": {"scope": "unchanged small single-file native program with literal macro text; cold processes, warm per-route caches and OS cache", "order": "balanced alternating pairs", "timings": "whole command wall time without --timings; cache instrumentation and program execution outside timing", "limits": "narrow false-positive repair; no changed-source, general Rust, or automatic routing claim"}, "warmups": [], "cache_verification": [], "samples": [], "statistics": {}, "errors": [], "passed": False}
    try:
        study(args, report)
    except (common.BenchmarkError, OSError, ValueError, KeyboardInterrupt) as error:
        report["errors"].append(str(error) or "interrupted")
        report["statistics"] = {}
    common.write_report(report, args.output)
    print(json.dumps({name: report[name] for name in ("passed", "errors", "statistics")}), file=sys.stderr)
    return 0 if report["passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
