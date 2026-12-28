#!/usr/bin/env python3
"""Prove a guarded capacity predicate on the linked x86-64 function bytes."""
import argparse
import hashlib
import json
from pathlib import Path
import re
import shutil
import subprocess
import tempfile

PROVIDER = """#![no_std]
pub const fn fits(limit: u64, used: u64, reserved: u64) -> bool {
    used <= limit && reserved <= limit - used && reserved <= limit.div_ceil(2)
}
"""
CLIENT = "fn main() { let _result = policy::fits(9, 4, 5); }\n"
MANIFEST = '[package]\nname="client"\nversion="0.1.0"\nedition="2024"\n'
FILES = {
    "policy/src/lib.rs": PROVIDER,
    "src/main.rs": CLIENT,
    "policy/Cargo.toml": MANIFEST.replace("client", "policy"),
    "Cargo.toml": MANIFEST + """[workspace]
[dependencies]
policy={path="policy"}
[profile.release]
panic="abort"
strip="none"
""",
    "Cargo.lock": """version = 4

[[package]]
name = "client"
version = "0.1.0"
dependencies = ["policy"]

[[package]]
name = "policy"
version = "0.1.0"
""",
}


def require(ok, reason):
    if not ok:
        raise ValueError(reason)


def sha(data):
    return hashlib.sha256(data).hexdigest()


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def formula(code):
    """Decode a register-only leaf. Reject all unmodelled instructions."""
    require(1 < len(code) <= 128 and code[-1] == 0xC3, "missing final ret or invalid length")
    # System V scalar arguments in RDI, RSI, RDX. Only caller-saved
    # registers may be written. Initial scratch values are unconstrained.
    regs = {7: "limit", 6: "used", 2: "reserved", 1: "rcx", 0: "rax"}
    lines = ["(set-logic QF_BV)"]
    lines += [f"(declare-const {r} (_ BitVec 64))" for r in regs.values()]
    carry = zero = None
    offset = 0
    while offset < len(code) - 1:
        op = code[offset:offset + 2]
        wide = op[0] == 0x48
        size = 3 if wide or op[0] == 0x0F else 2
        require(offset + size < len(code), "truncated instruction")
        modrm = code[offset + size - 1]
        src, dst = (modrm >> 3) & 7, modrm & 7
        require(modrm >= 0xC0 and dst in regs, "memory or unsupported register")
        a = regs[dst]
        value = None
        if wide and op[1] in (0x89, 0x29, 0x39) and src in regs:
            b = regs[src]
            if op[1] == 0x89:  # mov
                value = b
            else:  # sub and cmp have identical unsigned flags
                carry, zero = f"(bvult {a} {b})", f"(= {a} {b})"
                if op[1] == 0x29:
                    value = f"(bvsub {a} {b})"
        elif op == b"\x48\xd1" and src == 5:  # shr by one
            value = f"(bvlshr {a} (_ bv1 64))"
            carry, zero = f"(= ((_ extract 0 0) {a}) #b1)", f"(= {value} (_ bv0 64))"
        elif not wide and dst < 4:
            if op[0] == 0x0F and src == 0 and op[1] in (0x92, 0x93, 0x96, 0x97):
                require(carry is not None, "uninitialized condition flags")
                # setb, setae, setbe, seta respectively
                le = f"(or {carry} {zero})"
                condition = {0x92: carry, 0x93: f"(not {carry})", 0x96: le, 0x97: f"(not {le})"}[op[1]]
                low = f"(ite {condition} #x01 #x00)"
            elif op[0] == 0x20 and src < 4 and src in regs:
                low = f"(bvand ((_ extract 7 0) {a}) ((_ extract 7 0) {regs[src]}))"
                carry, zero = "false", f"(= {low} #x00)"
            else:
                raise ValueError(f"unsupported byte instruction at {offset}")
            value = f"(concat ((_ extract 63 8) {a}) {low})"
        else:
            raise ValueError(f"unsupported instruction at {offset}")
        if value is not None:
            regs[dst] = f"r{offset}"
            lines.append(f"(define-fun r{offset} () (_ BitVec 64) {value})")
        offset += size
    # Unsigned sums of two u64s and limit + 1 are exact in 65 bits.
    for name in ("limit", "used", "reserved"):
        lines.append(f"(define-fun {name}65 () (_ BitVec 65) ((_ zero_extend 1) {name}))")
    lines += [
        "(define-fun expected () Bool (and (bvule (bvadd used65 reserved65) limit65)",
        "    (bvule (bvadd reserved65 reserved65) (bvadd limit65 (_ bv1 65)))))",
        f"(assert (distinct ((_ extract 7 0) {regs[0]}) (ite expected #x01 #x00)))",
        "(check-sat)",
    ]
    return ("\n".join(lines) + "\n").encode()


