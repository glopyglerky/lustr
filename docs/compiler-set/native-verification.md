# Native verification

The first opt-in contract is `--lustr-verify=pure`. On Linux x86-64 the
retained compiler checks the typed, borrow-checked bodies before it emits a
Cargo unit. It admits a finite set of scalar operations, requires a
termination argument and rejects effects it cannot justify. The public
compiler refuses to retry a verification request through the Rust driver.
Use a package built with `--native-only` to remove that driver entirely.

## Run it

Use a trusted Cargo project with a lockfile. Set `bin` to the native-only
package's binary directory. Start with a new target directory so that every
provider is proved in this worker. Keep that directory for later edits.

```sh
export PATH="$bin:$PATH" RUSTC="$bin/rustc" LUSTR_DENY_RUST_DRIVER=1
export CARGO_TARGET_DIR="$(mktemp -d)"
export LUSTR_PROOF_PATH="$CARGO_TARGET_DIR/proofs.jsonl"
export CARGO_ENCODED_RUSTFLAGS=--lustr-verify=pure
"$bin/cargo" check --workspace --frozen
"$bin/cargo" build --workspace --frozen
```

For project-wide evidence, use the [blueFe workspace runner](https://github.com/glopyglerky/blueFe/blob/main/docs/bluefe/verified-workspaces.md).
It checks that every selected target produced evidence in both phases,
checks the source and output hashes, and joins each dependency to an earlier
proved artifact. It follows ordinary dependencies outside the workspace,
rejects ambiguous or duplicate evidence, and checks the same target roots,
package manifests and lockfile across both phases. The runner also checks
the files and expansion dependencies from compiler dep-info, tracked
environment reads and target features. A change to a child module can
invalidate the report without touching the crate root. Use a stable,
trusted checkout. No Rust SDK comparison is needed to use the command.

An accepted example uses a guard to rule out division by zero.

```rust
fn ratio(x: u32) -> u32 {
    if x == 0 { 0 } else { 84 / x }
}

fn main() {
    let _value = ratio(4);
}
```

Removing the guard or reversing the comparison fails at compile time,
even though this particular caller passes four. Validation covers all inputs
of each function. This contract does not say that four was the intended
input or that the quotient meets a product requirement.

## What the compiler checks

* **Types and effects.** The [effect pass](../../compiler/native/src/driver/purity.rs)
  reads native IR after normal semantic checking. It accepts local primitive
  values, comparisons, bitwise operations, selected wrapping integer methods,
  branches, returns and verified calls. Printing, unproved panic paths,
  unknown operations, unsupported ownership and drop obligations stop
  certification.
  Unwind cleanup can be skipped only for an operation whose totality is
  discharged. Every normally reachable successor must be represented.
* **Arithmetic.** Division and remainder require a positive representable
  constant or an unchanged parameter. The compiler tests reachability with
  that parameter set to zero. For signed operations it also checks a separate
  case with the divisor set to negative one. Both operations can panic on
  the minimum signed integer and negative one, even with overflow checks
  disabled. An unsigned nonzero guard suffices. A signed positive guard
  suffices, while a signed nonzero guard alone fails. The analysis does
  not yet infer a narrower range for the numerator.
  For each exceptional input, the checker evaluates direct comparisons
  against zero in either operand order. An unknown condition admits both
  successors. The reachable set must contain the entry, be closed under
  those edges and exclude every division or remainder site for that input.
* **Assertions.** For each failure site the checker looks for an unchanged
  boolean or integer argument. Both cases for that same argument, false
  and true or zero and nonzero, must exclude the site. Two separate
  assertions may use different arguments. On a short-circuit path the
  checker can track the boolean tested on the incoming edge. A second
  incoming edge that disagrees discards the fact and reopens the block.
  The proof therefore covers the guard in the following example even
  for callers that pass false. Replacing `assert!(allowed)` with
  `assert!(!allowed)` makes the proof fail.

  ```rust
  fn dispatch(allowed: bool, ready: bool) {
      if allowed && ready {
          assert!(allowed);
      }
  }
  ```

  This does not infer an authorization policy. An assertion can state
  part of that policy, and a stronger property can require facts outside
  this proof language. A rejection may indicate insufficient proof.
* **Termination.** The compiler checks a strict ranking on the call graph
  and on the normal control-flow graph after accounting for proved loops.
  A direct test against zero can guard an unsigned countdown. The body
  must have one entry and a straight-line path back to the header, with
  exactly one decrement by one, no other write to the counter and no
  unproved effect. The remaining edges must still admit a strict ranking.
  Recursion, arbitrary cycles and general loop invariants remain open.

  ```rust
  fn sum(mut n: u8) -> u8 {
      let mut total = 0u8;
      while n > 0 {
          total = total.wrapping_add(n);
          n -= 1;
      }
      total
  }
  ```

  Replacing the decrement with `n = n.wrapping_sub(0)` fails verification
  even if the program calls only `sum(0)`. This argument proves termination
  and the stated purity conditions. It leaves the intended sum unspecified.
* **Imports and edits.** A successful provider authorizes its exact metadata
  and, for linking, the corresponding archive in that compiler process.
  An embedded metadata input binds to the full archive. An ordinary
  compilation cannot issue this authority. Failed requests cannot publish a
  verified result. The session separates verified work from ordinary work
  and reuses body facts only through the checked generation and source
  slots. The final call graph is checked again. A missing proof after
  eviction or worker restart requires a fresh target and a rebuild.
* **Publication.** A private non-cloneable prepared batch owns the directory
  handle. The compiler checks staging paths, syncs complete files and
  consumes the batch once. Sidecars precede the primary output. A failure
  reports whether any files changed. A failed directory sync reports unknown
  durability. A multi-file replacement can be partial. The protocol assumes
  ownership of the output directories and ordinary filesystem semantics.

The optional JSON lines record the root source hash, actual dependency inputs,
artifact hashes, covered function and block counts, and fresh body work.
Cargo may dispatch no compiler on a no-op. The log then receives no new proof.
These records are audit output. The compiler never reads them to authorize
an import. Keep logs separate from inputs and outputs. They are unsigned.
Root source hashes do not describe an entire repository or all macro inputs.

## Verified arithmetic across crates

A verified library can export guarded integer division and remainder.

```rust
#![no_std]

pub fn share(n: u16) -> u16 {
    if n == 0 { 0 } else { 12345 / n }
}

pub fn ratio(a: i8, d: i8) -> i8 {
    if d > 0 { a / d } else { 0 }
}
```

The [installed Cargo test](../../tests/compiler_contract.rs) links a separate
Rust caller against the native archive. It compares both signed operations
for all 65,536 pairs of 8-bit inputs and both unsigned operations for all
65,536 divisors of a fixed 16-bit numerator. These 262,144 comparisons cover
the four test functions. Weakened signed guards must fail at compile time
and leave the previous executable and proof log unchanged.

The compiler discards the previous program's witness on preparation. Only
a successful check of all current bodies, effects and local calls can
produce a new witness. Metadata completion and LLVM instruction selection
consult it before accepting these divisions. For an unsigned division
by zero, emitting an unguarded LLVM `udiv` would introduce undefined
behavior. A caller does not get to assume that the provider checked its
inputs. The caller must have the matching provider in the same worker.

For linked imports using 8-bit or 16-bit integers, use the default Linux
x86-64 Cargo development profile with full debug information. This path
can emit the Rust LLVM call signature directly. C extension attributes
differ on these types. A request that requires the C adapter cannot
reuse approval from the LLVM path. Metadata-only checking also handles
128-bit integer signatures. Linked 128-bit calls remain unsupported.

## Installed controls

The [43efa54a development build](evidence/native-verification-20261227/workspace-43efa54a-dev.json)
passed the [two-crate comparisons](evidence/native-verification-20261227/cargo-43efa54a-dev.jsonl.gz),
a [guarded unsigned arithmetic chain](evidence/native-verification-20261227/guarded-library-43efa54a-dev.json)
and the [four-function ABI check](evidence/native-verification-20261227/abi-43efa54a-dev.json).
These reports predate signed division and blueFe's expanded source inventory.
The public library campaign passed its process trace and checked 4,194,432
runtime results across 16 original consumers. Its scope excludes general
Rust programs. The strict async probe failed with `L0405`.

The [development package and workspace report](evidence/native-verification-20261227/workspace-e8e3adfd.json)
records a three-crate build at `e8e3adfd`. A library accepted a boolean
and a character, a second library passed the decision on, and an executable
used that result to guard a call to a quota function. Both check and build
produced a chain of three records. Inverting the divisor guard failed the
proof. Changing the boolean to a byte failed type checking. Neither edit
produced a workspace report.

The [48 Cargo records](evidence/native-verification-20261227/cargo-e8e3adfd.jsonl.gz)
cover the paired SDK and Lustr runs in blueFe. Each lane ran 12 checks and
12 builds. The SDK is an independent comparator. Only the native lane has
a verification contract. The raw JSON lines omit process IDs. The workspace
report carries their uncompressed SHA-256 digest. Cargo no-ops did no
compiler work. Provider type changes invalidated consumers. Rejected edits
preserved the previous binary and repairs were compiled and executed.

## Machine-checked arguments

The [proof harness](../../tools/verification/publication/check.py) inserts
specifications and loop invariants into the production decision functions
without translating their executable bodies. Run it with the pinned Verus
Linux x86-64 distribution `0.2026.12.20.7c69201` and Rust `1.100.1`.
The [workflow](../../.github/workflows/compiler-set.yml) checks the downloaded
archive and the harness checks the installed component digests.

```sh
python3 tools/verification/publication/check.py --verus-root "$VERUS_ROOT"
rustc --edition 2024 --test crates/lustr-native-core/src/unit_publication.rs -o "$WORK/publication"
"$WORK/publication"
python3 -B tools/verification/abi/verify.py --kit "$PACKAGE/toolchain"
```

The [decision record](evidence/native-verification-20261227/decisions.json)
covers the publication transitions, the rank validator and a path-length
bound, branch selection, signed comparisons against zero in either order,
reachability under an exceptional input hypothesis, and
exclusion of failure paths under both input conditions. Removing the
closure check, allowing equal ranks, reversing the branch, swapping the
ordered comparison, skipping the second input condition or reporting success after a failed sync each
broke the proof. The countdown proof checks the exact update validator,
strict numeric descent and a combined rank for the remaining graph and
the unsigned counter. Substituting a different temporary or skipping
suffix validation breaks that proof. These results assume correct
extraction of the IR path, positive guard and corresponding transitions.
Filesystem controls inject every rename and sync failure for batches with
zero through two sidecars. Verus and Z3 run during qualification. Ordinary
compiler requests execute the verified Rust decision code directly.

The [separate ABI check](../../tools/verification/abi/README.md) rebuilt
the LLVM emitted by the actual compiler, matched the native objects and
compared four functions with independent specifications across all boolean
and Unicode scalar inputs. The [optimized package record](evidence/native-verification-20261227/abi-89b53c52.json)
contains 2,224,128 input pairs per function. Changing one argument produced a
counterexample. This exhaustive result is specific to those four functions.

The proofs assume faithful graph extraction, checked IR semantics and the
meaning of the selected comparisons. They do not prove the parser, resolver,
type and borrow checkers, macro system, imported code identity machinery,
optimizer, linker, filesystem, runtime, solver or hardware. They do not
certify arbitrary Rust programs, deployed systems or external services.

## Design references

[Rattle's verification architecture](https://github.com/anthropics/rattle/blob/main/rattle/README.md)
motivated separating program obligations from assurance about lowering.
[Blood](https://github.com/anomalyco/blood) provides another example of
reasoning over finite states and dependency-local work. Here the reusable
unit is the checked body and the cross-crate evidence binds to actual bytes.
[Alchemy's typed outputs](https://alchemy.run/infrastructure-as-code/outputs/)
illustrate why a dependency must be preserved as a value flows between
components. [Jev](https://docs.typesafe.ai/introduction) illustrates the
distinction between choosing an action and authorizing it. Here a proposed
witness has to pass the compiler's deterministic checks. No model or
external proof service runs on the compilation path.

## Performance

All speed ratios use total reference time divided by total candidate time
over matched requests. Compare within one run. Load varied substantially
on the shared Linux x86-64 builder. Warm edits do not establish cold build
speed, coverage or aggregate project speed.

To measure verification separately, run the paired diagnostic in a
new output location. It alternates ordinary and verified Cargo requests
with independent warm workers, includes proof recording, and requires a
single rechecked body on each edit. The test program is silent. It checks
the compiler route, proof inventory, source, binary identity and exit status.

```sh
python3 -B tools/verification/bench.py --package "$PACKAGE/toolchain" \
  --output "$WORK/verification.jsonl" --helpers 128 --rounds 24
```

Add `--sdk "$SDK"` and change the rounds to 48 to run an independent Rust baseline
alongside verified and ordinary Lustr. Use a fresh output path. The
[benchmark](../../tools/verification/bench.py) requires the same Cargo
binary, a distinct reference compiler, separate targets, all six orders
and one newly compiled artifact per request. It runs each built program
outside the timer. With three compilers or modes, Cargo emits JSON in all
three so the harness can reject cache hits. The prime requests stay in
the evidence and are excluded from timing summaries. Rust does not run
the purity contract. Its body counters are unknown. For verification
cost, `verified_over_ordinary` divides verified time by ordinary Lustr
time, so a value above one means extra work.

The [driver-free build at 89b53c52](evidence/retained-cargo-20261226/optimized-89b53c52.json)
predates the purity contract. The [direct run](evidence/retained-cargo-20261226/direct-89b53c52.jsonl.gz)
rotated the three compiler orders across 144 edits and 144 unchanged requests
per operation. Intervals resample 24 blocks of six orders, 20,000 times.
The [Cargo run](evidence/retained-cargo-20261226/commands-89b53c52.jsonl.gz)
includes 24 edits per operation, initial, unchanged, invalid and repaired
inputs. Use the [reproduction commands](retained-cargo-20261226.md#reproduction)
and [direct benchmark](evidence/retained-cargo-20261226/direct.py). The independent
library pairing at that revision failed because a disabled module caused
99 excess shipped functions to enter the metadata inventory. The subsequent
resolver change uses the actual cfg decisions on original module ranges.

In a separate private multi-file Cargo trial, 24 paired edits per operation
at `89b53c52` gave median checks of 54.40 ms for Lustr and 90.47 ms for the SDK.
Build medians were 242.11 ms and 213.52 ms respectively. Ratios by total
time were 1.61× for checks and 0.94× for builds. Overlapping eligible linker
startup improved total build time by a factor of 1.08× against the same
binary with overlap disabled. The trial kept source, outputs and traces
private. Its result cannot be independently replayed from this repository.

## Optimized package comparisons

Each native-only package used the pinned SDK for construction, Cargo,
libraries and the independent reference runs. The candidate had no Rust
driver installed. The direct compiler results use 144 warm edits per
operation and compiler. Parentheses give paired 95% bootstrap intervals
from 20,000 resamples of 24 complete order blocks. An interval crossing
one includes parity. Keep the runs separate because host contention varied.

| Revision | Check vs Lust | Build vs Lust | Check vs Rust | Build vs Rust |
| --- | ---: | ---: | ---: | ---: |
| `43efa54a` | 1.01× (0.95–1.07) | 0.99× (0.92–1.06) | 7.01× | 10.58× |
| `8e9e0121` | 1.38× (1.10–1.72) | 1.09× (0.99–1.21) | 4.73× | 9.45× |
| `f252e12b` | 1.01× (0.97–1.06) | 1.03× (0.998–1.063) | 6.83× | 11.45× |

The last run's paired 95% intervals for the difference in time per
request (Lustr minus Lust) were −0.26 to +0.13 ms for checks and −0.43
to +0.01 ms for builds. Both include zero. The intervals are conditional
on this workload, its caches and this host.

The first revision proves guarded unsigned division. The second adds signed
guards and independent assertions. The first two refused incremental
`panic=abort` binary links in the installed bool and char control. The last
accepts that Cargo profile and exercises both cache settings. This failure
was outside the timed default-profile workloads. All three still failed the
strict independent async gate.

In an independent test of a different, unmodified project, the final
package could not encode non-scalar or generated library declarations.
Its test build stopped at an async block. A reduced source projection
does not qualify that project. No timing below uses a failed compilation.

The next table covers a separate private, multi-file Cargo project with
24 warm edits per operation. Each median pair gives Lustr / native Rust.
Speedup uses the total time across matched edits. The fixture, outputs and
traces stay private. The public measurements can be inspected independently.

| Revision | Check medians | Check vs Rust | Build medians | Build vs Rust |
| --- | ---: | ---: | ---: | ---: |
| `43efa54a` | 36.51 / 64.86 ms | 1.81× | 159.88 / 134.45 ms | 0.93× |
| `8e9e0121` | 39.14 / 66.63 ms | 1.77× | 133.22 / 125.78 ms | 0.97× |
| `f252e12b` | 30.10 / 53.01 ms | 1.75× | 90.63 / 96.43 ms | 1.05× |

The last run compared the same binary with linker startup overlap
disabled. Total build time with overlap disabled divided by time with
overlap enabled was 1.13×. This comparison isolates a setting within
one build. It cannot establish the effect of unrelated compiler changes.

For the separate [three-mode comparison](evidence/native-verification-20261227/compare-f252e12b.json),
each mode received 48 warm edits per operation across eight complete
cycles of six orders. The [raw log](evidence/native-verification-20261227/compare-f252e12b.jsonl.gz) includes six
prime requests and 288 measured requests. Every Lustr edit rechecked one
body. The two-mode runs below are independent samples with 24 warm edits
per mode and operation. Neither a faster verified sample nor a slower
one establishes a general cost for verification.

| Revision | Timings | Verification cost | Installed controls |
| --- | --- | --- | --- |
| `43efa54a` | [Package](evidence/retained-cargo-20261226/optimized-43efa54a.json) · [Direct](evidence/retained-cargo-20261226/direct-43efa54a.jsonl.gz) · [Cargo](evidence/retained-cargo-20261226/commands-43efa54a.jsonl.gz) | [Two modes](evidence/native-verification-20261227/overhead-43efa54a.json) · [Records](evidence/native-verification-20261227/overhead-43efa54a.jsonl.gz) | [Graph](evidence/native-verification-20261227/workspace-43efa54a-release.json) · [Cargo](evidence/native-verification-20261227/cargo-43efa54a-release.jsonl.gz) · [Guards](evidence/native-verification-20261227/guarded-library-43efa54a-release.json) · [ABI](evidence/native-verification-20261227/abi-43efa54a-release.json) · [Trace](evidence/native-verification-20261227/campaign-43efa54a.json) |
| `8e9e0121` | [Package](evidence/retained-cargo-20261226/optimized-8e9e0121.json) · [Direct](evidence/retained-cargo-20261226/direct-8e9e0121.jsonl.gz) · [Cargo](evidence/retained-cargo-20261226/commands-8e9e0121.jsonl.gz) | [Two modes](evidence/native-verification-20261227/overhead-8e9e0121.json) · [Records](evidence/native-verification-20261227/overhead-8e9e0121.jsonl.gz) | [Graph](evidence/native-verification-20261227/workspace-8e9e0121-release.json) · [Cargo](evidence/native-verification-20261227/cargo-8e9e0121-release.jsonl.gz) · [Guards](evidence/native-verification-20261227/guarded-library-8e9e0121-release.json) · [ABI](evidence/native-verification-20261227/abi-8e9e0121-release.json) · [Trace](evidence/native-verification-20261227/campaign-8e9e0121.json) |
| `f252e12b` | [Package](evidence/retained-cargo-20261226/optimized-f252e12b.json) · [Direct](evidence/retained-cargo-20261226/direct-f252e12b.jsonl.gz) · [Cargo](evidence/retained-cargo-20261226/commands-f252e12b.jsonl.gz) | [Two modes](evidence/native-verification-20261227/overhead-f252e12b.json) · [Records](evidence/native-verification-20261227/overhead-f252e12b.jsonl.gz) | [Graph](evidence/native-verification-20261227/workspace-f252e12b-release.json) · [Cargo](evidence/native-verification-20261227/cargo-f252e12b-release.jsonl.gz) · [Guards](evidence/native-verification-20261227/guarded-library-f252e12b-release.json) · [ABI](evidence/native-verification-20261227/abi-f252e12b-release.json) · [Trace](evidence/native-verification-20261227/campaign-f252e12b.json) |
