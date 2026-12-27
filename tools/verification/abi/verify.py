#!/usr/bin/env python3
"""Compile the closed ABI workload with installed Lustr and verify its exact IR."""

import argparse
import hashlib
import json
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile

from bitvectors import Counterexample, prove, require

TARGET = "x86_64-unknown-linux-gnu"
BUILD = ["build", "--frozen", "--jobs", "1", "--message-format=json"]
PROFILE = {"debug_assertions": True, "overflow_checks": True, "panic_abort": True}
CRATES = {"gates": ("enabled", "decide", "choose", "permits", "blocks"), "relay": ("route",)}
FIXTURE = {
    "gates/src/lib.rs": """#![no_std]
pub struct Gate { pub active: bool }
impl Gate {
    pub fn permits(self, ch: char) -> bool { self.active && ch != 'x' }
}
impl Gate {
    pub fn blocks(self, ch: char) -> bool { !self.active || ch == 'x' }
}
fn enabled(active: bool, ch: char) -> bool { active && ch != 'x' }
pub fn decide(active: bool, ch: char) -> bool { !enabled(!active, ch) }
pub fn choose(active: bool, ch: char) -> char { if enabled(active, ch) { ch } else { 'z' } }
""",
    "src/lib.rs": """#![no_std]
pub fn route(active: bool, ch: char) -> char {
    gates::choose(!gates::decide(active, ch), ch)
}
""",
    "gates/Cargo.toml": """[package]
name = "gates"
version = "0.1.0"
edition = "2024"
""",
    "Cargo.toml": """[package]
name = "relay"
version = "0.1.0"
edition = "2024"

[dependencies]
gates = { path = "gates" }

[profile.dev]
debug = 0
panic = "abort"
""",
    "Cargo.lock": """version = 4

[[package]]
name = "gates"
version = "0.1.0"

[[package]]
name = "relay"
version = "0.1.0"
dependencies = [
 "gates",
]
""",
}


def sha(data):
    return hashlib.sha256(data).hexdigest()


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def inventory(rows, key, names):
    result = {row[key]: row for row in rows}
    require(len(result) == len(rows) and result.keys() == set(names), f"wrong {key} inventory")
    return result


def negative_control(modules, native, rust, assemble):
    # Keep a valid, type-correct ABI call but force choose's flag to false.
    ir = modules["route"]
    conversions = list(re.finditer(r" = trunc i8 (%\w+) to i1", ir))
    require(len(conversions) == 2, "expected both imported bool arguments")
    start, end = conversions[1].span(1)
    mutant = ir[:start] + "0" + ir[end:]

    def expect_failure(name, changed, witness):
        assemble(changed)
        try:
            prove({**modules, name: changed}, native, rust)
        except Counterexample as error:
            require(str(error) == witness, f"unexpected counterexample {error}")
            return {"ir_sha256": sha(changed.encode()), "counterexample": str(error)}
        raise ValueError(f"mutated {name} translation passed")

    route = expect_failure("route", mutant, "route(False, U+0000) returned 122, expected 0")
    gate = modules["blocks"]
    require(gate.count("icmp eq i32 ") == 1, "unexpected second method comparison")
    blocks = expect_failure("blocks", gate.replace("icmp eq i32 ", "icmp ne i32 "),
                            "blocks(True, U+0000) returned 1, expected 0")
    return {"route": {**route, "mutation": "second trunc i8 operand set to 0"},
            "blocks": {**blocks, "mutation": "char comparison inverted"}}


