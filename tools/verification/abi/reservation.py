#!/usr/bin/env python3
"""Validate the linked System V x86-64 reservation function against exact unsigned arithmetic."""
import argparse
import json
from pathlib import Path
import re
import shutil
import subprocess
import tempfile

import partition
from partition import digest, extract, require, sha


PROVIDER = """#![no_std]
pub fn allocate(limit: u64, used: u64, reserved: u64) -> u64 {
    if used > limit { return used; }
    if reserved <= limit - used { used + reserved } else { used }
}
"""
CLIENT = "fn main() { let _result = policy::allocate(9, 4, 5); }\n"
FILES = {**partition.FILES, "policy/src/lib.rs": PROVIDER, "src/main.rs": CLIENT}


def formula(code):
    """Decode a register-only leaf up to its sole final return."""
    require(1 < len(code) <= 128 and code[-1] == 0xc3, "invalid leaf length or return")
    regs = {7: "limit", 6: "used", 2: "reserved", 1: "rcx", 0: "rax"}
    lines = ["(set-logic QF_BV)"]
    lines += [f"(declare-const {name} (_ BitVec 64))" for name in regs.values()]
    carry = zero = None
    cursor = 0
    while cursor < len(code) - 1:
        start = cursor
        if code.startswith(b"\x31\xc0", cursor):  # xor eax,eax zero-extends to RAX
            dst, value = 0, "(_ bv0 64)"
            carry, zero = "false", "true"
            cursor += 2
        else:
            require(code[cursor] == 0x48 and cursor + 3 < len(code), "unknown or truncated instruction")
            op = code[cursor + 1]
            cursor += 2
            if op == 0x0f:
                require(cursor + 2 < len(code), "truncated conditional move")
                op = 0x0f00 | code[cursor]
                cursor += 1
            modrm = code[cursor]
            cursor += 1
            src, dst = (modrm >> 3) & 7, modrm & 7
            require(modrm >= 0xc0 and src in regs and dst in regs, "memory or unsupported register")
            a, b = regs[dst], regs[src]
            if op == 0x89:  # mov r/m64,r64
                value = b
            elif op in (0x29, 0x39):  # sub and cmp
                carry, zero = f"(bvult {a} {b})", f"(= {a} {b})"
                if op == 0x39:
                    continue
                value = f"(bvsub {a} {b})"
            elif op == 0x01:  # add r/m64,r64
                value = f"(bvadd {a} {b})"
                carry, zero = f"(bvult {value} {a})", f"(= {value} (_ bv0 64))"
            elif op in (0x0f42, 0x0f43, 0x0f46, 0x0f47):  # cmovb, ae, be, a
                require(carry is not None, "condition reads unspecified flags")
                le = f"(or {carry} {zero})"
                condition = {0x0f42: carry, 0x0f43: f"(not {carry})",
                             0x0f46: le, 0x0f47: f"(not {le})"}[op]
                # Unlike the other instructions, the ModRM reg field is
                # the destination. The condition flags are unchanged.
                dst, value = src, f"(ite {condition} {a} {b})"
            else:
                raise ValueError(f"unsupported instruction at {start}")
        regs[dst] = f"r{start}"
        lines.append(f"(define-fun r{start} () (_ BitVec 64) {value})")
    require(cursor == len(code) - 1, "instruction crosses return")
    lines += [
        "(define-fun sum () (_ BitVec 65) (bvadd ((_ zero_extend 1) used) ((_ zero_extend 1) reserved)))",
        "(define-fun expected () (_ BitVec 64) (ite (bvule sum ((_ zero_extend 1) limit))",
        "    ((_ extract 63 0) sum) used))",
        f"(assert (distinct {regs[0]} expected))",
        "(check-sat)",
    ]
    return ("\n".join(lines) + "\n").encode()


def prove(code, z3):
    def solve(data):
        result = subprocess.run([z3, "-in", "-smt2"], input=formula(data), check=True,
                                stdout=subprocess.PIPE, timeout=180)
        return result.stdout.strip()

    require(solve(code) == b"unsat", "reservation counterexample or unknown")
    controls = {}
    for name, original, mutant in [
        ("wrong-balance", "4829f1", "4829d1"),
        ("reversed-charge", "480f47d0", "480f46d0"),
        ("reversed-limit", "480f43c2", "480f42c2"),
        ("debit-instead-of-credit", "4801f0", "4829f0"),
    ]:
        before = bytes.fromhex(original)
        require(code.count(before) == 1, "unexpected mutation location")
        require(solve(code.replace(before, bytes.fromhex(mutant))) == b"sat",
                f"missing counterexample for {name}")
        controls[name] = "sat"
    return dict(code=code.hex(), query_sha256=sha(formula(code)), counterexample="unsat",
                mutations=controls, z3_sha256=digest(z3))


def sources():
    return {**{name: sha(data.encode()) for name, data in FILES.items()},
            "reservation.py": digest(Path(__file__)), "partition.py": digest(Path(partition.__file__))}


