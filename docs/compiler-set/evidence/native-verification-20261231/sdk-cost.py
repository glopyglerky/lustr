"""Measure the installed metadata SDK loader in alternating process pairs."""

import hashlib
import json
from pathlib import Path
import resource
import statistics
import subprocess
import sys


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def cpu():
    usage = resource.getrusage(resource.RUSAGE_CHILDREN)
    return usage.ru_utime + usage.ru_stime


def main(kit, before, after):
    programs = {"before": before, "after": after}
    digest = sha(kit / "lib/lustr-metadata/sdk-receipt.json")
    symbol = None
    samples = []
    for pair in range(30):
        for lane in (programs if pair % 2 == 0 else reversed(programs)):
            command = [programs[lane], kit, digest]
            start = cpu()
            ns, kib, identity = subprocess.check_output(command, text=True).split()
            elapsed = cpu() - start
            if symbol is None:
                symbol = identity
            if identity != symbol:
                raise ValueError("core overflow symbol changed")
            samples.append(dict(engine=lane, pair=pair, nanoseconds=int(ns),
                                peak_kib=int(kib), cpu_ms=elapsed * 1000))
    medians = {}
    for lane in programs:
        rows = [row for row in samples if row["engine"] == lane]
        medians[lane] = {key: statistics.median(row[key] for row in rows)
                         for key in ("nanoseconds", "peak_kib", "cpu_ms")}
    print(json.dumps(dict(scope="SDK open_bound only, Linux x86-64, warm filesystem",
                          compiler_release=subprocess.check_output(["rustc", "-V"], text=True).strip(),
                          source=sha(Path(__file__).with_suffix(".rs")),
                          loader={name: sha(program) for name, program in programs.items()},
                          receipt=digest, symbol=symbol, measurements=samples,
                          medians=medians), indent=2))


if __name__ == "__main__":
    main(*(Path(arg).resolve(strict=True) for arg in sys.argv[1:]))