def bind_artifacts(root, messages, reports, identities, run, assemble):
    """Bind the checked instruction streams to the two fresh Cargo artifacts."""
    modules, native, rust, artifacts = {}, {}, {}, {}
    for crate, msg in zip(CRATES, messages, strict=True):
        directory, report = reports[crate]
        context = report["context"]
        source = root / ("gates/src/lib.rs" if crate == "gates" else "src/lib.rs")
        require(msg["reason"] == "compiler-artifact" and msg["fresh"] is False and
                msg["target"]["name"] == crate and msg["target"]["src_path"] == str(source)
                and msg["profile"]["opt_level"] == "0" and msg["profile"]["debuginfo"] == 0,
                f"{crate} Cargo unit")
        require(report["schema"] == "lustr-public-scalar-library-v1" and report["status"] == 0
                and report["outcome"] == "emitted" and report["phase"] == "complete"
                and not report["artifact_reused"] and report["source_sha256"] == digest(source)
                and context["target"] == TARGET and context["profile"] == PROFILE
                and context["source_path"] == str(source) and context["edition"] == "2024"
                and context["sdk_receipt_sha256"] == identities["sdk-receipt"], f"{crate} report")
        outputs = inventory(report["outputs"], "emit", ("link", "metadata", "dep-info"))
        archive, metadata = (Path(outputs[k]["path"]) for k in ("link", "metadata"))
        require({archive, metadata} == set(map(Path, msg["filenames"])) and
                all(p.resolve(strict=True).is_relative_to(root / "target") for p in (archive, metadata))
                and digest(archive) == report["rlib_sha256"] == outputs["link"]["sha256"]
                and digest(metadata) == report["metadata_sha256"] == outputs["metadata"]["sha256"],
                f"{crate} published artifacts")
        if crate == "gates":
            provider = metadata
        else:
            dependency = f'ExternMetadata {{ alias: "gates", artifact: "{provider}" }}'
            require(dependency in report["native_context"], "wrong provider metadata")
        objects = inventory(report["objects"], "name", CRATES[crate])
        members = run("llvm-ar", "t", archive).decode().splitlines()
        require(sorted(members) == sorted(["lib.rmeta", "lib.rmeta-link"] +
                                         [obj["member"] for obj in objects.values()]), "archive members")
        symbols = directory / "staging/symbols.map"
        mapping = sorted(f"{o['native_symbol']} {o['rust_symbol']}" for o in objects.values())
        require(symbols.read_text().splitlines() == mapping, "unexpected symbol map")
        artifacts[crate] = {"rlib_sha256": digest(archive), "rmeta_sha256": digest(metadata),
                            "symbols_sha256": digest(symbols), "functions": {}}
        crate_prefix = None
        for name, obj in objects.items():
            native[name], rust[name] = obj["native_symbol"], obj["rust_symbol"]
            # The impl ordinal changes both the path and the crate backreference.
            prefix, owner = {"permits": ("M", "NtB2_4Gate"),
                             "blocks": ("Ms_", "NtB4_4Gate")}.get(name, ("", ""))
            symbol = re.fullmatch(
                rf"_RNv{prefix}(Cs[0-9a-zA-Z]*_{len(crate)}{crate}){owner}{len(name)}{name}", rust[name])
            require(re.fullmatch(r"f_[0-9a-f]{16}", native[name]) and symbol, f"{name} symbol binding")
            require(crate_prefix is None or symbol[1] == crate_prefix, f"{name} crate identity")
            crate_prefix = symbol[1]
            member = obj["member"]
            require(re.fullmatch(rf"{crate}_([0-9a-f]{{16}})\.o", member), "invalid member")
            base = "staging/native_" + member[len(crate) + 1:-2]
            require(obj["llvm_ir_path"] == base + ".ll" and obj["original_path"] == base + ".o"
                    and obj["renamed_path"] == "staging/" + member and not obj["reused"],
                    f"{name} object binding")
            ir = (directory / obj["llvm_ir_path"]).read_bytes()
            modules[name] = ir.decode("ascii")
            assemble(modules[name])
            # Replay the documented cc.rs recipe and the actual symbol map.
            # Check the bytes Cargo published, including the imported relocations.
            original = run("clang", f"--target={TARGET}", "-Wno-override-module", "-O0",
                           "-x", "ir", "-c", "-", "-o", "-", data=ir)
            require(original == (directory / obj["original_path"]).read_bytes() and
                    sha(original) == obj["original_sha256"], f"{name} IR replay")
            renamed = run("llvm-objcopy", f"--redefine-syms={symbols}", "-", "-", data=original)
            require(renamed == (directory / obj["renamed_path"]).read_bytes()
                    == run("llvm-ar", "p", archive, member) and sha(renamed) == obj["renamed_sha256"],
                    f"{name} published object replay")
            artifacts[crate]["functions"][name] = {
                "native": native[name], "rust": rust[name], "member": member, "llvm_ir": modules[name],
                "ir_sha256": sha(ir), "original_sha256": sha(original), "member_sha256": sha(renamed),
            }

    require(len(set(native.values())) == len(native), "duplicate native symbol")
    return modules, native, rust, artifacts


