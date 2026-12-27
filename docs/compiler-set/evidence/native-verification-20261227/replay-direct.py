"""Recalculate direct-worker comparisons from the published request histories.

Run with Python 3.11+ and a short commit ID. Does not run a compiler or make
a performance qualification decision. A successful replay checks internal
consistency, not the origin of the measurements.
"""
import argparse
import gzip
import hashlib
import itertools
import json
import math
from pathlib import Path
import random
import re
import statistics

HERE = Path(__file__).resolve().parent
ENGINES = ("lust", "lustr", "rust")
ORDERS = list(itertools.permutations(ENGINES))


def sequence(cold, count):
    for op in ("check", "build"):
        if not cold:
            yield op, "first", -1, 1317
        for i in range(count):
            if cold:
                yield op, "cold", i, 1317 + i
            else:
                yield op, "noop", i, 1317 + i
                yield op, "body", i, 1318 + i
        if not cold:
            yield op, "invalid", -1, "true"
            yield op, "repair", -1, 1407


def validate_rows(rows, cold, count):
    samples = {}
    for op, step, i, parameter in sequence(cold, count):
        digest = None
        value = None
        if op == "build" and step != "invalid":
            # XOR of all 512 original constants (1000..1511) is zero.
            value = str(1317 ^ parameter)
        for engine in ORDERS[max(i, 0) % len(ORDERS)]:
            row = next(rows, None)
            if row is None:
                raise ValueError("truncated history")
            if digest is None:
                digest = row["source_sha256"]
            expected = dict(operation=op, phase=step, pair=i, parameter=parameter,
                            status=int(step == "invalid"), engine=engine, value=value,
                            source_sha256=digest)
            if any(row[k] != v for k, v in expected.items()) or not re.fullmatch("[a-f0-9]{64}", digest):
                raise ValueError(f"inconsistent request {op} {step} {i} {engine}")
            ns = row["elapsed_ns"]
            if type(ns) is not int or ns <= 0:
                raise ValueError("invalid elapsed time")
            if i >= 0:
                timings = samples.setdefault(f"{op}-{step}", {k: [] for k in ENGINES})
                timings[engine].append(ns / 1e6)
    if next(rows, None) is not None:
        raise ValueError("extra requests")
    return samples


def verify_stats(times, reported, count):
    n = count // len(ORDERS)
    rng = random.Random(20261226)
    blocks = {k: [sum(t[i:i+6]) for i in range(0, count, 6)] for k, t in times.items()}
    draws = [[rng.randrange(n) for _ in range(n)] for _ in range(20000)]

    def limits(values):
        ordered = sorted(values)
        return [ordered[499], ordered[19499]]

    def totals(engine):
        return [sum(blocks[engine][i] for i in draw) for draw in draws]

    base = totals("lustr")
    for engine, values in times.items():
        stats = dict(median=statistics.median(values), mean=statistics.mean(values),
                     p95=sorted(values)[math.ceil(.95 * count)-1], maximum=max(values))
        if engine != "lustr":
            ref = totals(engine)
            stats.update(reference_over_lustr=sum(blocks[engine])/sum(blocks["lustr"]),
                         ratio95=limits(x/y for x, y in zip(ref, base)),
                         added_ms95=limits((y-x)/count for x, y in zip(ref, base)))
        if stats.keys() != reported[engine].keys():
            raise ValueError("unrecognized summary statistics")
        for key, actual in stats.items():
            saved = reported[engine][key]
            if not isinstance(actual, list):
                saved, actual = [saved], [actual]
            if not all(math.isclose(a, b, rel_tol=1e-11, abs_tol=1e-11)
                       for a, b in zip(actual, saved, strict=True)):
                raise ValueError(f"{engine} {key} differs from raw timings")


def replay(rev):
    receipt = None
    script = hashlib.sha256((HERE / "direct-workers.py").read_bytes()).hexdigest()
    for phase, count in (("cold", 60), ("warm", 144)):
        name = f"direct-{phase}-{rev}"
        report = json.loads((HERE / (name + ".json")).read_bytes())
        pkg = report["package"]
        identity = (pkg, report["engines"])
        if (report["script_sha256"] != script or report["pairs"] != count
                or pkg["rust_driver"] is not False or not pkg["source_commit"].startswith(rev)
                or report["engines"]["lustr"] != pkg["sha256"]["bin/lustr"]
                or (receipt is not None and identity != receipt)):
            raise ValueError("compiler, harness or sample count mismatch")
        receipt = identity
        with gzip.open(HERE / (name + ".jsonl.gz")) as history:
            samples = validate_rows(map(json.loads, history), phase == "cold", count)
        if samples.keys() != report["results"].keys():
            raise ValueError("summary request set mismatch")
        for key, times in samples.items():
            verify_stats(times, report["results"][key], count)
            print(f"{rev} {key}  {count} paired requests verified")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("revision", type=str)
    args = parser.parse_args()
    if not re.fullmatch("[0-9a-f]{8}", args.revision):
        parser.error("expected an eight-digit hexadecimal revision")
    replay(args.revision)
