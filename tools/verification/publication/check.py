#!/usr/bin/env python3
"""Prove the actual publication decisions and termination witness checker. No solver runs in the compiler."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile

HERE = Path(__file__).resolve().parent
SOURCE = HERE.parents[2] / "crates/lustr-native-core/src/publication_order.rs"
RANKING = HERE.parents[2] / "compiler/native/src/driver/ranking.rs"
NONZERO = RANKING.with_name("nonzero.rs")
PURITY = RANKING.with_name("purity.rs")
BATCH = RANKING.with_name("test_batch.rs")
TOOLCHAIN = "1.100.1"
SPEC = {
    "first": """ensures valid(sidecars, result), position(sidecars, result) == 0,""",
    "advance": """ensures
        match result {
            Decision::Invalid => !valid(sidecars, step),
            Decision::Continue(next) =>
                valid(sidecars, step) && success && valid(sidecars, next) &&
                position(sidecars, next) == position(sidecars, step) + 1,
            Decision::Failed(count) =>
                valid(sidecars, step) && !success && count <= sidecars &&
                count as int == position(sidecars, step),
            Decision::DurabilityUnknown =>
                valid(sidecars, step) && !success && position(sidecars, step) == sidecars as int + 1,
            Decision::Durable =>
                valid(sidecars, step) && success && position(sidecars, step) == sidecars as int + 1,
        },""",
}


def digest(data):
    return hashlib.sha256(data).hexdigest()


def generate(source):
    # Verus receives the implementation verbatim, with a named result and
    # a postcondition inserted into each signature. No body is translated.
    if re.search(r'\b(assume|admit|external_body|axiom|uninterp|unsafe)\b|#!?\[', source):
        raise ValueError("unexpected proof escape or conditional compilation")
    if source.count("fn ") != len(SPEC):
        raise ValueError("publication decision inventory changed")
    for name, ty in (("first", "Step"), ("advance", "Decision")):
        old = f"-> {ty}\n// proof: {name}\n"
        if source.count(old) != 1:
            raise ValueError(f"missing or repeated {name} signature")
        source = source.replace(old, f"-> (result: {ty})\n{SPEC[name]}\n")
    template = (HERE / "order.rs.in").read_text()
    if template.count("/* production */") != 1:
        raise ValueError("proof template changed")
    return template.replace("/* production */", source.replace("//!", "//"))


def ranking_proof(source):
    if re.search(r'\b(assume|admit|external_body|axiom|uninterp|unsafe)\b|#!?\[', source) or source.count("fn ") != 1:
        raise ValueError("unexpected ranking checker inventory")
    annotations = {
        "-> bool\n// proof: validates": """-> (result: bool)
        ensures result ==> (ranks.len() == edges.len() &&
            forall|i:int| 0 <= i < edges.len() ==> valid_row(edges, ranks, i)),""",
        "// proof: vertices": """invariant
            ranks.len() == edges.len(), i <= edges.len(),
            forall|k:int| 0 <= k < i ==> valid_row(edges, ranks, k),
        decreases edges.len() - i,""",
        "// proof: outgoing": """invariant
            ranks.len() == edges.len(), i < edges.len(), outgoing == &edges[i as int],
            j <= outgoing.len(),
            forall|k:int| 0 <= k < i ==> valid_row(edges, ranks, k),
            forall|k:int| 0 <= k < j ==> decreasing(ranks, i as int, #[trigger] outgoing[k]),
        decreases outgoing.len() - j,""",
    }
    return annotate(source, annotations, "ranking")


def countdown_proof(source):
    start = "// proof: countdown start"
    end = "// proof: countdown end"
    if source.count(start) != 1 or source.count(end) != 1:
        raise ValueError("missing countdown checker boundary")
    code = source.split(start)[1].split(end)[0]
    if re.search(r'\b(assume|admit|external_body|axiom|uninterp|unsafe)\b|#!?\[', code) or code.count("fn ") != 1:
        raise ValueError("unexpected countdown checker inventory")
    annotations = {
        "-> bool\n// proof: descends": """-> (result: bool)
        ensures result ==> exists|k:int| single_decrement(changes, counter, k),""",
        "// proof: witness": "assert(single_decrement(changes, counter, first as int));",
        "// proof: prefix": """invariant
            first <= changes.len(), unchanged(changes, 0, first as int),
        decreases changes.len() - first,""",
        "// proof: suffix": """invariant
            first < changes.len(), i <= changes.len(),
            unchanged(changes, 0, first as int),
            changes[first as int] == Change::Sub(destination),
            if destination == counter {
                first + 1 <= i && unchanged(changes, first + 1, i as int)
            } else {
                first + 2 <= i && changes[first + 1] == Change::Copy(destination)
                && unchanged(changes, first + 2, i as int)
            },
        decreases changes.len() - i,""",
    }
    return annotate(code, annotations, "countdown")


def nonzero_proof(source):
    if re.search(r'\b(assume|admit|external_body|axiom|uninterp|unsafe)\b|#!?\[', source) or source.count("fn ") != 4:
        raise ValueError("unexpected nonzero checker inventory")
    annotations = {
        "-> bool\n// proof: ordered_zero": """-> (result: bool)
        ensures result == ({
            let divisor: int = if negative { -1 } else { 0 };
            let lhs: int = if reversed { 0 } else { divisor };
            let rhs: int = if reversed { divisor } else { 0 };
            if less {
                if inclusive { lhs <= rhs } else { lhs < rhs }
            } else {
                if inclusive { lhs >= rhs } else { lhs > rhs }
            }
        }),""",
        "-> usize\n// proof: target": """-> (result: usize)
        ensures result == (if zero { if true_when_zero { yes } else { no } }
                           else { if true_when_zero { no } else { yes } }),""",
        "-> bool\n// proof: covers": """-> (result: bool)
        ensures result ==> (zero_seen.len() == other_seen.len() &&
            separated(zero_edges, zero_seen, sites) && separated(other_edges, other_seen, sites)),""",
        "-> bool\n// proof: separates": """-> (result: bool)
        ensures result ==> separated(edges, possible, sites),""",
        "// proof: closure": """invariant
            possible.len() > 0, possible[0], i <= edges.len(),
            forall|k:int| 0 <= k < i ==> closed(possible, edges[k]),
        decreases edges.len() - i,""",
        "// proof: sites": """invariant
            possible.len() > 0, possible[0], j <= sites.len(),
            forall|k:int| 0 <= k < edges.len() ==> closed(possible, edges[k]),
            forall|k:int| 0 <= k < j ==> #[trigger] sites[k] < possible.len() && !possible[sites[k] as int],
        decreases sites.len() - j,""",
    }
    return annotate(source, annotations, "nonzero")


def batch_proof(source):
    if re.search(r'\b(assume|admit|external_body|axiom|uninterp|unsafe)\b|#!?\[', source) or source.count("fn ") != 2:
        raise ValueError("unexpected batch inventory")
    annotations = {
        "-> (Vec<T>, usize)\n// proof: batch": """-> (result: (Vec<T>, usize))
    requires
        bytes <= cap,
        (pending.len() == 0) == (bytes == 0),
        size > 0,
        group.len() > 0,
    ensures
        result.1 <= cap,
        (result.0.len() == 0) == (result.1 == 0),
        if size >= cap {
            result.0.len() == 0 &&
            final(batches)@ == if pending.len() > 0 {
                old(batches)@.push(pending).push(group)
            } else {
                old(batches)@.push(group)
            }
        } else if bytes + size > cap {
            final(batches)@ == old(batches)@.push(pending) &&
            result.0@ == group@ && result.1 == size
        } else {
            final(batches)@ == old(batches)@ &&
            result.0@ == pending@ + group@ && result.1 == bytes + size
        },""",
        "-> Vec<Vec<T>>\n// proof: finish": """-> (result: Vec<Vec<T>>)
    ensures result@ == if pending.len() == 0 { batches@ } else { batches@.push(pending) },""",
    }
    return annotate(source, annotations, "batch")


def annotate(source, annotations, name):
    for marker, spec in annotations.items():
        if source.count(marker) != 1:
            raise ValueError(name + " checker proof marker changed")
        source = source.replace(marker, spec)
    template = (HERE / f"{name}.rs.in").read_text()
    if template.count("/* production */") != 1:
        raise ValueError(name + " template changed")
    return template.replace("/* production */", source.replace("//!", "//"))


def prove(root, output):
    pins = (HERE / "checker.sha256").read_text()
    for line in pins.splitlines():
        expected, name = line.split()
        if digest((root / name).read_bytes()) != expected:
            raise ValueError("unrecognized checker component " + name)
    source = SOURCE.read_text()
    ranking = RANKING.read_text()
    nonzero = NONZERO.read_text()
    purity = PURITY.read_text()
    batch = BATCH.read_text()
    proof = (generate(source) + ranking_proof(ranking) + nonzero_proof(nonzero)
             + countdown_proof(purity) + batch_proof(batch))
    append = "pending.append(&mut group);"
    if proof.count(append) != 1 or proof.count("if size >= cap {\n        batches.push(group);") != 1:
        raise ValueError("batch controls missing")
    reversed_group = proof.replace(append, "group.append(&mut pending); pending = group;")
    merged_limit = proof.replace("if size >= cap {\n        batches.push(group);",
                                 "if size > cap {\n        batches.push(group);")
    if proof.count("src == destination") != 1:
        raise ValueError("countdown temporary control missing")
    wrong_temp = proof.replace("src == destination", "src != destination")
    suffix = "if !matches!(changes[i], Change::Keep)"
    if proof.count(suffix) != 1:
        raise ValueError("countdown suffix control missing")
    extra_write = proof.replace(suffix, "if false")
    if proof.count("if possible[from] && !possible[to]") != 1:
        raise ValueError("separation control missing")
    open_cut = proof.replace("if possible[from] && !possible[to]", "if false")
    if proof.count("ranks[i] <= ranks[to]") != 1:
        raise ValueError("ranking control missing")
    weak = proof.replace("ranks[i] <= ranks[to]", "ranks[i] < ranks[to]")
    omitted = "&& separates(other_edges, other_seen, sites)"
    if proof.count(omitted) != 1:
        raise ValueError("input coverage control missing")
    one_sided = proof.replace(omitted, "")
    if proof.count("less != reversed") != 1:
        raise ValueError("ordered comparison control missing")
    wrong_order = proof.replace("less != reversed", "less == reversed")
    reversed_test = proof.replace("if zero == true_when_zero", "if zero != true_when_zero")
    fault = "if success { Decision::Durable } else { Decision::DurabilityUnknown }"
    if proof.count(fault) != 1:
        raise ValueError("missing durability control")
    faulty = proof.replace(fault, "Decision::Durable")
    env = {key: os.environ[key] for key in ("PATH", "HOME", "RUSTUP_HOME", "CARGO_HOME") if key in os.environ}
    env.update(RUSTUP_TOOLCHAIN=TOOLCHAIN, VERUS_Z3_PATH=str(root / "z3"))
    with tempfile.TemporaryDirectory(prefix="publication-proof-") as tmp:
        for name, text, expected, phrase in [
            ("order", proof, 0, "22 verified, 0 errors"),
            ("reversed_group", reversed_group, 1, "postcondition not satisfied"),
            ("merged_limit", merged_limit, 1, "postcondition not satisfied"),
            ("extra_write", extra_write, 1, "invariant not satisfied"),
            ("wrong_temp", wrong_temp, 1, "invariant not satisfied"),
            ("wrong_order", wrong_order, 1, "postcondition not satisfied"),
            ("one_sided", one_sided, 1, "postcondition not satisfied"),
            ("reversed_test", reversed_test, 1, "postcondition not satisfied"),
            ("open_cut", open_cut, 1, "invariant not satisfied"),
            ("equal_ranks", weak, 1, "invariant not satisfied"),
            ("false_success", faulty, 1, "postcondition not satisfied"),
        ]:
            path = Path(tmp) / (name + ".rs")
            path.write_text(text)
            result = subprocess.run([root / "verus", "--crate-type", "lib", path.name],
                                    env=env, cwd=tmp, text=True, capture_output=True, timeout=180)
            messages = result.stdout + result.stderr
            if result.returncode != expected or phrase not in messages:
                raise RuntimeError(messages)
    record = dict(schema="lustr-publication-proof-v1", source_sha256=digest(source.encode()),
                  proof_sha256=digest(proof.encode()), checker_manifest_sha256=digest(pins.encode()),
                  toolchain=TOOLCHAIN, verified=["first", "advance", "validates", "path_bound", "separates", "no_zero_path",
                                                  "target", "ordered_zero", "covers", "no_failure_path", "descends",
                                                  "keeps_value", "countdown_descent", "contracted_path_bound",
                                                  "test_batch::push", "test_batch::finish"],
                  batch_source_sha256=digest(batch.encode()), reversed_group_rejected=True,
                  merged_limit_rejected=True, full_backend_verified=False,
                  false_success_rejected=True, wrong_temp_rejected=True, extra_write_rejected=True,
                  purity_source_sha256=digest(purity.encode()),
                  one_sided_rejected=True, reversed_test_rejected=True, wrong_order_rejected=True,
                  nonzero_source_sha256=digest(nonzero.encode()), open_cut_rejected=True,
                  rank_source_sha256=digest(ranking.encode()), equal_ranks_rejected=True,
                  filesystem_verified=False, full_compiler_verified=False)
    text = json.dumps(record, indent=2, sort_keys=True)
    if output:
        with output.open("x") as stream:
            print(text, file=stream)
    print(text)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--verus-root", required=True, type=Path)
    parser.add_argument("--output", type=Path)
    args = parser.parse_args()
    prove(args.verus_root.resolve(strict=True), args.output)
