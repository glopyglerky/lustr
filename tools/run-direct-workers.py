#!/usr/bin/env python3
"""Capture both direct-worker trials in one borrowed, disposable workspace."""

import argparse
import gzip
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import re
import stat
import subprocess
import sys
import tempfile


EVIDENCE = (Path(__file__).resolve().parents[1] / "docs/compiler-set/evidence"
            / "native-verification-20261227")
DRIVER = EVIDENCE / "direct-workers.py"
REPLAY = EVIDENCE / "replay-direct.py"
PHASES = (("cold", 60), ("warm", 144))
MAX_REPORT = 128 << 10
MAX_HISTORY = 8 << 20


def read_file(path, limit):
    fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    with os.fdopen(fd, "rb") as stream:
        info = os.fstat(fd)
        if not stat.S_ISREG(info.st_mode) or info.st_nlink != 1 or info.st_size > limit:
            raise ValueError(f"unexpected evidence file {path.name}")
        data = stream.read(limit + 1)
        if len(data) != info.st_size:
            raise ValueError(f"evidence changed during capture {path.name}")
        return data


def digest(data):
    return hashlib.sha256(data).hexdigest()


def invoke(work, phase, count, env):
    # Leave every timing, order, correctness check and package pin in the original
    # harness. A nonzero exit aborts the pair without retrying a compiler.
    history = work / (phase + ".jsonl")
    with history.open("xb") as output:
        subprocess.run([sys.executable, "-IB", str(DRIVER), phase, str(count)],
                       cwd=work, env=env, check=True, stdout=output)
    return (read_file(work / ("subset-" + phase) / "summary.json", MAX_REPORT),
            read_file(history, MAX_HISTORY))


def verify(files, short, scratch):
    # Load only the checkout's replay code. Its file lookups see an isolated
    # copy of the exact bytes we intend to publish, never the compiler workdir.
    spec = importlib.util.spec_from_file_location("direct_replay", REPLAY)
    replay = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(replay)
    with tempfile.TemporaryDirectory(dir=scratch, prefix="v-") as name:
        root = Path(name)
        (root / DRIVER.name).write_bytes(DRIVER.read_bytes())
        for filename, data in files.items():
            (root / filename).write_bytes(data)
        replay.HERE = root
        replay.replay(short)


def capture(scratch, revision, env):
    if not re.fullmatch("[0-9a-f]{40}", revision):
        raise ValueError("expected a complete source commit")
    short = revision[:8]
    files = {}
    with tempfile.TemporaryDirectory(dir=scratch, prefix="d-") as name:
        work = Path(name)
        longest = work / "subset-cold/build/59/lustr/s"
        if len(os.fsencode(longest)) >= 104:
            raise ValueError("scratch path too long for worker sockets")
        # No getenv fallback. The caller supplies an admitted scratch root.
        child = dict(env, WORK=name, TMPDIR=name, TMP=name, TEMP=name)
        for phase, count in PHASES:
            report, history = invoke(work, phase, count, child)
            parsed = json.loads(report)
            if (parsed["package"]["source_commit"] != revision
                    or parsed["performance_qualified"] is not False):
                raise ValueError("wrong candidate or unexpected qualification claim")
            stem = f"direct-{phase}-{short}"
            files[stem + ".json"] = report
            files[stem + ".jsonl.gz"] = gzip.compress(history, mtime=0)
    verify(files, short, scratch)
    return files


def write_new(directory, name, data):
    fd = os.open(name, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW,
                 0o600, dir_fd=directory)
    with os.fdopen(fd, "wb") as stream:
        stream.write(data)
        stream.flush()
        os.fsync(stream.fileno())


def run(scratch, output, revision, environ):
    scratch = scratch.resolve(strict=True)
    output = output.parent.resolve(strict=True) / output.name
    if output.is_relative_to(scratch):
        raise ValueError("keep results outside disposable scratch")
    env = environ.copy()
    for key in ("LUSTR_KIT", "SDK", "PRISTINE"):
        env[key] = str(Path(env[key]).resolve(strict=True))
    receipt = Path(env["LUSTR_KIT"]) / "lib/lustr-build.json"
    if json.loads(receipt.read_bytes())["source_commit"] != revision:
        raise ValueError("candidate source does not match before launch")
    # Claim a fresh destination before running either trial. Only a complete,
    # replayed pair has a manifest. Never clean up a caller-supplied directory.
    output.mkdir(mode=0o700)
    fd = os.open(output, os.O_DIRECTORY | os.O_RDONLY | os.O_NOFOLLOW)
    try:
        files = capture(scratch, revision, env)
        hashes = {name: digest(data) for name, data in files.items()}
        for name, data in files.items():
            write_new(fd, name, data)
        os.fsync(fd)
        record = dict(source_commit=revision, performance_qualified=False,
                      driver=digest(DRIVER.read_bytes()), replay=digest(REPLAY.read_bytes()),
                      files=hashes)
        write_new(fd, "manifest.json", (json.dumps(record, sort_keys=True) + "\n").encode())
        os.fsync(fd)
    finally:
        os.close(fd)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--scratch-parent", required=True, type=Path)
    parser.add_argument("--output", required=True, type=Path)
    parser.add_argument("--revision", required=True)
    args = parser.parse_args()
    run(args.scratch_parent, args.output, args.revision, os.environ)
