# Retained Cargo integration candidate, December 26

Base `3a8d2c63`. This is a development record. Previous qualification and performance results apply to their original sources.

The [December 27 follow-up](native-verification.md#generic-records-and-sequential-suspension)
records sequential async execution, generic record imports, inherent methods and
the outstanding limits on full libraries.

## Dependency repair

The native and metadata SDK manifests required incompatible exact versions of serde_json and sha2. The native root now uses the same object 0.41 typed ELF API, serde_json and sha2 as the shared artifact code. Both roots use the same pinned Unicode normalization as the declared Rust source. The macro components keep the versions in their checked-in locks and the donor’s dependency graph. The reviewed metadata dependency set removes generic-array and version_check. No new package names or compiler services are added.

Verify with frozen Cargo metadata on all six manifests, the source and negative provenance controls, metadata encoder tests and qualification archive tests. These controls establish dependency consistency and source identity. They do not qualify compiler coverage or speed.

## What now compiles independently

The Linux x86-64 native path accepts multiple renamed scalar leaf dependencies.
The resolver sees Cargo aliases. The serializer sees declared crate identities and
only the set reached by completed call edges. The reader decodes each leaf once.
Both metadata-only and linked artifacts compare the dependency context in addition
to the native generation. A body-only provider edit can reuse the consumer's
checked bodies and objects while requiring a new crate hash in its metadata.
The previous check cache incorrectly kept the old hash in this case. The regression
test reproduced a missing transitive provider before the fix.

The supported associated-type family has a concrete nongeneric unit receiver
and one lifetime. The checker now retains a repeated receiver outlives predicate
on the assignment and proves it under the implementation header. The serializer
records the implementation's own lifetime slot and the reader checks the clause
against the receiver. Changing a borrowed integer from u32 to u64 must break
the unchanged u32 consumer. The installed contract requires the independent
SDK to read the metadata, reject the changed type, link the repaired archive and
agree on executable output. General higher-ranked normalization and arbitrary
where clauses remain open.

## Work observations and controls

* `LUSTR_DENY_RUST_DRIVER=1` refuses entry into the complete driver in the host
  component, including the metadata helper. It never converts a compiler failure
  into a successful request. An independent SDK reader runs outside the candidate.
* `LUSTR_WORK_PATH` appends one JSON record per observed compiler operation.
  Use a fresh, absolute path. Native records count the existing checked worklist
  and separate re-emission worklist. These counts do not measure the number of
  LLVM functions in downstream object groups. A rejection can precede native
  work reporting. Consult entry and compiler diagnostics together.
* Metadata requests take observation settings from the current caller, including
  on a daemon reused by another client. The reader retains a bounded set of exact
  artifact digests for which the pinned compiler reported local trait implementations.
  The reader and its receipt are revalidated. Errors and graph-dependent decisions
  are never cached. A hit only saves a metadata query. The consuming Rust driver
  still owns the unrepresented request.
* The optional constructor flag `--parallel-components` runs three independent
  Cargo builds with two jobs each. Use a host with enough memory. Debug Cargo
  executable builds use a 32 KiB estimated function group cap. A single large
  function can exceed the cap. Explicit overrides, optimized configurations and
  test builds keep their existing settings.

## Reproduction

Build from a clean committed checkout with the pinned SDK, TinyCC and the
upstream Lust tree available to the candidate guard. Use new output paths.
Set `TOOLS` to an existing scratch directory, `SDK` to the SDK root, `TCC` to the TinyCC installation, and `OUT` to a
new directory outside the checkout. Prime all six lockfiles as in Compiler set.

```sh
"$SDK/bin/rustc" --edition=2024 tools/build-native-toolchain.rs -o "$TOOLS/build-lustr"
"$TOOLS/build-lustr" "$PWD" "$SDK" "$TCC" "$OUT" --release --parallel-components
python3 tools/test-retained-cargo-work.py --package "$OUT/toolchain" --output "$OUT/work.jsonl"
```

The blueFe pairing runner in `tools/bluefe-lustr-pairing.py` checks the
source revision, tree, package digests and SDK. Use its local integration branch
with this candidate. Its strict async workload remains a replacement gate.
A compatibility pass with a driver entry fails it. Driver-free projection and
isolated solver dependencies establish different facts. The pinned next solver
still needs an interner and inference delegate over the live native program.

## Local results on x86-64 Linux

The [paired identities](evidence/retained-cargo-20261226/pairing.json) bind the
clean development package at `93d225b2` to blueFe `c36beadf400d`. The archive
and public entry guards passed. The native suite passed 432 tests at
`fdb254f1`. The development package passed 65 installed contract tests,
including a new test that replaces a dependency with a different implementation
and then with a scalar-only dependency. Its public root test runs also passed.
The [process trace summary](evidence/retained-cargo-20261226/planning.json)
records the Cargo and tool-hashing processes actually launched by the planner.
This test uses a query-only spy and an independently traced daemon.

In the [four application replays before the cache change](evidence/retained-cargo-20261226/projects-3.json)
and [after it](evidence/retained-cargo-20261226/projects-6.json), the same four
pinned project archives each underwent clean, no-op, edit and revert checks with
the SDK and Lustr. Each edited library rebuilt once. On three projects, both edit
and revert saved a separate metadata-reader driver entry. The fourth already
used a single driver. All four still invoked the full compiler for the crate.
The public record omits project names, paths, private source edits and dependency
identities. The coordinator retains those locally. The earlier work trace named
the metadata-only backend callback `link`. The newer trace distinguishes
`metadata` from a real link.

The [optimized package](evidence/retained-cargo-20261226/paired-build.json)
was built from `fdb254f1` before the metadata reuse change. Its [work counts](evidence/retained-cargo-20261226/work-5.json)
cover one, 512 and 2,048 helpers with the driver disabled. A private edit,
including a change in source width, rechecked a single function in each case.
The [development package at 93d225b2](evidence/retained-cargo-20261226/work-6.json)
passed the same 36 operations after metadata reuse landed. The complete build
can still compile a larger object group and link a binary.

The [204 Cargo observations](evidence/retained-cargo-20261226/paired-edits.jsonl)
include cold, no-op, 12 same-width edits, wider edit, invalid edit and repair.
The two compilers alternate order and have separate caches and targets.
Each successful build ran and produced the expected integer. The plain 512-helper
check medians were 32.0 ms for Lustr and 95.7 ms for the SDK. Build medians were
257.8 and 194.7 ms. The async 512-helper cases were slower in both operations and
used the Rust driver even though the linker retained the native helper symbols.
This was a shared host with other work running. The timings are diagnostic.
These Cargo timings have no matched pristine Lust arm or overall performance qualification.

To repeat the diagnostic with the matching package, copy
[the runner](evidence/retained-cargo-20261226/paired-edits.py) to an empty short
directory, create `cargohome` there and symlink `pkg` to the constructor output.
Export `SDK` and run the following from that directory.

```sh
python3 paired-edits.py local 12 plain/512/dev mixed/512/dev mixed/1/dev > paired-edits.jsonl
```

## Direct compiler comparison

The [direct runner](evidence/retained-cargo-20261226/direct.py) measured the
optimized package above against both pinned pristine Lust executables and the
pinned Rust SDK on a shared Linux host. This bypasses Cargo and uses the
direct command's artifact settings. Do not compare these absolute times with
the Cargo default debug timings. Each program calls 512 integer helpers.
Each compiler saw the same source bytes and changed one literal per edit.
Check and build used separate worker directories. The Lustr host driver was
forbidden. Every successful build executed and matched an independent integer
calculation. All three tools rejected the type error and recovered.

The [738 observations](evidence/retained-cargo-20261226/direct.jsonl.gz)
include cold requests, no-ops, edits, rejection and repair. All six invocation
orders ran ten times per operation. The [summary](evidence/retained-cargo-20261226/direct-summary.json)
uses 20,000 bootstrap draws of ten paired six-order blocks with replacement.
Ratios divide total reference time by total Lustr time. Times are milliseconds.
The 95% intervals are conditional on this workload and host.

| Body edit | Median Lust | Median Lustr | Median Rust | Lust / Lustr 95% | Rust / Lustr 95% |
| --- | ---: | ---: | ---: | ---: | ---: |
| Check | 11.54 | 14.55 | 80.36 | 0.811–1.448 | 3.745–6.301 |
| Build | 14.71 | 13.76 | 138.98 | 0.938–1.260 | 7.977–10.156 |

The [near-Lust policy](practical-performance.md) requires a lower bound of at
least 0.9091 for both operations. The check interval crosses this threshold.
Lustr beat the incremental Rust SDK on this limited input, with
insufficient evidence for near-Lust performance across both operations.
The complete compiler and other profiles remain unqualified.

For a local repeat, copy the direct runner beside the same `pkg` symlink in
a fresh short directory. Export `SDK` and `PRISTINE` as the pinned installation
roots. Run `python3 direct.py warm 60 > direct.jsonl`. The runner also creates
`subset-warm/summary.json`.

## Installed debug follow-up at 6b98dbc3

An unchanged command-line target from a private project checked successfully
but failed to build with default debug information. The native emitter could
not describe `std::iter::Skip<std::env::ArgsOs>`. For iterators with tuple
storage, the emitter now reads the existing iterator field descriptors,
type arguments, scalar types and concrete layout. DWARF describes the Rust
adapter and its native field offsets. Iterators with their own runtime storage
and fields needing additional type construction still require separate support.

The [public regression](../../tests/compiler_contract.rs) runs an argument
iterator and nested range adapters after an edit, with the driver forbidden.
It checks runtime results and inspects the linked DWARF. The
[private target replay summary](evidence/retained-cargo-20261226/binary-7.json)
records an additional real binary, separate from the four library targets.
The installed compiler and SDK received identical source and default Cargo
development options. The command's workspace has no tracked lockfile. The
replay generated one offline in a disposable source archive, preserved its
contents, and used frozen check, build and run requests.

Each valid body edit rechecked a single function in the same retained worker
for check and build. No-op requests entered no compiler. Invalid input failed
on both compilers and preserved the last valid executable. The repaired program
and the two edited versions produced exactly the expected output, including
the full file contents and refusal to replace a preexisting file. A separate
test command built the harness. The target declares zero tests. The host DWARF
verifier reported four duplicate filename warnings and no errors for Lustr.

[blueFe paired this package](evidence/retained-cargo-20261226/pairing-7.json)
with its protected source and the same SDK. Its cross-crate associated lifetime
example passed independently. Its cold async build still attempted to enter
the Rust driver and failed under denial. The [original library replays](evidence/retained-cargo-20261226/projects-7.json)
still require that driver. The new successful binary does not change their
outcomes. This version has no release-speed qualification.

At this revision the 432 native tests, 106 regular public tests and all
66 separately invoked installed-package tests passed. Two ignored signal
fixtures in the regular suite were excluded. Several compatibility tests
deliberately use a Rust driver. Independent coverage is reported separately.
The blueFe source guard and its drift test passed, as did the 21 pairing,
project replay and solver isolation controls. These are local Linux results.

## Debug compilation and local projections at 1393a578

The earlier 512-helper Cargo run spent longer building with Lustr than with
the SDK. Two separate costs showed up when inspecting the emitted LLVM and
the processes spawned on a body edit.

* The debug compiler compiled C wrappers for functions called only through
  their native LLVM symbols. The emitter now consults current and retained
  references across the program. Groups without C callers, helpers, glue,
  copies, entry points or trampolines can go straight to an object. A changed
  pointer use restores required adapters, even in an otherwise unchanged group.
  The compiler reuses its worker pool and skips speculative prefetch by default
  for small development builds. Explicit prefetch settings still apply.
* A call chain repeated all prior local variable declarations at each normal
  continuation. For 2,048 calls, a clean build at `eb6ee1e9` hit the 120-second
  timeout. Its main LLVM input had 2,100,225 declarations for 2,049 locals.
  The first fix still repeated declarations when unwind blocks appeared between
  normal successors in emission order. Now a sole normal predecessor can pass
  on the unchanged prefix of live slots and lexical scopes. Joins rebuild the
  scopes. Cleanup blocks never inherit the normal debug locations.

The [development observations](evidence/retained-cargo-20261226/debug-groups.json)
record the original timeout, an unsuccessful first attempt and the corrected
run. The same generated source produced 2,049 declarations in 1,861,217 bytes
of main LLVM input. The main object had all 2,049 named local variables. The
linked executable passed LLVM debug verification with four duplicate filename
warnings. A separate driver-denied run passed the original 36 operations at
the original timeout. These scratch runs used a locally built native compiler
and entry during development. The elapsed times are single observations on a
shared host. They cannot establish release performance.

For ordinary host discovery the installed entry embeds the default cfg output
of its verified native compiler. The request still validates target, stdin and
other flags before writing any results. Queries with explicit cfg arguments
use the native parser. The installed entry test relocates just that executable,
compares its default facts byte for byte with the resolver and verifies that a
custom request fails when the required resolver is absent.

The same concrete reference family now works in a local function signature.
The collector visits type-only associated assignments once before resolving
function signatures. The projection uses the actual trait, receiver, assignment
binder and caller region. The impl checker still checks the associated bounds
and receiver obligations. The retained test checks declaration order, provider
changes, lifetime escape, missing impl, arity, repair and execution. Shared
references to booleans and characters also round-trip through Cargo provider
metadata and an independent SDK reader. The combination of stub archive and
sidecar metadata constitutes the build dependency on this Cargo profile.

The general solver adapter, async lowering and independent mixed project
compilation remain open. The driver-denied blueFe async case at `eb6ee1e9`
exited 101. The projection case passed. Earlier compatibility measurements
remain separate from independent coverage.

The native suite at `1393a578` passed all 435 tests. Six targeted contract
tests passed on the development compiler, including the local reference family.
The preceding installed development package at `898555b4` passed 106 public tests
and all 69 installed tests. Those totals include compatibility paths. Both the
installed package and the later scratch compiler passed the same private binary
replay against the SDK, including invalid edits and executable preservation.
The four library cases and general Rust coverage remain separate gates.

## Optimized measurements at 1393a578 and implementation identity work at f528220a

The clean optimized compiler at `1393a578` passed all 36 native Cargo operations.
The cold 2,048-helper build finished in 2.041 seconds on this run, inside the
original 120 second limit. It also passed the unchanged multi-file command
replay and its debug verifier. The strict async build still asked for the full
driver. The development package at `defe65bc` passed 106 ordinary and 70
installed tests. All four changed project libraries still entered the driver.

The [optimized results](evidence/retained-cargo-20261226/optimized-1393a578.json)
include hashes of the uncompressed [Cargo records](evidence/retained-cargo-20261226/commands-1393a578.jsonl.gz)
and [direct commands](evidence/retained-cargo-20261226/direct-1393a578.jsonl.gz).
Run [compare-debug.py](evidence/retained-cargo-20261226/compare-debug.py) from
an empty short directory with arguments `512 18`. Set `BEFORE` and `AFTER`
to the optimized toolchain roots at `fdb254f1` and `1393a578` and `SDK` to the
pinned SDK. The direct runner above accepts a multiple of six edits, at least 60.
Its original 60-edit summary reproduced byte for byte after generalization.

| Cargo body edit | Prior Lustr ms | Lustr ms | SDK ms |
| --- | ---: | ---: | ---: |
| Check | 45.19 | 52.03 | 229.40 |
| Build | 558.52 | 419.36 | 636.52 |

These are medians of 18 edits per tool per operation on a shared Linux host.
The faster build coincided with a slower median check than the previous Lustr.
Lustr won 11 of 18 paired builds against the SDK. Separate direct commands
used 60 edits per operation with the artifact settings described above.

| Direct body edit | Lust ms | Lustr ms | rustc ms | Lust / Lustr 95% | rustc / Lustr 95% |
| --- | ---: | ---: | ---: | ---: | ---: |
| Check | 14.00 | 18.07 | 90.23 | 0.492–1.538 | 3.037–6.455 |
| Build | 28.78 | 28.86 | 343.34 | 0.829–1.195 | 8.259–12.100 |

Both lower Lust bounds miss the 0.9091 requirement. This single workload
does not establish release performance or overall Rust coverage.

The [pool trace](evidence/retained-cargo-20261226/pool-1393a578.json)
counts entries into `pool::run` in the optimized retained server. Each
element is the number of extra workers requested for a phase. It does not
measure how many workers actually ran. Each body edit of the 512-function
chain requested four phases in `def::impl_ids` despite the absence of any
impl blocks. Each phase asked for thirteen workers on this host.

At `f528220a` the checker schedules identity computation over actual impls,
indexes the resulting paths by the original item positions, and computes
the separate constant pass's paths only when an impl constant needs them.
Ordinals still follow source order. The sparse identity test covers no impls,
one impl, repeated headers, and moving a block across 512 free functions.
Changing the scheduling leaves the general solver and async integration open.

## Retained edit results and no_std macro visibility

The [optimized pool trace at f528220a](evidence/retained-cargo-20261226/pool-f528220a.json)
has zero impl identity phases on both edits of each operation, down from four.
The check edits requested no worker phases. Build edits still requested five.
The optimized package passed the 36 Cargo requests and the independent
multi-file binary replay. The debug package at `483dbd50` also passed 106
ordinary tests and all 70 installed contracts.

The [paired comparison](evidence/retained-cargo-20261226/impl-edits-f528220a.json)
isolates this change between two optimized Lustr builds on Linux x86-64.
The [780 samples](evidence/retained-cargo-20261226/impl-edits-f528220a.jsonl.gz)
use the 512-helper direct runner's source and flags, alternating order between
`1393a578` and `f528220a`. Each tool used its own worker and cache for each
operation. The driver was forbidden and each successful build ran against the
integer oracle. The 96 body edits per tool per operation gave these medians.

| Direct edit | Earlier wall ms | New wall ms | Earlier worker CPU ms | New worker CPU ms |
| --- | ---: | ---: | ---: | ---: |
| Check | 6.272 | 5.758 | 4.804 | 4.226 |
| Build | 14.072 | 11.964 | 10.619 | 9.869 |

The host load varied considerably between experiments. Use each paired
comparison on its own. Worker CPU time sums the live daemon threads from
Linux scheduler records. It excludes the direct client and external children.
This comparison gives no new ratio against upstream Lust or rustc.

At `16b5a92f`, the resolver shares the crate root's active, unrenamed
`extern crate alloc` and `extern crate std` bindings across no_std files.
The existing root item parser evaluates the selected cfg. Both flags enter the
expansion cache key and the saved environment used to re-expand edited files.
Module shadowing still blocks the corresponding built-in path.

The installed test `no_std_child_macro_tracks_the_crate_root_alloc_binding`
failed on `483dbd50` with L0802. The development compiler at the new source
and independent SDK agreed on eight states, including a changed child body,
disabled and renamed externs, shadowing and repairs. The successful cases ran
the test function. Native requests had the driver disabled. All 436 native
tests passed. This covers a construct encountered in an OS project. The whole
project still requires integration for its lint request and library semantics.

## Helper bitcode reuse and repeat measurements at 030596a0

An edit in a multi-file Cargo debug binary changed one line of LLVM IR.
The C translation unit containing the helper definitions and ABI adapters
remained byte-identical. Compiling it again produced the same bitcode.

The ordinary Cargo debug backend now caches that intermediate result
independently of the Rust IR. It keys the fully assembled C, compiler identity,
target, flags, path and source date epoch. It uses the existing cache and
eviction policy. Other build modes keep their prior compilation path. The
final object key and the digest of the bitcode linked into the IR still depend
on the actual inputs. Before compiling new bitcode, the worker unlinks any
previous cache hard link. The native regression changes IR, C, input path,
and flags. It also checks a cache-disabled edit, malformed C and repair.

On three observed warm body edits, the compiler went from one C-to-bitcode
invocation per edit to zero. All three still compiled their LLVM IR, ran
the link driver and linked the executable. The paired private binary replay
improved its build median but remained slower than the pinned SDK. This
is an open P9 gap. No project source or local path is included here.

### Matched measurements

Both optimized builds used the pinned SDK and pristine Lust at `240e08d9`.
Run the direct diagnostic with 144 edits per operation and the Cargo
diagnostic with `512 24`. The comparison orders rotate across all six
permutations. The direct resampling uses 20,000 draws of 24 complete
six-order blocks. Each compiler had separate caches and targets. Every
successful build ran against the output oracle. The Lustr driver-denial
control was enabled. These are medians on a shared Linux x86-64 host.
Compare tools within a run. Host load differed across runs.

| Direct edit | Lustr revision | Lustr ms | Lust ms | rustc ms | Lust / Lustr 95% | rustc / Lustr 95% |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| Check | 16b5a92f | 5.149 | 5.249 | 38.218 | 0.981–1.057 | 6.886–7.462 |
| Build | 16b5a92f | 10.971 | 10.956 | 115.408 | 0.982–1.127 | 9.946–11.219 |
| Check | 030596a0 | 6.406 | 7.137 | 48.225 | 1.051–1.243 | 6.515–7.405 |
| Build | 030596a0 | 14.117 | 14.464 | 145.005 | 0.932–1.121 | 8.345–9.793 |

Both paired lower Lust bounds exceeded 0.9091 on the final 512-helper
workload. Both lower Rust bounds exceeded one. The build interval still
includes equal speed with Lust. These numerical results apply only to
these operations, profiles and inputs. The full qualification campaign
and the independent mixed compiler remain open.

| Cargo edit | Lustr revision | Lustr ms | Earlier Lustr fdb254f1 ms | SDK ms |
| --- | --- | ---: | ---: | ---: |
| Check | 16b5a92f | 12.559 | 12.511 | 44.209 |
| Build | 16b5a92f | 86.218 | 130.942 | 121.472 |
| Check | 030596a0 | 22.449 | 23.817 | 79.361 |
| Build | 030596a0 | 145.144 | 213.983 | 179.056 |

* At `16b5a92f`, the [summary and package receipt](evidence/retained-cargo-20261226/optimized-16b5a92f.json)
  bind the uncompressed [direct observations](evidence/retained-cargo-20261226/direct-16b5a92f.jsonl.gz)
  and [Cargo observations](evidence/retained-cargo-20261226/commands-16b5a92f.jsonl.gz).
* At `030596a0`, the [summary and package receipt](evidence/retained-cargo-20261226/optimized-030596a0.json)
  bind the uncompressed [direct observations](evidence/retained-cargo-20261226/direct-030596a0.jsonl.gz)
  and [Cargo observations](evidence/retained-cargo-20261226/commands-030596a0.jsonl.gz).

The final native suite passed 437 tests. The public and installed suites
passed 106 and 71 tests respectively. The paired async request still
attempted to enter the complete Rust driver, which the strict test blocked.