def build(root, kit, z3):
    require((kit / "bin/rustc").samefile(kit / "bin/lustr"), "expected Lustr as compiler")
    ar = kit / "lib/rustlib/x86_64-unknown-linux-gnu/bin/llvm-ar"
    readobj = Path(shutil.which("llvm-readobj") or "").resolve(strict=True)
    tools = {name: kit / "bin" / name for name in ("cargo", "lustr", "lust", "lust-core")}
    tools.update({"llvm-ar": ar, "llvm-readobj": readobj})
    identities = {name: digest(path) for name, path in tools.items()}
    for name, data in FILES.items():
        path = root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(data.encode())
    for directory in ("home", "reports"):
        (root / directory).mkdir()
    env = {
        "HOME": str(root / "home"), "TMPDIR": str(root), "CARGO_HOME": str(root / "cargo"),
        "PATH": f"{kit}/bin:/usr/bin:/bin", "RUSTC": str(kit / "bin/rustc"),
        "LUSTR_DENY_RUST_DRIVER": "1", "CARGO_TARGET_DIR": str(root / "target"),
        "LUST_DAEMON_SOCKET": str(root / "socket"), "LUST_DAEMON_IDLE": "2",
        "LUST_CACHE_DIR": str(root / "cache"), "LUSTR_TRACE_PATH": str(root / "trace"),
        "LUSTR_LIBRARY_REPORT_DIR": str(root / "reports"), "LUSTR_PROOF_PATH": str(root / "proofs"),
        "RUSTFLAGS": "--lustr-verify=pure",
    }
    args = ["build", "--release", "--frozen", "--jobs", "1", "--message-format=json"]
    output = subprocess.check_output([tools["cargo"], *args], cwd=root, env=env)
    lib, client, done = map(json.loads, output.splitlines())
    require(done == {"reason": "build-finished", "success": True}, "build failed")
    proofs = list(map(json.loads, (root / "proofs").read_bytes().splitlines()))
    trace = list(map(json.loads, (root / "trace").read_bytes().splitlines()))
    require(trace == [{"engine": "lust", "entry": "daemon"}] * 2, "wrong compiler trace")
    for name, source, msg, proof in zip(("policy", "client"), (PROVIDER, CLIENT),
                                        (lib, client), proofs, strict=True):
        require(msg["reason"] == "compiler-artifact" and msg["target"]["name"] == name
                and msg["fresh"] is False and msg["profile"]["opt_level"] == "3", "wrong Cargo unit")
        require(proof["schema"] == "lustr-purity-v1" and proof["backend_verified"] is False
                and proof["scope"] == "scalar-ir-total-pure" and proof["mode"] == "build"
                and proof["crate"] == name and proof["root_source_sha256"] == sha(source.encode()),
                "missing typed proof")
    archive, = (Path(p) for p in lib["filenames"] if p.endswith(".rlib"))
    metadata = archive.with_suffix(".rmeta")
    binary = root / "target/release/client"
    require(Path(client["executable"]).samefile(binary), "wrong client")
    a, m, b = map(digest, (archive, metadata, binary))
    require(proofs[0]["artifact_sha256"] == [a, m] and proofs[0]["dependencies"] == []
            and proofs[1]["artifact_sha256"] == [b] and proofs[1]["dependencies"] == [
                {"archive_sha256": a, "metadata_input_sha256": m}], "wrong artifact or proof edge")
    report_path, = (root / "reports").glob("request-*/report.json")
    report = json.loads(report_path.read_bytes())
    require(report["outcome"] == "emitted" and report["context"]["target"] == "x86_64-unknown-linux-gnu"
            and report["source_sha256"] == sha(PROVIDER.encode()) and report["rlib_sha256"] == a
            and report["metadata_sha256"] == m, "wrong library report")
    obj, = report["objects"]
    symbol, member = obj["rust_symbol"], obj["member"]
    require(obj["name"] == "allocate" and re.fullmatch(r"_RNvCs[0-9a-zA-Z]*_6policy8allocate", symbol),
            "wrong Rust symbol")
    members = subprocess.check_output([ar, "t", archive]).decode().splitlines()
    require(sorted(members) == sorted(["lib.rmeta", "lib.rmeta-link", member]), "wrong archive")
    original = root / "provider.o"
    original.write_bytes(subprocess.check_output([ar, "p", archive, member]))
    require(digest(original) == obj["renamed_sha256"], "wrong member bytes")
    code = extract(binary, symbol, readobj, True)
    require(extract(original, symbol, readobj, False) == code, "linker changed function bytes")
    subprocess.run([binary], cwd=root, env=env, check=True)
    require(list(map(digest, (archive, metadata, binary))) == [a, m, b], "changed artifact")
    require(all((root / file).read_bytes() == data.encode() for file, data in FILES.items()),
            "changed fixture")
    require(identities == {name: digest(path) for name, path in tools.items()}, "tool changed")
    return dict(schema="lustr-linked-reservation-v1", tools=identities, cargo_args=args, sources=sources(),
                trace=trace, proofs=proofs, symbol=symbol, member_sha256=digest(original), solver=prove(code, z3),
                claim="For all u64 triples, RAX equals used + reserved if the exact sum fits limit, else used",
                assumptions="System V AMD64 integer arguments, valid return address, immutable text, ELF reader, instruction model and solver",
                full_backend_verified=False, release_qualified=False)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    group = parser.add_mutually_exclusive_group(required=True)
    group.add_argument("--kit", type=Path)
    group.add_argument("--replay", type=Path, help="prove recorded bytes only, without admitting artifacts")
    parser.add_argument("--z3", type=Path, required=True)
    args = parser.parse_args()
    z3 = args.z3.resolve(strict=True)
    if args.replay:
        record = json.loads(args.replay.read_bytes())
        require(record["schema"] == "lustr-linked-reservation-v1" and record["sources"] == sources(),
                "wrong checker or fixture")
        require(record["solver"] == prove(bytes.fromhex(record["solver"]["code"]), z3),
                "solver receipt mismatch")
        print("Rechecked recorded reservation bytes and four negative controls")
    else:
        with tempfile.TemporaryDirectory(prefix="lustr-allocate-", dir="/tmp") as tmp:
            record = build(Path(tmp), args.kit.resolve(strict=True), z3)
        print(json.dumps(record, indent=2, sort_keys=True))


if __name__ == "__main__":
    main()