def check_machine_code(root, env, run, reports, artifacts, rust):
    """Execute the exact renamed archive members on the complete defined domain."""
    objects = {}
    for crate, data in artifacts.items():
        for name, obj in data["functions"].items():
            path = reports[crate][0] / "staging" / obj["member"]
            require(digest(path) == obj["member_sha256"], "archive member changed before link")
            objects[name] = path
    # Use the scalar x86-64 call interface, including the single-field
    # receiver. No Rust code is recompiled for the executable comparison.
    declarations = []
    for name in CRATES["gates"] + CRATES["relay"]:
        ty = "_Bool" if name in ("permits", "blocks", "enabled", "decide") else "unsigned"
        declarations.append(f'extern {ty} {name}(_Bool, unsigned) __asm__("{rust[name]}");')
    harness = ("\n".join(declarations) + r"""
int main(void) {
    unsigned pairs = 0;
    for (unsigned a = 0; a < 2; ++a) {
        for (unsigned c = 0; c < 0x110000; ++c) {
            if (c >= 0xd800 && c <= 0xdfff) continue;
            if (blocks(a, c) != (!a || c == 'x')) return 17;
            if (permits(a, c) != (a && c != 'x')) return 11;
            if (enabled(a, c) != (a && c != 'x')) return 12;
            if (decide(a, c) != (a || c == 'x')) return 13;
            if (choose(a, c) != (a && c != 'x' ? c : 'z')) return 14;
            if (route(a, c) != (!a && c != 'x' ? c : 'z')) return 15;
            ++pairs;
        }
    }
    return pairs == 2224128 ? 0 : 16;
}
""").encode("ascii")
    run("clang", f"--target={TARGET}", "-O0", "-x", "c", "-c", "-", "-o", "check.o", data=harness)

    def link_and_run(name, members, expected):
        run("clang", f"--target={TARGET}", "check.o", *members.values(), "-o", name)
        binary = root / name
        result = subprocess.run([binary], cwd=root, env=env, capture_output=True, timeout=30)
        require(result.returncode == expected and not result.stdout and not result.stderr,
                f"{name} executable returned {result.returncode}, expected {expected}")
        return digest(binary)

    executable = link_and_run("abi", objects, 0)
    # Change a single machine-code input, retaining the already checked
    # caller and the real symbol. Failure must come from the receiver test.
    ir = artifacts["gates"]["functions"]["permits"]["llvm_ir"]
    require(ir.count("icmp ne i32 ") == 1, "unexpected receiver comparison")
    mutant = ir.replace("icmp ne i32 ", "icmp eq i32 ")
    run("clang", f"--target={TARGET}", "-Wno-override-module", "-O0", "-x", "ir", "-c", "-",
        "-o", "fault.o", data=mutant.encode("ascii"))
    run("llvm-objcopy", f"--redefine-syms={reports['gates'][0] / 'staging/symbols.map'}",
        "fault.o", "mutated.o")
    rejected = link_and_run("faulty", {**objects, "permits": root / "mutated.o"}, 11)
    require(executable != rejected, "machine-code control reproduced the original executable")
    # Keep both valid method bodies and signatures. Exchange only the exported
    # names, as a bad impl-to-symbol mapping would do.
    swapped = objects.copy()
    for name, other in (("blocks", "permits"), ("permits", "blocks")):
        swapped[name] = root / f"wrong-{name}.o"
        run("llvm-objcopy", "--redefine-sym", f"{rust[name]}={rust[other]}", objects[name], swapped[name])
    wrong_owner = link_and_run("wrong-method", swapped, 17)
    require(wrong_owner != executable, "method exchange reproduced the original executable")
    return {"inputs_per_function": 2_224_128,
            "swapped_method_symbols": {"executable_sha256": wrong_owner, "rejected_status": 17}, "harness_sha256": sha(harness),
            "executable_sha256": executable, "mutant_sha256": rejected,
            "mutation": "Gate::permits char comparison inverted", "rejected_status": 11}


