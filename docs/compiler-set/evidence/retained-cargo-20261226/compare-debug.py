"""Alternate complete Cargo requests on identical Rust input, with an independent output oracle."""
from collections import defaultdict
from itertools import permutations
import hashlib, json, os, pathlib, re, statistics, subprocess, sys, time

root = pathlib.Path.cwd()
packages = {k: pathlib.Path(os.environ[k.upper()]).resolve() for k in ("before", "after", "sdk")}
digest = lambda p: hashlib.sha256(p.read_bytes()).hexdigest()
assert len({digest(package / "bin/cargo") for package in packages.values()}) == 1
for key in ("before", "after"):
    package = packages[key]
    receipt = json.loads((package / "lib/lustr-build.json").read_bytes())
    for path, expected in receipt["sha256"].items():
        assert digest(package / path) == expected, path
    (root / (key + ".json")).write_text(json.dumps(receipt, indent=2, sort_keys=True) + "\n")
count, rounds = map(int, sys.argv[1:])
assert rounds >= 6 and rounds % 6 == 0
orders = list(permutations(packages))
durations = defaultdict(list)
records = (root / "commands.jsonl").open("x")
env0 = {k: v for k, v in os.environ.items()
        if not k.startswith(("RUST", "CARGO_", "LUST_", "LUSTR_", "LD_LIBRARY_PATH"))}
env0.update(CARGO_INCREMENTAL="1", CARGO_HOME=str(root / "home"))
for op in ("check", "build"):
    src = root / op / "src/main.rs"
    src.parent.mkdir(parents=True)
    project = src.parent.parent
    (project / "Cargo.toml").write_text('[package]\nname="body_edit"\nversion="0.1.0"\nedition="2024"\n[workspace]\n')
    src.write_text("fn main() {}\n")
    subprocess.run([packages["sdk"] / "bin/cargo", "generate-lockfile", "--offline"], cwd=project, env=env0, check=True)
    epochs = [("first", -1, 4310), ("noop", -1, 4310)]
    epochs += [("edit", i, 4311 + i) for i in range(rounds)]
    epochs += [("wider", -1, 51781), ("invalid", -1, "true"), ("repair", -1, 4218)]
    pids, valid = {}, {}
    for phase, i, arg in epochs:
        if phase != "noop":
            helpers = [f"fn step{j}(x: u64) -> u64 {{ x ^ {arg if j == count // 2 else j + 1000} }}" for j in range(count)]
            chain = [f"    let x = step{j}(x);" for j in range(count)]
            src.write_text("\n".join(helpers + ["fn main() {", "    let x = 0u64;"] + chain + ['    println!("{}", x);', "}", ""]))
        source_hash = digest(src)
        for name in orders[i % len(orders)]:
            tc = packages[name]
            state = root / (op + "-" + name)
            state.mkdir(exist_ok=True)
            target = state / "target"
            exe = target / "debug/body_edit"
            trace = state / "trace"
            work = state / "work"
            for file in (trace, work):
                file.write_text("")
            env = dict(env0, PATH=str(tc / "bin") + os.pathsep + env0["PATH"], RUSTC=str(tc / "bin/rustc"),
                       CARGO_TARGET_DIR=str(target), LUSTR_DENY_RUST_DRIVER="1", LUSTR_TRACE_PATH=str(trace),
                       LUSTR_WORK_PATH=str(work), LUST_CACHE_DIR=str(state / "cache"),
                       LUST_DAEMON_SOCKET=str(state / "s"), LUST_DAEMON_IDLE="120")
            start = time.monotonic_ns()
            result = subprocess.run([tc / "bin/cargo", op, "--frozen", "-j2", "--message-format=json"],
                                    env=env, cwd=project, capture_output=True, timeout=360)
            elapsed = time.monotonic_ns() - start
            events = [json.loads(row) for row in work.read_bytes().splitlines()]
            entries = [json.loads(row) for row in trace.read_bytes().splitlines()]
            messages = [json.loads(line) for line in result.stdout.splitlines() if line.startswith(b"{")]
            fresh = [m["fresh"] for m in messages if m.get("reason") == "compiler-artifact"]
            assert result.returncode == (101 if phase == "invalid" else 0), (name, op, phase, result.stderr[-600:])
            if phase == "invalid":
                assert b"bool" in result.stdout
                if op == "build": assert digest(exe) == valid[name]
            else:
                assert fresh == [phase == "noop"]
            if name != "sdk":
                assert all(e["engine"] in ("lust", "lust-failed") for e in entries)
                assert all(e["event"] == "native" for e in events)
                if phase == "noop": assert not events and not entries
                if phase in ("first", "edit", "wider", "repair"):
                    assert len(events) == len(entries) == 1
                    if phase == "first": pids[name] = events[0]["pid"]
                    if phase in ("edit", "wider"):
                        assert events[0]["pid"] == pids[name] and events[0]["checked"] == 1
            value = None
            if op == "build" and phase != "invalid":
                value = int(subprocess.check_output([exe], timeout=15))
                expected = 0
                for j in range(count): expected ^= arg if j == count // 2 else j + 1000
                assert value == expected
                valid[name] = digest(exe)
                if phase == "first" and name != "sdk":
                    syms = subprocess.check_output(["nm", "--defined-only", exe])
                    assert len(re.findall(rb"\bfl_[0-9a-f]{16}$", syms, re.M)) == count + 1
            if phase == "edit": durations[op + "-" + name].append(elapsed / 1e6)
            for event in events: event.pop("pid", None)
            print(json.dumps(dict(engine=name, count=count, operation=op, phase=phase, pair=i, elapsed_ns=elapsed,
                                  status=result.returncode, value=value, fresh=fresh, work=events, entries=entries,
                                  source_sha256=source_hash), sort_keys=True), file=records, flush=True)
summary = {key: dict(median_ms=statistics.median(values), mean_ms=statistics.mean(values), n=len(values))
           for key, values in durations.items()}
print(json.dumps(summary, indent=2, sort_keys=True))
