#!/usr/bin/env python3
"""Check the published two-crate history against its recorded artifacts.

This checks consistency within a trusted snapshot. It cannot authenticate
the files, reconstruct the compiled program or replace a proof checker.
"""
from copy import deepcopy
import gzip
import json
from pathlib import Path
import re

HERE = Path(__file__).resolve().parent
REV = "a09ee0d4"
OPERATIONS = ("check", "build")
TYPE_ERRORS = {"argument-type", "provider-type"}
BAD_PROVIDERS = {"ledger-overdraft", "partition-reversed", "partition-other"}
PROOF_ERRORS = BAD_PROVIDERS | {
    "print", "division", "guard-inverted", "countdown-stalled", "stride-overshoot",
    "stride-weakened", "branch-stall", "branch-bypass", "branch-overshoot",
    "ascending-overflow", "ascending-weakened", "ascending-reverse", "ascending-stall",
    "debit-reversed", "debit-bypass",
}


def require(condition, message):
    if not condition:
        raise ValueError(message)


def digest(value):
    return isinstance(value, str) and re.fullmatch("[0-9a-f]{64}", value) is not None


def check_proof(proof, op, crate, source, dependencies):
    require(proof["schema"] == "lustr-purity-v1" and proof["scope"] == "scalar-ir-total-pure"
            and proof["backend_verified"] is False, "unrecognized proof scope")
    require(proof["mode"] == op and proof["crate"] == crate, "wrong proof owner")
    require(digest(source) and proof["root_source_sha256"] == source, "wrong source")
    require(proof["dependencies"] == dependencies, "wrong provider edge")
    artifacts = proof["artifact_sha256"]
    size = 2 if op == "build" and crate == "policy" else 1
    require(isinstance(artifacts, list) and len(artifacts) == size and all(map(digest, artifacts)),
            "invalid output identities")
    return artifacts


def edge(op, artifacts):
    return [{"archive_sha256": artifacts[0] if op == "build" else None,
             "metadata_input_sha256": artifacts[-1]}]


def replay(rows):
    sdk = [r for r in rows if r["lane"] == "sdk"]
    native = [r for r in rows if r["lane"] == "native"]
    require(len(rows) == 164 and len(sdk) == len(native) == 82, "incomplete history")
    stages = [r["stage"] for r in sdk[::2]]
    require(len(set(stages)) == 41 and stages[:2] == ["prime", "noop"]
            and stages[-4:] == ["partition", "partition-reversed", "partition-other", "partition-repair"],
            "wrong edit history")
    previous = None
    providers = {}
    binary = None
    proofs = 0
    for i, (reference, row) in enumerate(zip(sdk, native)):
        op = OPERATIONS[i % 2]
        stage = stages[i // 2]
        sources = row["provider_sha256"], row["consumer_sha256"]
        require(all(map(digest, sources)), "missing source digest")
        for record in (reference, row):
            require((record["operation"], record["stage"]) == (op, stage)
                    and (record["provider_sha256"], record["consumer_sha256"]) == sources,
                    "different sources or request order")
        if op == "check":
            changed = previous is None or previous[0] != sources[0]
            if stage in BAD_PROVIDERS or stage in ("ledger-repair", "partition-repair"):
                require(changed and sources[1] == previous[1], "expected a provider-only edit")
            previous = sources
        else:
            require(sources == previous, "changed inputs between check and build")
        require(reference["status"] == (101 if stage in TYPE_ERRORS else 0)
                and not reference["proofs"], "unexpected SDK result")
        rejected = stage in TYPE_ERRORS or stage in PROOF_ERRORS
        require(row["status"] == (101 if rejected else 0), "unexpected compiler status")
        require(row.get("verification_error", False) is (stage in PROOF_ERRORS), "wrong rejection")
        expected = ["policy"] if changed and stage not in BAD_PROVIDERS else []
        if not rejected and stage != "noop":
            expected.append("client")
        require(row["built"] == expected and [p["crate"] for p in row["proofs"]] == expected,
                "unexpected proof or artifact")
        engines = ["lust"] * len(expected) + (["lust-failed"] if rejected else [])
        require([item["engine"] for item in row["entries"]] == engines, "unexpected compiler")
        for proof in row["proofs"]:
            proofs += 1
            if proof["crate"] == "policy":
                outputs = check_proof(proof, op, "policy", sources[0], [])
                providers[op] = sources[0], outputs
            else:
                require(op in providers and providers[op][0] == sources[0], "stale provider")
                outputs = check_proof(proof, op, "client", sources[1], edge(op, providers[op][1]))
                if op == "build":
                    binary = outputs[0]
        require(binary == row["binary_sha256"], "binary changed without a matching build proof")
    require(proofs == 54 and sum(r["status"] == 101 for r in native) == 40, "wrong proof totals")


def main():
    with gzip.open(HERE / f"cargo-{REV}.jsonl.gz", "rt") as f:
        rows = [json.loads(line) for line in f]
    replay(rows)
    # Keep valid-looking digest lengths while breaking the recorded linkage.
    for field in ("archive_sha256", "metadata_input_sha256", "binary_sha256", "root_source_sha256"):
        altered = deepcopy(rows)
        repair = next(r for r in altered if r["lane"] == "native"
                      and r["stage"] == "partition-repair" and r["operation"] == "build")
        client = repair["proofs"][-1]
        owner = (repair if field == "binary_sha256" else client if field == "root_source_sha256"
                 else client["dependencies"][0])
        owner[field] = ("1" if owner[field][0] == "0" else "0") + owner[field][1:]
        try:
            replay(altered)
        except ValueError:
            continue
        raise ValueError(f"accepted altered {field}")
    print("164 requests, 54 proof records and 4 negative controls checked")


if __name__ == "__main__":
    main()