def prove(code, z3):
    def solve(data):
        result = subprocess.run([z3, "-in", "-smt2"], input=formula(data), check=True,
                                stdout=subprocess.PIPE, timeout=180)
        return result.stdout.strip()

    require(solve(code) == b"unsat", "capacity counterexample or unknown")
    changes = {}
    for name, before, after in [
        ("reversed-borrow", "0f93c1", "0f92c1"),
        ("wrong-remaining", "4829f0", "4829d0"),
        ("inverted-half", "0f96c2", "0f97c2"),
    ]:
        old = bytes.fromhex(before)
        require(code.count(old) == 1, "unexpected control location")
        mutant = code.replace(old, bytes.fromhex(after))
        require(solve(mutant) == b"sat", f"missing counterexample for {name}")
        changes[name] = "sat"
    return {"code": code.hex(), "query_sha256": sha(formula(code)), "counterexample": "unsat",
            "mutations": changes, "z3_sha256": digest(z3)}


def extract(path, symbol, readobj, linked):
    """Take raw bytes from the ELF file, using the symbol's complete size."""
    output = subprocess.check_output([readobj, "--elf-output-style=JSON", "--file-headers",
                                      "--sections", "--symbols", "--program-headers", path])
    obj, = json.loads(output)
    require(obj["FileSummary"]["Format"] == "elf64-x86-64", "unexpected architecture")
    sym, = (s["Symbol"] for s in obj["Symbols"] if s["Symbol"]["Name"]["Name"] == symbol)
    require(sym["Type"]["Name"] == "Function" and sym["Binding"]["Name"] == "Global",
            "expected a global function")
    text, = (s["Section"] for s in obj["Sections"] if s["Section"]["Name"]["Name"] == ".text")
    start, size = sym["Value"], sym["Size"]
    delta = start - text["Address"]
    require(sym["Section"]["Value"] == text["Index"] and text["Flags"]["Value"] == 6
            and 0 <= delta < delta + size <= text["Size"], "function outside executable text")
    pos = text["Offset"] + delta
    if linked:
        seg, = (s["ProgramHeader"] for s in obj["ProgramHeaders"]
                if s["ProgramHeader"]["Type"]["Name"] == "PT_LOAD"
                and s["ProgramHeader"]["VirtualAddress"] <= start
                < s["ProgramHeader"]["VirtualAddress"] + s["ProgramHeader"]["MemSize"])
        require(seg["Flags"]["Value"] == 5 and start - seg["VirtualAddress"] == pos - seg["Offset"]
                and pos + size <= seg["Offset"] + seg["FileSize"], "wrong load mapping")
    code = path.read_bytes()[pos:pos + size]
    require(len(code) == size, "truncated text")
    return code


def build(root, kit, z3):
    receipt = json.loads((kit / "lib/lustr-build.json").read_bytes())
    require(receipt["rust_driver"] is False and (kit / "bin/rustc").samefile(kit / "bin/lustr"),
            "a driver-free Lustr package is required")
    for name, expected in receipt["sha256"].items():
        require(digest(kit / name) == expected, "installed compiler digest mismatch")
    for file, contents in FILES.items():
        path = root / file
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(contents.encode())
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
    output = subprocess.check_output([kit / "bin/cargo", *args], cwd=root, env=env)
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
    require(obj["name"] == "fits" and re.fullmatch(r"_RNvCs[0-9a-zA-Z]*_6policy4fits", symbol),
            "wrong Rust symbol")
    ar = kit / "lib/rustlib/x86_64-unknown-linux-gnu/bin/llvm-ar"
    readobj = Path(shutil.which("llvm-readobj", path=env["PATH"]) or "")
    require(readobj.is_file(), "missing llvm-readobj")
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
    return {
        "schema": "lustr-linked-partition-v1", "package": receipt, "cargo_args": args,
        "fixture_sha256": {name: sha(body.encode()) for name, body in FILES.items()},
        "checker_sha256": digest(Path(__file__)), "readobj_sha256": digest(readobj),
        "ar_sha256": digest(ar), "trace": trace, "proofs": proofs, "symbol": symbol,
        "member_sha256": digest(original), "solver": prove(code, z3),
        "claim": "For all u64 triples, AL equals (used + reserved <= limit && 2 * reserved <= limit + 1) in mathematical integers",
        "assumptions": "System V AMD64 integer arguments, valid return address, immutable text, ELF reader, instruction model and solver",
        "full_backend_verified": False,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    group = parser.add_mutually_exclusive_group(required=True)
    group.add_argument("--kit", type=Path)
    group.add_argument("--replay", type=Path, help="check recorded bytes without rebuilding the artifacts")
    parser.add_argument("--z3", type=Path, required=True, help="path to the Z3 executable")
    args = parser.parse_args()
    z3 = args.z3.resolve(strict=True)
    if args.replay:
        record = json.loads(args.replay.read_bytes())
        require(record["schema"] == "lustr-linked-partition-v1"
                and record["checker_sha256"] == digest(Path(__file__))
                and record["fixture_sha256"] == {name: sha(body.encode()) for name, body in FILES.items()},
                "wrong checker or fixture")
        result = prove(bytes.fromhex(record["solver"]["code"]), z3)
        require(result == record["solver"], "solver receipt mismatch")
        print("Rechecked recorded function bytes and three negative controls")
    else:
        with tempfile.TemporaryDirectory(prefix="lustr-fits-", dir="/tmp") as tmp:
            record = build(Path(tmp), args.kit.resolve(strict=True), z3)
        print(json.dumps(record, indent=2, sort_keys=True))


if __name__ == "__main__":
    main()
