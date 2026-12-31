#!/usr/bin/env python3
"""Compare the unchanged native logscan application with the declared Rust SDK.

This is a focused correctness gate, not full compiler or release qualification.
The candidate must build and run normally. An independent oracle cannot rescue
a failed build, signal, timeout, or different exit/stdout/stderr result.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import signal
import subprocess


APPLICATION = Path("compiler/native/bench/real/main.rs")


def digest(path):
    with path.open("rb") as stream:
        value = hashlib.sha256()
        for block in iter(lambda: stream.read(1024 * 1024), b""):
            value.update(block)
    return value.hexdigest()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--source", type=Path, default=Path(__file__).resolve().parents[1])
    parser.add_argument("--lust", type=Path, required=True)
    parser.add_argument("--rustc", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    source, output = args.source.resolve(strict=True), args.output.absolute()
    # Keep the requested argv[0] and sibling core layout, including SDK proxies.
    lust, rustc = args.lust.absolute(), args.rustc.absolute()
    output.mkdir(parents=True, exist_ok=False, mode=0o700)
    application = source / APPLICATION
    report = {"schema": "lustr-native-application-v1", "passed": False,
              "full_compiler_qualification": False, "commands": []}

    def save():
        (output / "report.json").write_text(json.dumps(report, indent=2) + "\n")

    def run(label, argv, env, timeout=60):
        row = {"label": label, "argv": list(map(str, argv)), "exit": None, "timed_out": False}
        report["commands"].append(row)
        save()
        stdout, stderr = output / (label + ".stdout"), output / (label + ".stderr")
        with stdout.open("wb") as out, stderr.open("wb") as err:
            child = subprocess.Popen(list(map(str, argv)), cwd=output, env=env,
                                     stdout=out, stderr=err, start_new_session=True)
            try:
                child.wait(timeout=timeout)
            except subprocess.TimeoutExpired:
                row["timed_out"] = True
                # Address only this runner's live session; never signal a
                # numeric process group after its leader has been reaped.
                if child.poll() is None:
                    try:
                        os.killpg(child.pid, signal.SIGKILL)
                    except ProcessLookupError:
                        pass
                child.wait(timeout=5)
        row.update(exit=child.returncode, stdout_sha256=digest(stdout), stderr_sha256=digest(stderr))
        save()
        return row

    def succeeds(row):
        return row["exit"] == 0 and not row["timed_out"]

    save()
    try:
        report.update(source_head=subprocess.check_output(
            ["git", "-C", str(source), "rev-parse", "HEAD"], text=True).strip(),
            application=str(APPLICATION), application_sha256=digest(application),
            runner_sha256=digest(Path(__file__)), lust_sha256=digest(lust),
            lust_core_sha256=digest(lust.with_name("lust-core")), rustc_sha256=digest(rustc),
            dependency_pins={name: digest(source / name) for name in (
                "upstream/lust.pin", "upstream/bluefe-core.pin", "upstream/tinycc-macho-signing.json")})
        env = dict(os.environ)
        for name in ("LUST_FRONT_STATE", "LUST_STD_SRC", "LUST_LIBRARY", "LUST_RELEASE_C",
                     "LUST_UNWIND_TABLES", "LUST_SOURCES_READY"):
            env.pop(name, None)
        # One ordinary cold native build with private fresh cache state. The
        # separate main-transition gate requires actual retained daemon reuse.
        env.update(LUST_NO_DAEMON="1", LUST_CACHE_DIR=str(output / "cache"), LUST_THREADS="2")
        version = run("rustc-version", [rustc, "-vV"], env)
        oracle_build = run("oracle-build", [rustc, "--edition=2024", "-A", "warnings",
                                            application, "-o", output / "oracle"], env)
        if not all(succeeds(row) for row in (version, oracle_build)):
            raise RuntimeError("declared SDK oracle construction failed")
        oracle = run("oracle-run", [output / "oracle"], env, timeout=30)
        if not succeeds(oracle):
            raise RuntimeError("unchanged application did not succeed under the SDK oracle")
        # Expectations are recorded before executing the candidate.
        report["expected"] = {key: oracle[key] for key in ("exit", "stdout_sha256", "stderr_sha256")}
        save()
        native_build = run("native-build", [lust, "build", application, "--emit-c", output / "logscan",
                                            "-o", output / "native"], env)
        if not succeeds(native_build):
            raise RuntimeError("normal native application construction failed")
        report["emitted_c"] = {p.name: digest(p) for p in sorted(output.glob("logscan.u*.c"))}
        report["native_sha256"] = digest(output / "native")
        actual = run("native-run", [output / "native"], env, timeout=30)
        report["actual"] = {key: actual[key] for key in ("exit", "stdout_sha256", "stderr_sha256")}
        report["application_unchanged"] = digest(application) == report["application_sha256"]
        report["passed"] = (not actual["timed_out"] and actual["exit"] >= 0
                            and report["actual"] == report["expected"] and report["application_unchanged"])
    except (OSError, subprocess.SubprocessError, RuntimeError) as error:
        report["failure"] = str(error)
    finally:
        save()
    print(json.dumps({key: report.get(key) for key in ("passed", "application_unchanged", "failure")}))
    return 0 if report["passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
