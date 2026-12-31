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
  A comparison must imply a lower bound sufficient to subtract a
  positive constant from an unsigned counter. For example, `n >= 3`
  permits subtracting three, while `n > 0` alone does not. The body must
  have one entry. Each path to the header, including a `continue`,
  must perform exactly one safe subtraction and no other counter write.
  Branches may use different steps. At a join, every predecessor must
  agree on whether the decrement has happened. A missing predecessor,
  a second decrement or a cycle inside the body fails this check.
  The remaining edges must still admit a strict ranking.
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
  durability. [Linux publication tests](evidence/native-verification-20261229/publication-2a0414d3.json)
  cover a directory lock held across comparison, replacement, proof
  recording and granting authority. Cooperating writers compare existing
  outputs in bounded chunks and sync the directory even when reusing them.
  Linux and macOS hold the directory lock for the whole batch. For verified
  builds the compiler keeps a hard link to each existing sidecar in private
  staging. If a rename fails before the primary commits, it restores replaced
  sidecars in reverse order and removes newly introduced names. Recovery
  checks each installed inode and reports any unconfirmed restoration.
  A final sync error leaves the installed files in place with unknown
  durability. No failed batch grants proof authority.

  A process exit between renames can still expose a partial batch. A new
  request compares the entire set against independently prepared bytes
  under the lock. The restart test exits a worker after each rename, then
  checks that a fresh worker repairs incomplete sets and syncs matching
  files before reuse. This requires ordinary local filesystem semantics
  and cooperating writers. It does not provide atomic visibility to
  unlocked readers, clean up abandoned staging directories or establish
  durability across power loss.

The optional JSON lines record the root source hash, actual dependency inputs,
artifact hashes, covered function and block counts, and fresh body work.
Cargo may dispatch no compiler on a no-op. The log then receives no new proof.
These records are audit output. The compiler never reads them to authorize
an import. Keep logs separate from inputs and outputs. They are unsigned.
Root source hashes do not describe an entire repository or all macro inputs.

## Checked capacity reservations

At `f720ed84`, the native checker accepts this scalar function with
`--lustr-verify=pure` on Linux x86-64.

```rust
pub fn allocate(limit: u64, used: u64, reserved: u64) -> u64 {
    if used > limit { return used; }
    if reserved <= limit - used { used + reserved } else { used }
}
```

The first guard excludes subtraction underflow. For addition, the checker
assumes overflow and follows the control-flow edges that remain possible
under that assumption. The exact charge would exceed the remaining
capacity, so that path must never reach the sum. Both operands must be
unchanged unsigned arguments. The C and LLVM emitters can then omit the
overflow helper. The [installed test](evidence/native-verification-20261229/capacity-f720ed84.json)
checks metadata, the archive and an independent SDK consumer, including
`u64::MAX`. Eight invalid edits fail in both modes without replacing the
last published output or extending the proof log.

The [Verus run](evidence/native-verification-20261229/verus-f720ed84.json)
verified 32 obligations and rejected 26 mutations. Its new arithmetic
lemma requires that the measured headroom equal the actual difference.
It does not prove that arbitrary IR has been translated correctly.

The [linked function check](evidence/native-verification-20261229/reservation-f720ed84.json)
compares all 26 function bytes in the optimized provider object with the
mapped client text. On the stated System V AMD64 assumptions, the decoded
return register equals the exact sum when it fits the limit and the
original usage otherwise. Z3 checked the negation for all three `u64`
arguments against a 65-bit specification. The original was unsatisfiable
and four mutated programs each had a counterexample. The decoder rejects
unknown operations, memory accesses and uninitialized branch conditions.
The guarantee covers this function. It excludes the calling application,
storage concurrency, external capacity changes and the rest of the backend.

Run the [checker](../../tools/verification/abi/reservation.py) with the
Z3 executable distributed with the pinned Verus toolchain. The first
command builds fresh artifacts. The second rechecks only the recorded
bytes, and does not authorize an import.

```sh
python3 tools/verification/abi/reservation.py --kit "$kit" --z3 "$verus_root/z3"
python3 tools/verification/abi/reservation.py --z3 "$verus_root/z3" \
  --replay docs/compiler-set/evidence/native-verification-20261229/reservation-f720ed84.json
```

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

On Linux x86-64 GNU, Cargo executables with 8-bit or 16-bit integer
imports use direct LLVM calls with the provider's Rust signature. The C
adapter would impose incompatible sign or zero extension. This applies
with and without debug information. Metadata-only checking also handles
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

## Checked constants across library boundaries