def verify(kit, root):
    binaries = kit / "bin"
    llvm = kit / "lib/rustlib" / TARGET / "bin"
    require((binaries / "rustc").samefile(binaries / "lustr"), "kit rustc must be Lustr")
    require(not (kit / "libexec/lustr-host-proc-macro").exists(), "native-only kit required")
    env = {
        "HOME": str(root / "home"), "TMPDIR": str(root), "PATH": f"{binaries}:/usr/bin:/bin",
        "RUSTC": str(binaries / "rustc"), "LUSTR_DENY_RUST_DRIVER": "1",
        "CARGO_HOME": str(root / "cargo-home"), "CARGO_TARGET_DIR": str(root / "target"),
        "LUST_DAEMON_SOCKET": str(root / "daemon.sock"), "LUST_DAEMON_IDLE": "2",
        "LUST_CACHE_DIR": str(root / "cache"), "LUSTR_TRACE_PATH": str(root / "trace.jsonl"),
        "LUSTR_LIBRARY_REPORT_DIR": str(root / "reports"),
    }
    tools = {n: binaries / n for n in ("cargo", "rustc", "lustr", "lust", "lust-core")}
    tools.update({n: llvm / n for n in ("llvm-ar", "llvm-objcopy")})
    for name in ("clang", "llvm-as"):
        tool = shutil.which(name, path=env["PATH"])
        require(tool, f"missing {name}")
        tools[name] = Path(tool)
    inputs = {**tools, "sdk-receipt": kit / "lib/lustr-metadata/sdk-receipt.json",
              "python": Path(sys.executable)}
    for filename in ("verify.py", "bitvectors.py", "README.md"):
        inputs[filename] = Path(__file__).with_name(filename)
    identities = {name: digest(path) for name, path in inputs.items()}

    def run(tool, *args, data=b""):
        return subprocess.run([tools[tool], *args], input=data, cwd=root, env=env,
                              stdout=subprocess.PIPE, check=True).stdout

    def assemble(ir):
        run("llvm-as", "-o", "/dev/null", "-", data=ir.encode("ascii"))

    (root / "reports").mkdir()
    (root / "home").mkdir()
    for path, text in FIXTURE.items():
        (root / path).parent.mkdir(parents=True, exist_ok=True)
        (root / path).write_bytes(text.encode())
    messages = [json.loads(line) for line in run("cargo", *BUILD).splitlines()]
    require(messages.pop() == {"reason": "build-finished", "success": True}, "Cargo failed")
    require(len(messages) == len(CRATES), "unexpected Cargo units")
    trace = [json.loads(line) for line in (root / "trace.jsonl").read_bytes().splitlines()]
    require(trace == [{"engine": "lust", "entry": "daemon"}] * len(CRATES), "wrong compiler trace")
    reports = {}
    for path in (root / "reports").glob("*/report.json"):
        report = json.loads(path.read_bytes())
        crate = report["context"]["crate_name"]
        require(crate in CRATES and crate not in reports, "unexpected library report")
        reports[crate] = path.parent, report
    require(reports.keys() == CRATES.keys(), "missing library report")

    modules, native, rust, artifacts = bind_artifacts(root, messages, reports, identities, run, assemble)
    counts = prove(modules, native, rust)
    control = negative_control(modules, native, rust, assemble)
    machine = check_machine_code(root, env, run, reports, artifacts, rust)
    require(all((root / p).read_bytes() == text.encode() for p, text in FIXTURE.items()),
            "build changed the fixture")
    require(all(digest(p) == identities[n] for n, p in inputs.items()), "verification inputs changed")
    return {
        "schema": "lustr-bool-char-ir-v3", "machine_code": machine, "target": TARGET, "profile": PROFILE,
        "cargo_args": BUILD, "trace": trace, "LUSTR_DENY_RUST_DRIVER": "1",
        "input_sha256": identities, "fixture_sha256": {p: sha(t.encode()) for p, t in FIXTURE.items()},
        "artifacts": artifacts, "verified_inputs_per_function": counts, "negative_control": control,
        "statement": {
            "inputs": "bool (i1 zeroext), char (i32 Unicode scalar), all pairs",
            "outputs": "permits, blocks, enabled and decide return bool, choose and route return char",
            "property": "total and equal to bitvectors.specification on every input",
            "assumptions": "defined inputs, natural alignment, isolated stack slots, direct linked calls",
            "scope": "LLVM IR proof and exhaustive execution of these linked members only",
        },
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--kit", type=Path, required=True, help="native-only kit root containing bin/")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="lustr-abi-", dir="/tmp") as tmp:
        result = verify(args.kit.resolve(strict=True), Path(tmp))
    print(json.dumps(result, indent=2, sort_keys=True))


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, KeyError, IndexError, subprocess.CalledProcessError) as error:
        sys.exit(f"ABI validation failed: {error}")