The [driver-free installation](evidence/native-verification-20261227/native-a09ee0d4.json)
at `a09ee0d4` was paired with [blueFe `0cf9a499`](https://github.com/glopyglerky/blueFe/commit/0cf9a4995c98b8451883bdaafcf7d498356ce578).
This example exercises arithmetic, both branches of a short-circuit
guard and a cross-crate compile-time call.

```rust
// Provider
pub const fn fits(limit: u64, used: u64, reserved: u64) -> bool {
    used <= limit && reserved <= limit - used && reserved <= limit.div_ceil(2)
}
```

```rust
// Consumer with a dependency named api
const FITS: bool = api::fits(5, 1, 3);
fn main() {
    assert!(FITS);
    assert_eq!(FITS, api::fits(5, 1, 3));
    assert!(!api::fits(5, 3, 3));
}
```

The producer checks the original control flow before publishing an
expression. The first comparison protects subtraction. Comparing
`reserved` against the rounded half uses `n - (n >> 1)`, which works at
`u64::MAX`. The [Verus check](evidence/native-verification-20261227/verus-a09ee0d4.json)
covers the arithmetic identity and its equivalence to testing both
`used + reserved <= limit` and `2 * reserved <= limit + 1` over mathematical
integers. The complete run verified 31 obligations and rejected 25
mutations. This is a proof of selected properties, including the
arithmetic argument.

A [separate translation check](evidence/native-verification-20261227/partition-a09ee0d4.json)
binds the verified source to the optimized provider archive and its
consumer executable. The same 35 bytes implement `fits` in both.
The [checker](../../tools/verification/abi/partition.py) decodes the
register operations and condition flags, then asks Z3 whether **any**
three `u64` arguments produce a different return byte from the two
inequalities above. Using 65 bits for the specification keeps both
sums exact. Z3 found no counterexample. It found counterexamples after
reversing the borrow test, changing the amount subtracted and inverting
the last comparison, each in isolation.

The claim covers that one linked function. It assumes System V AMD64
arguments, a valid return address, immutable code and correct behavior
of the ELF reader, instruction model and solver. It excludes the caller,
startup, loader and other generated functions. The ordinary purity
record continues to say `backend_verified: false`.

To repeat the calculation with the same Z3 executable, set `Z3` to its
path. The first command uses the archived bytes. The second also builds
the fixture with a driver-free package, checks the dependency and
executable hashes, and extracts fresh bytes from both ELF files.

```sh
python3 tools/verification/abi/partition.py --z3 "$Z3" --replay docs/compiler-set/evidence/native-verification-20261227/partition-a09ee0d4.json
python3 tools/verification/abi/partition.py --z3 "$Z3" --kit "$LUSTR_KIT"
```

For supported constant functions the compiler can infer totality from
the current checked bodies even when an ordinary function shares the
provider. A failed inference cannot authorize an operation. Only explicit
verification publishes proof records. The native reader validates the
typed instructions recovered from metadata and shares them across calls,
charging each evaluation against its work budget. The independent Rust
reader consumes the same provider's compile-time MIR. Both readers check
signed minima, unsigned maxima, boolean and character literals, changed
thresholds and repairs. General constant evaluation remains open.

[Cargo history](evidence/native-verification-20261227/cargo-a09ee0d4.jsonl.gz)
covers 41 stages, each checked and built by both compilers. In the native
lane, 40 of 82 requests were expected refusals and the worker produced
54 proof records. The SDK lane rejected four type errors. Reversing the
guard or changing the subtrahend produced neither a new artifact nor a
proof in the native lane. The previous binary stayed intact. The repair
proved both the provider and the unchanged consumer. See the
[two-target workspace](evidence/native-verification-20261227/workspace-a09ee0d4.json),
[pairing](evidence/native-verification-20261227/pairing-a09ee0d4.json) and
[frame history](evidence/native-verification-20261227/frames-a09ee0d4.jsonl.gz).

Run the [history replay](evidence/native-verification-20261227/replay-proofs.py)
from the repository root to check the provider and client source digests,
proof edges, output identities and preserved binaries. It also changes one
digest at a time to check rejection of inconsistent records. This checks
a trusted snapshot. To regenerate proofs from source, use the blueFe
workspace runner above.

```sh
python3 docs/compiler-set/evidence/native-verification-20261227/replay-proofs.py
```

In a separate private test, two unchanged provider functions were built
as dependencies of one consumer. Lustr and the independent SDK checked
five constants and ran the linked calls against 16 boolean cases and
42,875 integer triples per execution in development and release. The
SDK also compiled the source independently for comparison. The public
record contains counts and tool identities, with private source omitted.
The full library still refuses both check and build. Its declaration
inventory includes 42 structs, 23 enums, 44 impls and 39 provider templates.

The [installed tests](../../tests/compiler_contract.rs) compare narrow
integer arguments and results with an independent Rust program,
including stack arguments, an aborting profile and an optimized build.
Disabling direct calls in a fresh consumer worker must fail before
publishing an executable. The [separate backend check](evidence/native-verification-20261227/abi-a09ee0d4.json)
exercised six functions over 13,344,768 input/function pairs. The
retained metadata campaign compared 6,815,952 runtime results. These
checks leave other signatures and programs unqualified.

## Nested records, constant arguments and guarded debits

The [native-only developer package](evidence/native-verification-20261227/native-c4b2ef83.json) was built
from `c4b2ef83`. The [blueFe pairing](evidence/native-verification-20261227/pairing-c4b2ef83.json)
records the exact source and installed binaries. The two repositories
are tested together on Linux x86-64. The independent SDK bootstraps
the compiler and acts as a separate consumer and comparison oracle.
The package supplies its own compiler at the path Cargo calls `rustc`.

### Cross-crate values

A public record can refer to a later definition, contain tuples or use a
nested application such as `Entry<Tag, Bucket<T>>`. The producer uses
the checked definition identity. The reader validates the owner, field
order, representation, argument count and parameter scope before
installing the types. The graph must have no by-value cycles. A metadata
inventory is limited to 65,535 expanded field nodes and nesting depth 64.
The tests swap same-shaped definitions, change a tuple, remove an argument,
introduce recursion and reorder declarations. Both readers run the repaired
consumer using the same provider archive.

A safe, non-generic free `const fn` can return a scalar parameter directly.
The producer writes a [compile-time MIR body](../../crates/lustr-metadata-encoder/src/encode.rs)
from the checked parameter slot and declaration spans. The native reader
checks the typed assignment, return, owner and local declarations. It
evaluates all inputs, including discarded arguments. In the regression,
switching the returned parameter changes the compile-time result from 42
to 41 and the runtime result from 9 to 7. Removing `const` makes the call
invalid in a constant. A bad argument and division by zero in a discarded
argument are separate failures. General MIR serialization, const control
flow and generic methods remain open.

Conditional awaits can suspend when both branch tails await compatible
child futures. The condition runs once, only the chosen future is built
and the frame retains it through pending polls. Tests observe cancellation,
destructor order, a subsequent suspension and rejection of a moved value.
The [blueFe frame history](evidence/native-verification-20261227/frames-c4b2ef83.jsonl.gz) also keeps a
generic envelope across suspension and uses an imported constant. An
ordinary function replacing the constant, a different owner with the
same layout and an incompatible method signature all fail. Both compilers
print 42 before the edits and 38 after repair.

### Proof boundaries

```rust
pub fn debit(balance: u64, charge: u64) -> u64 {
    if balance >= charge { balance - charge } else { balance }
}
```

With `--lustr-verify=pure`, the checker considers every path where the
two unchanged unsigned inputs could satisfy `balance < charge`. No such
path may reach the subtraction. On its guarded branch the remaining
amount is representable and adding the charge back recovers the original
balance. The rule proves a property of this subtraction. It says nothing
about authorization, duplicate spending or conservation across services.
An independent executable checked the linked implementation for every
one of the 65,536 pairs of `u8` inputs. Wider arithmetic was exercised
at boundaries under abort and unwind, including signed division and
remainder. Rejection must not publish a new artifact or proof. Cargo
may remove a previous library archive before invoking a compiler.

Unsigned loops can also increase. The proof uses the distance from
the maximum representable value as the rank. Every path returning to
one header must take one positive, in-range step in the same direction.
The [Verus run](evidence/native-verification-20261227/verus-c4b2ef83.json) verified 29 obligations and
rejected 24 mutations. The proof covers the decision functions, given
correct extraction from the typed intermediate representation.
The [separate backend check](evidence/native-verification-20261227/abi-c4b2ef83.json) compares the exact IR
and linked members for six functions over 13,344,768 input/function pairs.
Neither test establishes general backend correctness.

The [verification history](evidence/native-verification-20261227/cargo-c4b2ef83.jsonl.gz) has 37 stages,
each with check and build on both compilers. Lustr rejected 36 requests
and the SDK rejected four type errors. The native worker issued 46 proof
records. A provider with an inverted debit guard failed before publication.
A repaired provider and its unchanged consumer each produced new proof
evidence. The [two-target workspace](evidence/native-verification-20261227/workspace-c4b2ef83.json) links
the consumer proof to the provider artifact in both phases. The local
blueFe integration run passed 57 tests.

The wider [installed suite](evidence/native-verification-20261227/installed-d2d3ed74.json) and the
[optimized performance comparison](../../README.md#cold-and-warm-compilation-compared-with-lust-and-native-rust)
used earlier revisions. In the current private standalone snapshot, 21
tests passed with matching SDK inventories in both profiles. Both library
operations still refuse an incomplete declaration inventory. Reported
counts include compiler-supplied functions and synthetic instances and
cannot be read as the project's source-level function count.

The [later inventory diagnostic](evidence/native-verification-20261227/inventory-9956a327.json)
uses the checker's span ownership to distinguish provider definitions from
compiler-supplied ones. At `9956a327` the provider accounted for 39 of 328
templates and 76 of 860 plain functions. It had 23 enum declarations and
44 implementation blocks. During build, three of 76 generated instances
originated in the provider. Both operations still refused publication.
The diagnostic runs only on refusal and exports counts without private names.
This developer build passed 446 core tests and the independent metadata
campaign, including 6,815,952 retained runtime results. The corrected
generic-method diagnostic fixture is at `012f0021`.

## Function items in debug builds

[Compiler 36f54ea3](https://github.com/glopyglerky/lustr/commit/36f54ea3c1bbcc1678b4113b8aa0702a43d1a75e)
fixes a debug build failure when a generic function takes a constructor
such as `Some` as its `FnOnce` argument. The constructor has a distinct
function item type whose value occupies zero bytes. An explicit coercion
to a function pointer still carries an address and a callable signature.
The LLVM emitter now describes those two layouts separately.

The [installed regression](../../tests/compiler_contract.rs)
`native_debug_distinguishes_zero_sized_function_items_from_pointers`
runs a Cargo binary and inspects the resulting DWARF. It checks the
zero-byte constructor types for `Quantity<u32>` and `Quantity<u64>`,
then changes the second type to `Quantity<u16>`. It also exercises
a named function directly and after coercion to a pointer.

The [driver-free debug build](evidence/native-verification-20261227/function-items-36f54ea3.json)
passed 446 native tests, 109 default tests and seven selected installed
regressions. The new standalone platform snapshot reproduced the
`FnDef` error at `9f99dac9`. With the fix, both default and release
test profiles matched all 21 named tests in independent SDK runs.
This snapshot used 16 source files, a manifest and a lockfile. The
19-test workspace run below used different inputs. Both `check --lib`
and `build --lib` still refused unsupported declaration metadata on
the 21-test snapshot. Passing the tests does not establish formal
correctness of the project. Timings use their own optimized revisions.

## Multiple inherent implementations

[Compiler 9f99dac9](https://github.com/glopyglerky/lustr/commit/9f99dac9bc62bc3783086a1f82c2a983a1df9c44)
and [blueFe 1ce5cdee](https://github.com/glopyglerky/blueFe/commit/1ce5cdeea1370c35f9f6eed5b8b193093c1c0ae0)
exercise a provider with three inherent implementations. The library
encoder now tracks each implementation's position in the module when
building definition paths, stable identities and Rust symbols. A method
lookup uses the receiver's definition and the method name. The earlier
[record restrictions](#generic-records-and-sequential-suspension)
still apply to fields and signatures. The receiver must be a non-generic
record with one public scalar field, passed by value.

The [installed regression](../../tests/compiler_contract.rs) checks and
builds a renamed dependency, reorders its implementations and changes a
method body. Both the native consumer and the independent Rust SDK
consumer print `42 36 true` before and after reordering, then `42 117 true`
after repair. Duplicate methods and a method moved to the wrong type
fail without replacing the last working executable.

The [ordinal replay](evidence/native-verification-20261227/impl-ordinals.py)
generates 131 implementations on one record to cross changes in the
width of the base-62 encoding. It compares the complete sorted method
symbol lists from the two archives. It also requires the SDK baseline,
the native consumer, and an SDK consumer of the native archive and
metadata to each print the integers 1 through 131 in order.
The [result](evidence/native-verification-20261227/impl-ordinals-9f99dac9.json)
binds the script, sources, symbols and output to the debug package.
Run from the repository root with `SDK` and `KIT` set to the pinned
Rust SDK and the native-only installation, respectively.

```sh
python3 docs/compiler-set/evidence/native-verification-20261227/impl-ordinals.py \
    --sdk "$SDK" --kit "$KIT"
python3 -B tools/verification/abi/verify.py --kit "$KIT"
```

The [async consumer](evidence/native-verification-20261227/frames-9f99dac9.jsonl.gz)
retains a `Message<Counter>` across suspension. After the second wait
it calls `Offset::advance`, `Counter::positive` and `Counter::advance`.
The two implementations of `advance` subtract and add respectively.
Both compilers returned 42, rejected the type change, preserved the last
binary and returned 38 after repair. The [record edits](evidence/native-verification-20261227/records-9f99dac9.jsonl.gz)
and [48 verification requests per compiler](evidence/native-verification-20261227/verification-9f99dac9.jsonl.gz)
exercise separate programs. The scalar purity proof excludes async code.

The [expanded ABI check](https://github.com/glopyglerky/lustr/tree/7d708ece50ce1252044eaf0d74ebb09d4e960c50/tools/verification/abi)
checks two by-value methods from distinct implementations on `Gate`.
The [receipt](evidence/native-verification-20261227/abi-9f99dac9.json)
records 2,224,128 defined boolean and Unicode scalar pairs for each
of six functions. The IR interpreter checks all 13,344,768 combinations.
A C caller repeats the checks against the linked archive members.
Swapping only the two exported method symbols makes the executable
fail the `blocks` check. Inverting the `permits` comparison fails a
different check. Separate IR mutations produce the expected concrete
counterexamples. This establishes results for one fixture and ABI.
General backend correctness remains open.

The [driver-free debug run](evidence/native-verification-20261227/coverage-9f99dac9.json)
passed 446 core tests, 109 default tests and 73 of 95 installed tests.
The same 22 installed tests failed as at `b71c5567`. The retained metadata
campaign checked 6,815,952 runtime results. The platform comparison
matched 19 SDK tests in both test profiles on the same 25 source inputs.
Both `cargo check --lib` and `cargo build --lib` still rejected the full
provider's unsupported declaration metadata. The measurements below
identify their own compiler and profile.

### Optimized build and workspace manifests

The [optimized package](evidence/native-verification-20261227/release-checks-9f99dac9.json)
uses the same `9f99dac9` compiler tree. The 131-method symbol list and
all results matched the debug run. The [six-function check](evidence/native-verification-20261227/abi-release-9f99dac9.json)
also passed, including both IR and both linked-object mutations. The
paired compiler checks, frame edits and verification controls matched
the debug run's source digests, exit statuses and output. The platform
project again passed 19 tests per profile and failed both library operations.

[blueFe 56e874af](https://github.com/glopyglerky/blueFe/commit/56e874afe238c89496c143f869be5244616b869e)
includes the virtual root manifest when verification starts at a member.
Previously, editing only that root after checking could leave a successful
report. The regression requires rejection and a successful clean rerun.
The linked package record includes a two-target proof report with the
manifest inventory digest. It covers scalar IR and leaves the backend
outside that proof.

### Direct results before multiple implementations

On a Rust 2024 program with 512 called helpers, Lustr built a fresh
executable in **46.27 ms** and rebuilt it after an edit in **7.22 ms**
at the median. These direct compiler measurements cover the common
subset. Each time cell gives **median / p95** in milliseconds. Speedup
divides the reference compiler's total elapsed time by Lustr's for the
same requests. A value above 1× favors Lustr.

| Direct request | Lustr ms | Lust ms | Native `rustc` ms | vs Lust | vs `rustc` |
| --- | ---: | ---: | ---: | ---: | ---: |
| Check fresh | 14.42 / 17.48 | 13.42 / 15.65 | 34.68 / 37.56 | 0.926× | 2.34× |
| Build fresh | 46.27 / 50.04 | 46.59 / 50.95 | 83.11 / 88.25 | 1.004× | 1.80× |
| Check after edit | 4.06 / 6.16 | 4.26 / 6.90 | 29.83 / 32.34 | 1.032× | 6.90× |
| Build after edit | 7.22 / 8.79 | 7.11 / 9.11 | 80.81 / 91.27 | 0.999× | 11.28× |
| Check unchanged | 3.44 / 4.88 | 3.61 / 5.62 | 25.22 / 27.63 | 1.054× | 7.10× |
| Build unchanged | 5.10 / 6.44 | 5.22 / 7.76 | 65.89 / 74.56 | 1.078× | 12.93× |

**Fresh checks took about 8% longer than Lust.** Cold and edited builds
were close to parity on this workload. The paired 95% bootstrap intervals
against Lust were
0.889–0.965× for cold checks, 0.984–1.021×
for cold builds, 0.994–1.071× for edited checks and
0.964–1.034× for edited builds. Against rustc, the
intervals for edited checks and builds were 6.691–7.115×
and 10.932–11.662×. The [prior package](#previous-direct-comparison)
shows how the results varied on this shared Linux x86-64 host.

The [benchmark](evidence/native-verification-20261227/direct-workers.py) rotates all six compiler orders
for [Lustr `b71c5567`](https://github.com/glopyglerky/lustr/commit/b71c556792de5f865dce30373692fd680bb72df9),
[Lust `240e08d9`](https://github.com/t3dotgg/lust-lang/tree/240e08d91d4aed0299639f6f11fd522912b248f9)
and `rustc 1.102.0-nightly` (`5b7b37aef`). Each [cold row](evidence/native-verification-20261227/direct-cold-b71c5567.json)
uses 60 fresh work directories and compiler sessions with filesystem
caches left intact. Each [warm row](evidence/native-verification-20261227/direct-warm-b71c5567.json)
uses 144 requests with retained workers and incremental rustc. All enable
overflow checks, debug assertions and unwinding. Executable output is
checked outside the timer. Download the raw [cold](evidence/native-verification-20261227/direct-cold-b71c5567.jsonl.gz)
and [warm](evidence/native-verification-20261227/direct-warm-b71c5567.jsonl.gz) requests.

## Branching countdowns and nested futures

[Compiler b71c5567](https://github.com/glopyglerky/lustr/commit/b71c556792de5f865dce30373692fd680bb72df9)
and [blueFe ab6df36e](https://github.com/glopyglerky/blueFe/commit/ab6df36ed0c1ed7cfaabab299e9baaffe98b5062)
extend the [previous package](#generic-records-and-sequential-suspension).
The [coverage record for that revision](evidence/native-verification-20261227/coverage-b71c5567.json)
includes the complete installed failure list and the two package modes.

```rust
fn drain(mut n: u32) -> u32 {
    while n >= 7 {
        if n == 9 {
            n -= 1;
            continue;
        }
        if n == 7 { n -= 6; } else { n = n.wrapping_sub(5); }
    }
    n
}
```

The guard supplies a lower bound of seven. The verifier walks each
straight-line segment once, carrying one bit that records whether the
counter has decreased. It schedules a join only when every incoming edge
agrees on that bit. It requires the bit on each edge back to the header.
For this example the possible decrements are one, six and five. Replacing
one branch with `continue` before its decrement, leaving the counter
unchanged or subtracting eight invalidates the proof. A call with zero
cannot reveal those faults at runtime.

The [Verus checks](evidence/native-verification-20261227/branch-decisions.json)
reported 28 verified obligations and rejected 19 mutated programs.
The production segment decision and its progress lemma establish that,
starting from a guarded value, a segment either preserves the value and
progress bit, or safely decreases the counter and sets the bit. The proof
assumes the extracted changes describe the real operations. It leaves
graph extraction, the scheduler, arbitrary loop invariants, resource
protocols and general backend correctness open. Separate [ABI validation](evidence/native-verification-20261227/abi-b71c5567.json)
repeats the five-function check below on the current optimized package.

The [two-crate control log](evidence/native-verification-20261227/verification-b71c5567.jsonl.gz)
has 48 requests in each lane. The SDK accepts well-typed programs that
violate the optional contract. The native verifier refuses those programs.
Both reject argument and provider type mismatches. The [record](evidence/native-verification-20261227/records-b71c5567.jsonl.gz)
and [frame](evidence/native-verification-20261227/frames-b71c5567.jsonl.gz) runs
exercise separate edits. [Replay](#replay) with these two commits to
reproduce the current checks.

### Verification across independent targets

When normalized crate names are unique, blueFe now allows two concurrent
Cargo jobs. It matches each artifact to its proof before checking source
and output digests, dependency order and coverage. It keeps proof order
intact, so a client cannot claim a provider that appears later. Repeated
names keep the serial path. A rejected workspace produces no report.

In [eight alternating pairs](evidence/native-verification-20261227/parallel-ab6df36e.json)
on a shared host, the median check fell from 127.64 to 101.25 ms. The
ratio of summed check times was 1.28×. The median build took 4.21 s with
one job and 4.24 s with two. Total times including discovery and proof
validation were within 1%. Each trial used a fresh workspace of 12
independent libraries with 15 scalar functions each and the driver-free
`dfa29490` package. The large package build was running on the same host.

### Nested async compilation

A delayed closure output can keep a trait obligation pending. Previously
each attempt allocated a fresh inference variable and counted its new
identity as progress. In the repeat check, the solver now compares such
variables by their slot and kind within that attempt. It keeps existing
variables, compound arguments and constants exact. Selection and all
nested predicates retain the original identities.

The [reproducer](evidence/native-verification-20261227/nested-futures.py)
tests two polls returning pending, resumption, the computed answer,
explicit cancellation and the exact destructor order. It times 12 fresh
builds per compiler with retained workers disabled, rotating all six
orders twice. [Results](evidence/native-verification-20261227/nested-b71c5567.json)
show a 6.52× improvement over the previous package by total build time.
The reference compiler remained faster. Run it from the
repository root with the two optimized kits and independent SDK.

```sh
d=docs/compiler-set/evidence/native-verification-20261227
python3 "$d/nested-futures.py" --before "$KIT_DFA29490" --after "$KIT_B71C5567" \
  --sdk "$SDK" --output "$WORK/nested.json"
```

## Generic records and sequential suspension

The [compiler at dfa29490](https://github.com/glopyglerky/lustr/commit/dfa29490ec879961a5d890fc39a80d3e03346d5b)
pairs with [blueFe at 49f61a0f](https://github.com/glopyglerky/blueFe/commit/49f61a0f06d6bbf5424e7605ee867e7c19f48856).
The [qualification record](evidence/native-verification-20261227/coverage-dfa29490.json)
separates driver-free results from the compatibility package. The independent
SDK supplies expectations and reads Lustr artifacts in interoperability tests.
The native-only package contains no Rust driver.

* A provider can export a root named record with default representation
  and public fields that use scalars or plain type parameters. Each of up
  to 16 implicitly sized type parameters must occur directly in a field.
  Consumers can instantiate the record with another record or a scalar.
  This covers both ordinary and `no_std` providers.
* One inherent implementation can publish public by-value methods on a
  non-generic record with one scalar field. Arguments and results must be
  supported scalars. The native importer keys method lookup by both the
  receiver definition and the method name. It moves the entire receiver
  before reading its field. A separate SDK consumer exercises method and
  associated function syntax. General impls, borrowed receivers and
  generic functions remain outside this provider path.
* Sequential top-level await bindings, statements and tail awaits retain
  live locals across polls. A blueFe consumer carries an imported receiver
  across two suspensions, then calls its method. It returns 42. Changing
  an argument to the wrong type fails and preserves the last executable.
  Repairing the input produces 38. Other tests compare cancellation and
  destructor order. General suspension within expressions, self-references,
  arbitrary pinned futures, executors and general procedural macros remain open.

### What is proved

The [Verus run](evidence/native-verification-20261227/frame-decisions.json)
verified 25 obligations and rejected 17 mutations. It covers the positive
constant countdown bound and descent argument, including inclusive and
reversed comparisons. It also checks two [frame operations](../../compiler/native/library/core/src/future.rs).
A pending poll retains the exact child and continuation. A ready poll
releases the child and transfers the continuation with the value, assuming
the continuation is present. This leaves the caller's invariant, capture
selection, destructor execution, arbitrary loops and resource protocols open.

The [ABI check](evidence/native-verification-20261227/abi-dfa29490.json)
uses the [harness at 8aeba2dc](https://github.com/glopyglerky/lustr/tree/8aeba2dc2ab171ccc6d176d9575d8dac2196756c/tools/verification/abi).
For five functions including an inherent method, it compares the emitted
LLVM operations with a specification for every boolean and valid Unicode
scalar pair. It also executes the linked object code for all 11,120,640
cases and rejects an inverted comparison. This is separate translation
validation on Linux x86-64. General code generation, linking and the
compiler itself remain unproved. The pure contract continues to report
`backend_verified: false`.

### Previous direct comparison

On `dfa29490`, [fresh requests](evidence/native-verification-20261227/direct-cold-dfa29490.json)
used 60 fresh workers per compiler and operation. Lustr reached 0.945×
Lust on checks and 0.995× on builds. For [warm edits](evidence/native-verification-20261227/direct-warm-dfa29490.json)
the ratios were 0.987× and 1.018×. Against rustc the respective cold
ratios were 2.49× and 1.76×, and warm edits measured 6.16× and 11.25×.
The [cold](evidence/native-verification-20261227/direct-cold-dfa29490.jsonl.gz)
and [warm](evidence/native-verification-20261227/direct-warm-dfa29490.jsonl.gz)
logs include all requests, including invalid input and recovery on warm workers.

The [earlier platform snapshot](evidence/native-verification-20261227/platform-tests-dfa29490.json)
had 18 tests. The project changed during the work. A comparison against
the installed `b71c5567` package initially expected 18 and failed after
the suite grew to 19. The repeat comparison used a fresh SDK build from
the same 25 input files as the native runs. The three lists of 19
passing tests matched. The [current platform benchmark](evidence/native-verification-20261227/platform-tests-b71c5567.json)
uses that 19-test snapshot for every compiler. The two snapshots cannot
establish an effect from changing the compiler.

### Replay

Use separate fresh output directories for each command. Set `KIT` to the
driver-free toolchain directory, `SDK` to the pinned reference toolchain,
`BLUEFE` to the paired checkout and `SOURCE` to a clean compiler checkout
at `dfa29490`. Run the ABI command from the newer harness checkout.

```sh
python3 "$BLUEFE/tools/bluefe-lustr-pairing.py" --native-only --require-independent \
  --lustr-source "$SOURCE" --lustr-revision "$(git -C "$SOURCE" rev-parse HEAD)" \
  --sdk "$SDK" --toolchain "$KIT" --output "$WORK/pair"
python3 "$BLUEFE/tools/bluefe-lustr-verification.py" --sdk "$SDK" \
  --toolchain "$KIT" --output "$WORK/proof"
python3 tools/verification/abi/verify.py --kit "$KIT"
```

The [direct benchmark](evidence/native-verification-20261227/direct-workers.py)
runs in a fresh directory under a short, executable scratch path. Supply
`TMPDIR` from the build reservation, `RESULTS` as a new directory outside
that reservation, and `REVISION` as the full source commit in the release
kit. Set `PRISTINE` to the pinned Lust installation. The wrapper runs the
original cold and warm sequences once, removes their work directories and
replays both histories before writing the four evidence files and their
manifest. Keep only complete results whose hashes match the manifest.
Replay verifies internal consistency. Performance qualification stays open.

```sh
export SDK PRISTINE LUSTR_KIT="$KIT"
python3 -IB tools/run-direct-workers.py --scratch-parent "${TMPDIR:?}" \
  --output "${RESULTS:?}" --revision "${REVISION:?}"
```

For the separate test build
benchmark, `BEFORE` points to an optimized driver-free kit at `dadcd021`
and `KIT_B71C5567` to the kit at `b71c5567`. The [prior helper run](evidence/native-verification-20261227/test-helpers-dfa29490.json)
used the same script with the candidate commit pinned to `dfa29490`.

```sh
export SDK WORK
d=docs/compiler-set/evidence/native-verification-20261227
python3 "$d/test-helpers.py" --before "$BEFORE" --after "$KIT_B71C5567" --sdk "$SDK" --output "$WORK/tests.json"
```

## Native async and records

The [driver-free package](evidence/native-verification-20261227/async-89c0f9e8.json)
was built from [89c0f9e8](https://github.com/glopyglerky/lustr/commit/89c0f9e8c67daa9354d54b2ae705128d9fe08d87).
The native parser builds typed lazy closure environments for free async
functions and blocks. Every function argument is captured, including unused
arguments. A future can forward a tail await or wait on an initial child
before continuing. A leading `let value = child().await` passes the
child's typed output to the original pattern and annotation. Discarding
that output with `let _` drops it at the end of the statement. A pending
poll retains the child and the continuation. Cancellation drops
the owned captures without running the remainder. In a larger expression
the compiler accepts an inline await only for the concrete `Ready<T>`
type. The [future](../../compiler/native/library/core/src/future.rs),
[pin](../../compiler/native/library/core/src/pin.rs) and
[task](../../compiler/native/library/core/src/task.rs) modules adapt
the [pinned Rust core](https://github.com/rust-lang/rust/tree/5b7b37aefcb5b2fba3c2392bc9065b9e4602d494/library/core/src)
to the existing closure, borrow, move and drop machinery. The implementation
has a no-op waker and an internal resume method. It lacks the general
pinned receiver ABI, user-defined Rust futures, self-referential frames,
arbitrary suspension points, async methods and an executor. Polling a
completed `Ready` reports the pinned core panic location. Re-poll panics
inside generated frames still lack the original async source position.

An edit inside an async function reparses the entire function when its
outline and module context allow the existing item update. A plain body
splice would miss the hidden frame type and capture bindings. The edit
test compares cold and warm diagnostics, a repair and a change from a
binding to a tail await. It verifies one rescanned item at each step
and compares the final binaries' output. Semantic checks still follow
the changed frame's dependents.

The [contract suite](../../tests/compiler_contract.rs) exercises the first
poll, two pending polls, cancellation before and after polling, a nested
async call, a rejected field access and type changes across edits. The
native library producer and reader now support public named records in
the crate root with public scalar fields. They check field identity,
order, visibility and type. Two same-shaped records from different
dependencies remain distinct. Separate SDK consumers check the emitted
metadata and the linked library.

[Strict blueFe pairing](https://github.com/glopyglerky/blueFe/blob/27a236f1d640166beea5e0ac72886a3bfc23eff4/docs/bluefe/native-lustr-status.md)
combines those paths. A provider exports a record. Its async consumer
must compile, then fail on both check and build after a field changes
from `u32` to `bool`. Repair reorders the fields and restores the
original types. The repaired provider also changes its return value.
The unchanged consumer has to print 42 before the invalid edit and
43 after repair. An independent SDK compiles the same source in its
own workspace. The SDK also bootstraps the compiler. No SDK compiler
participates in the native workload.

The [pairing log](evidence/native-verification-20261227/pairing-89c0f9e8.jsonl.gz)
includes the strict fixture, projection, library and timed consumer edits.
The separate [proof log](evidence/native-verification-20261227/verified-89c0f9e8.jsonl.gz)
covers 15 checks and 15 builds in each of two workspaces. The stalled
countdown has a terminating call at zero. The native checker rejects
it because a positive input would stall. The SDK accepts that edit.
Both compile the repair. Process IDs are omitted from these logs.

To reproduce the public checks with a fresh optimized native-only package,
set `bluefe` to the companion checkout at `27a236f1`, `sdk` to the pinned
SDK and `work` to the constructor's parent output directory. Start in a
clean Lustr checkout at the compiler revision.

```sh
p="$work/native/toolchain"
python3 "$bluefe/tools/bluefe-lustr-pairing.py" --native-only --require-independent \
  --lustr-source "$PWD" --lustr-revision "$(git rev-parse HEAD)" --sdk "$sdk" \
  --toolchain "$p" --output "$work/pairing" --record-edits 24
python3 "$bluefe/tools/bluefe-lustr-verification.py" --sdk "$sdk" \
  --toolchain "$p" --output "$work/proofs"
python3 tools/verification/abi/verify.py --kit "$p"
```

### Async edit speed

A [paired experiment](evidence/native-verification-20261227/async-edit.json)
compared the [previous compiler](evidence/native-verification-20261227/async-82bc6373.json)
with the change that retains resolved modules during async edits.
Both optimized packages use the same Cargo binary and exclude the Rust
driver. The [previous pairing log](evidence/native-verification-20261227/pairing-82bc6373.jsonl.gz)
records the separate correctness run.

| Warm Cargo edit | Median at `82bc6373` | Median at `89c0f9e8` | Total time before / after | 95% interval |
| --- | ---: | ---: | ---: | ---: |
| Check | 22.88 ms | 17.02 ms | 1.345× | 1.297–1.396× |
| Build | 76.74 ms | 76.27 ms | 1.022× | 1.003–1.041× |

After priming each workspace, the two packages processed 48 matching
edits per command, alternating which ran first. Each edit rebuilt only
the consumer. Every build had to produce the expected changed output.
The [196 requests](evidence/native-verification-20261227/async-edit.jsonl.gz)
include the four primes excluded from timing. The intervals use 20,000
bootstrap samples drawn from 24 blocks of two pairs, keeping both orders
together. The SDK comparison in the README ran separately under different
host load. Compare timings within each experiment.

To replay, use the [benchmark script](evidence/native-verification-20261227/async-edit.py)
in this documentation checkout with blueFe at `27a236f1`. Set `before`
and `after` to the output directories of optimized native-only builds at
`82bc6373062611f75f768f24b01590394fc98074` and
`89c0f9e8c67daa9354d54b2ae705128d9fe08d87` respectively.

```sh
python3 docs/compiler-set/evidence/native-verification-20261227/async-edit.py \
  --bluefe "$bluefe" --before "$before/toolchain" --after "$after/toolchain" \
  --output "$work/async-edit"
```

### Platform tests and library limits

The default and release test builds of the unchanged private platform
library ran the same 18 tests as the independent SDK. Both used the
installed Lustr entry with driver dispatch denied. The compiler registered only
test items, handled function-local standard library imports and generated
debug records for the native thread and synchronization storage.
The release profile initially failed with either ThinLTO or symbol
stripping. The final run kept both settings. A process trace showed
Clang compiling generated units as ThinLTO bitcode and LLD linking with
`--strip-all`. The ELF executable had no static symbol table.
This path supports optimized Linux x86-64 GNU Cargo executables and
test binaries without external crate inputs. The native test runtime
is a prebuilt archive. Cross-crate ThinLTO and fat LTO remain open.

The [cold test build comparison](evidence/native-verification-20261227/test-build-89c0f9e8.json)
timed six pairs in alternating order. Median time was 797.07 ms for
Lustr and 450.94 ms for the SDK (0.59× by total elapsed time).
Each run used a fresh copy of the same sources and manifests, an empty
target directory and a new worker and cache for Lustr. The operating
system file cache was left intact. Both used the same Cargo binary and
default test profile. Only `cargo test --lib --frozen --no-run --message-format=json`
was timed. Each resulting executable passed the same 18 named tests
outside the timer. The private workload is unavailable for public replay.

Library check and build still stop on unsupported declaration metadata.
This earlier package also excluded inherent methods. The [newer provider](#generic-records-and-sequential-suspension) covers a limited by-value form.
The test executable does not publish a general `.rmeta` or `.rlib` for
downstream clients. The pure proof contract does not extend to these
async frames, synchronization primitives, resource invariants or the
backend. The private source and test names are excluded from the public
evidence. The earlier optimized timing records remain tied to their own
revisions.

### Debug test build times

[This package](https://github.com/glopyglerky/lustr/commit/dadcd021d76a02e3c593f57c16a542b83dfa2bf5)
batches small debug test units. The comparison uses `89c0f9e8` and
`dadcd021` with the same Cargo binary and an independent pinned SDK.
Both Lustr packages exclude the Rust driver. All three keep the default
test profile. Each group of three runs uses the same absolute workspace
path with a fresh copy for each compiler, a fresh target directory and
separate Lustr caches and daemons. Order rotates through all six
permutations. The operating system file cache is shared.

The [public driver](evidence/native-verification-20261227/test-units.py)
creates 32 source modules. It times `cargo test --lib --no-run --offline
--message-format=json` once from scratch and eight more times after
successive same-width changes to a single module. After each build it
runs the test executable and checks the sum computed across all the
modules. The [162 public measurements](evidence/native-verification-20261227/test-units-dadcd021.json)
include six cold builds and 48 edits per compiler. For a replay set
`before` and `after` to the optimized native-only package directories
for the two revisions in the order above.

```sh
python3 docs/compiler-set/evidence/native-verification-20261227/test-units.py \
  --before "$before/toolchain" --after "$after/toolchain" --sdk "$sdk" \
  --output "$work/test-units.json"
```

The [54 private measurements](evidence/native-verification-20261227/test-build-dadcd021.json)
use the unchanged platform project and the frozen test command above.
Each compiler built the tests 18 times. We compared the names and
outcome of all 18 tests against the SDK in every run. A separate process
trace recorded 137 Clang invocations before batching and 69 after.
The helper and LLVM jobs each fell from 62 to 28. Traced runs do not
enter the timing results. Host load and unit boundaries vary, so the
earlier two-compiler experiment is a separate observation.

| Test build | Earlier Lustr / new Lustr | SDK / new Lustr |
| --- | ---: | ---: |
| Public cold | 1.81× (1.53–2.10) | 0.59× (0.51–0.69) |
| Public edits | 0.94× (0.88–0.99) | 0.58× (0.52–0.64) |
| Platform cold | 1.07× (0.98–1.16) | 0.58× (0.53–0.62) |

Ratios divide total times. Approximate 95% intervals use 20,000 paired
bootstrap samples. Resample entire public workspaces or private triples
with replacement, keeping all three compiler times together and all
edits from one workspace together. For each row use Python
`Random(20261227).choices` to draw the original number of blocks for
each sample, first for the earlier Lustr ratio and then for the SDK ratio.
Take sorted indices 499 and 19,499. Six public workspaces give limited
information about run-to-run variation. The private comparison leaves
the size and direction of the change uncertain. The public edit cost
increased. A one-module change can now recompile neighboring functions.

### Installed package coverage

The [qualification record](evidence/native-verification-20261227/qualification-dadcd021.json)
for `dadcd021` reports 443 native tests, 109 default public tests and
73 capability probes passing. The driver-free package reported 67 passes
and 22 failures in the 89 installed tests. The same 22 test names failed
in the earlier experiment below. The test harness at `2a829afd` includes
the new module edit test and the four original async programs as a single
driver-free contract. Compiler implementation files are identical between
these two revisions. Changes after `dadcd021` cover fixtures, qualification
tools, tests and their source identities.

The [strict pairing](evidence/native-verification-20261227/pairing-dadcd021.jsonl.gz)
and [verified runs](evidence/native-verification-20261227/verified-dadcd021.jsonl.gz)
cover 36 and 60 requests respectively. The unchanged private project
again passed all 18 tests in each profile. Its library metadata check and
build both failed. The release trace recorded 26 ThinLTO units, symbol
stripping and no ELF static symbol table.

The Linux differential test had incorrectly classified a plain closure
containing an await as valid Rust. The independent SDK rejects it with
E0728. That source is now a negative case. An async closure is the valid
unsupported case. Both and the async trait case passed the default and
abort differential checks. The [public results checker](../../tools/qualify-capability-results.py)
pins the reviewed tree with the new negative async declaration. It also
checks the tree of all remaining entries against pristine Lust and the
original declaration script's digest. All 18 supported programs matched
the SDK. The 24 checker tests passed, including a changed mode, removed
input and attempted reclassification.

The compatibility package at `9a6512d4` includes the Rust driver.
Five of its initial 88 tests failed. Four had used free async functions to
exercise the mixed implementation. Those exact inputs now run with the
driver denied, before and after a body edit, with output compared to the
SDK. A generic async method exercises the separate mixed ABI, symbol,
debug and link assertions. The fifth test now reads the exact check
artifact reported by Cargo. A function body edit can leave the exported
metadata unchanged. Reuse must match byte equality, and renaming the
trait and changing its implementation must cause a new metadata read.
With the revised contracts the compatibility suite reported 89 passes
and zero failures. This includes the extra driver-free async test. It
does not establish independent coverage for the rest of the suite.

#### Earlier installed runs

At `89c0f9e8` the [test record](evidence/native-verification-20261227/async-89c0f9e8.json)
reports 442 native tests and 109 default public tests passing. The two
installed test runs covered all 87 cases normally marked ignored. The
focused run passed 20. The remaining run passed 45 and failed 22.
These are harness counts. Some cases return early without optional tools.

The failure names are in `test_results.wider.failed`. They include
unimplemented host procedural macros, unsafe and foreign calls, metadata
for generic libraries, transitive archives and additional targets. Some
tests also require the compatibility driver or a specific split of work.
For example, `ordinary_cargo_compiles_a_native_function_with_rust_async_code`
printed the expected 42, then found 20 native symbols where the mixed
build expects one. That failure remains in the total.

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

The [latest run](#branching-countdowns-and-nested-futures) also covers frame
transitions and branching countdowns. The following results describe the earlier packages.

The [batching proof record](evidence/native-verification-20261227/batch-decisions.json)
includes the checks below and two additional production functions.
The pinned Verus run reported 22 verified obligations and rejected 10
mutated programs. For debug test builds, the [unit builder](../../compiler/native/src/driver/release_c.rs)
can group adjacent small LLVM units before naming, fingerprinting or
compiling them. This avoids repeated Clang startup and helper parsing.
An explicit unit target or cap keeps the original cuts. The new grouping
does not apply to regular executables, libraries or optimized test builds.

The harness inserts preconditions and postconditions into the actual
[batching functions](../../compiler/native/src/driver/test_batch.rs).
For each positive-weight, nonempty input with a consistent buffer,
`push` preserves the order and contents of previously emitted groups.
It either appends the input to the buffer or flushes the buffer and starts
the next group. A unit at or above the limit goes straight to the output,
after any pending group. The buffered byte count stays within the cap
without integer overflow. `finish` emits any remaining buffer exactly once.
Reversing the append order or changing the limit comparison from `>=`
to `>` violates the postconditions.

This proof assumes the caller supplies valid weights and groups. The
caller sums LLVM and helper text lengths with checked addition. A C-only
group or a sum that overflows receives the maximum weight. The proof
does not establish that the group inventory contains every function,
that the estimated size predicts compilation time, or that emitted
machine code, debug records and cache hits are correct. The
[installed test](../../tests/compiler_contract.rs) checks a separate
failure and repair across modules and reads the repaired executable's
line table.

The [earlier decision record](evidence/native-verification-20261227/decisions.json)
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
| `89c0f9e8` | 1.004× (0.954–1.060) | 0.952× (0.916–0.989) | 6.54× | 10.95× |

At `89c0f9e8`, Lustr minus Lust ranged from −0.27 to +0.22 ms for
checks and +0.08 to +0.68 ms for builds in the paired 95% intervals.
The edited build was slower than Lust in this sample.

At `f252e12b`, the paired 95% intervals for the difference in time per
request (Lustr minus Lust) were −0.26 to +0.13 ms for checks and −0.43
to +0.01 ms for builds. Both include zero. The intervals are conditional
on this workload, its caches and this host.

The first revision proves guarded unsigned division. The second adds signed
guards and independent assertions. The first two refused incremental
`panic=abort` binary links in the installed bool and char control. The third
accepts that Cargo profile and exercises both cache settings. This failure
was outside the timed default-profile workloads. The first three failed the
strict independent async gate. The fourth passed.

In an independent test of a different, unmodified project, the `f252e12b`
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
| `89c0f9e8` | 31.74 / 54.66 ms | 1.73× | 97.27 / 99.55 ms | 1.03× |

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
| `89c0f9e8` | [Package](evidence/retained-cargo-20261226/optimized-89c0f9e8.json) · [Direct](evidence/retained-cargo-20261226/direct-89c0f9e8.jsonl.gz) · [Cargo](evidence/retained-cargo-20261226/commands-89c0f9e8.jsonl.gz) | [Three modes](evidence/native-verification-20261227/compare-89c0f9e8.json) · [Records](evidence/native-verification-20261227/compare-89c0f9e8.jsonl.gz) | [Async and records](evidence/native-verification-20261227/async-89c0f9e8.json) · [ABI](evidence/native-verification-20261227/abi-89c0f9e8-release.json) · [Trace](evidence/native-verification-20261227/campaign-89c0f9e8.json) |

## Checked module inputs

[Guard inference at aba506e1](evidence/native-verification-20261229/inference-aba506e1.json)
uses the checked body to decide whether supported guarded arithmetic can
be published. Only an explicit verification request can authorize proof
imports. [Module checks at 45d73285](evidence/native-verification-20261229/modules-45d73285.json)
record the file identity, input path and digest for each loaded child alongside
the root source digest. The evidence includes the exact check record and
the outputs of both native and independent Rust consumers before and after
editing only a module. The ordinary record still reports `backend_verified: false`.

These records cover scalar functions in first-level file modules, including
public and private modules and root reexports. Nested trees and general
generic templates remain open. Input digests permit a separate comparison
with the observed Cargo dependencies. They do not authenticate the log or
authorize imports in a new compiler process.

## Generic transfers

Lustr can retain a checked free function that returns its input or moves
all inputs into a named record, tuple or fixed array. The template checker
runs with rigid type parameters. After borrow checking, it follows the lowered moves through
temporaries to their final fields. A live drop, branch, call, copy, missing
input or unmodeled operation prevents this representation. A cleanup edge
on an empty destination or a moved-out local has no destructor to run.
Replayed checks carry the same transfer under the template's existing
source and read validation.

The writer emits generic parameter definitions, the implicit Sized
predicates, the signature and optimized Rust MIR. The native reader
checks them together before specializing the moves in the calling
function. The transfer order participates in the caller's dependency
fingerprint. Arguments are evaluated in source order before moves are
assigned to fields. The installed test
`cargo_native_generic_transfers_specialize_checked_moves_in_both_readers`
exercises separate and embedded metadata, the independent SDK, a
body-only edit, rejected programs and repair.

`cargo_native_structural_transfers_preserve_typed_move_order` exercises
heterogeneous tuples, singleton tuples, a by-value non-Copy input and
a reordered array in both readers. The decoder checks the aggregate
kind in MIR, each destination's type, the array element type and the
exact number of operands. It rejects a move permutation that would
populate a field with the wrong type. A change to the move order alone
invalidates callers. The purity tests also reject an unused generic
argument whose destructor may run.

For a library containing such definitions, `--lustr-verify=pure`
requires the linear transfer checker and emits `lustr-purity-v2` with
scope `scalar-ir-and-linear-transfers`. Each witness names a function,
the input count and the argument slot for each destination, in field
order. A normalized transfer counts as one block. Scalar-only providers
continue to emit v1. The ordinary checked-body count excludes template
replay. A log alone grants no permission to import an artifact.

A method can also consume a generic record by value and move all
its fields to the result. The checker requires a single receiver with
no custom destructor, a complete permutation of its declared fields,
and no remaining live input. For one field the result is that field's
type. For multiple fields the result is a tuple in the checked order.
The independent metadata decoder checks the local number, projection,
field index, substituted type and shape. It rejects a field witness
attached to a free function.

A provider with such a method emits `lustr-purity-v3`. For a field
witness `inputs` is one and `receiver_fields` supplies the permutation
length. For example, `Joint::into_targets` can move two fields in the
order `[1, 0]`. Entries without this key still describe input moves.
blueFe checks the schema, owner, arity, permutation and agreement
between check and build. The installed test
`cargo_native_generic_field_moves_preserve_private_ownership_and_order`
compares the native and independent readers, edits and restores the
provider, and rejects repeated consumption and direct private access.
These checks do not certify the generated machine code.

The [Verus harness](../../tools/verification/publication/check.py) checks
the production inverse-map validator. Acceptance implies that all slots
are in range, no two destinations share an input and every input is
used. Separate controls remove the duplicate and range checks. This
proof assumes the input move sequence. The IR extraction, substitution,
serialization, backend and arbitrary generic Rust remain outside its
scope. The record keeps `backend_verified` false.

The [pinned run at `7665c564`](evidence/native-verification-20261229/publication-7665c564.json)
reported 35 verified checks across the harness and rejected 28 mutations.
The two move controls exercise the actual `linear_transfer` function.
The file records source and proof digests. It is a regression result and
cannot authorize a downstream build.

## Borrowed library inputs

At [`5880a5dc`](evidence/native-verification-20261229/borrows-5880a5dc.json)
Lustr emits Rust metadata for functions taking shared or mutable borrows
of supported scalar types. Each elided input has a separate late-bound
region. The reader checks the function type and signature binders, the
order of the regions and the mutability of each reference. It installs
the corresponding region signature in the same borrow checker used by
local calls.

For a supported single-field receiver, a method taking `&self` or
`&mut self` keeps the defining record identity. Its receiver follows the
ordinary method adjustment and two-phase borrow rules. The tests exercise
`t.combine(t.read())`, capture by a closure, conflicting access and a use
after a consuming call. Separate checks edit the provider and compile the
same consumer with an independent SDK against the emitted metadata and
archive. These cases do not cover arbitrary named lifetimes, returned
references, generic methods or the ABI of general aggregates.

The same test run exercises fixed-length array constants, including
empty arrays, repeats and negative integers. Check and build consumers
reject incompatible element types, lengths and visibility changes.
The compiler still refuses array constants and reference loads under
the scalar purity contract. The [Verus run](evidence/native-verification-20261229/publication-5880a5dc.json)
covers 35 obligations in the existing publication and transfer harness
and rejects 28 mutations. It does not prove the new reference lowering.

## Integer callbacks and C exports

The exclusive Linux x86-64 library path keeps the calling convention on the
function item, its pointer coercions and the imported signature. A direct
`extern "C"` signature currently accepts 32-bit and 64-bit integer arguments
and results. Exporting a public root function with `#[unsafe(no_mangle)]`
preserves the symbol name and still observes `forbid(unsafe_code)`. The
compiler rejects a possible panic across a C export when it cannot provide
the required termination behavior.

For a call through a function pointer parameter, completion checks the
origin of the lowered callee and the number of uses of each parameter.
The LLVM backend emits an indirect call. An integer signature alone gives
no guarantee about effects. The pure verifier rejects the unconstrained
callback before issuing a certificate.

The [installed contracts](../../tests/compiler_contract.rs) exercise ABI
changes in both directions, call the provider through the independent SDK
and Lustr, and inspect the archive symbol. The original five-package
foreign-function workspace also checks C literal byte views. Direct
`to_bytes()` and `to_bytes_with_nul()` views preserve the exact literal
bytes, and an immutable literal length or emptiness query folds during
lowering. General CStr values, foreign declarations, variadic signatures
and arbitrary panic boundaries remain open.
