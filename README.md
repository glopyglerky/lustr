# Lustr

**Lustr's only goal is full Rust compilation as a rustc replacement, using Lust
for everything Lust covers and only the necessary upstream implementation for
the remaining work.**

Lustr preserves Lust's frontend, retained checked state and fast incremental
compilation. Complementary Rust support must connect to that compiler and
compose in the same unchanged program. The full Rust source remains in
[blueFe](https://github.com/glopyglerky/blueFe). Lustr imports justified slices
and their required dependencies, with pinned provenance and licenses.

**Full Rust without the Rust driver is still in development.** Set
`LUSTR_DENY_RUST_DRIVER=1` and use a fresh Cargo target directory to check which
compilations run independently. A [two-crate program](docs/compiler-set/native-verification.md#multiple-inherent-implementations)
imports a generic record, suspends twice and calls methods with the same
name on two different receiver types.
A [two-provider test](docs/compiler-set/native-verification.md#checked-constants-across-library-boundaries)
now checks both compile-time decisions and linked calls in development
and release builds. The [unchanged policy library at `498a1fea`](docs/compiler-set/evidence/native-verification-20261229/policy-60c15574.json)
passed 24 tests in its native test harness. Separate Cargo check and build
requests still fail on the provider's generic and generated declarations.

**Native compile-time verification is available for scalar Cargo programs.**
The [pure contract](docs/compiler-set/native-verification.md) checks function
effects, guarded signed and unsigned division and remainder, assertions,
termination including [branched countdowns](docs/compiler-set/native-verification.md#branching-countdowns-and-nested-futures), and the exact provider
bytes used across crates. It refuses unsupported operations. General Rust and full program correctness remain open.

## Numbers

### Cold and warm compilation compared with Lust and native Rust

On a Rust 2024 program with 512 called helpers, optimized Lustr built a
fresh executable in **235.69 ms** and rebuilt it after an edit in **28.53 ms**
at the median. These direct compiler measurements cover the common
subset. Each time cell gives **median / p95** in milliseconds. Speedup
divides the reference compiler's total elapsed time by Lustr's for the
same requests. A value above 1× favors Lustr.

| Direct request | Lustr ms | Lust ms | Native `rustc` ms | vs Lust | vs `rustc` |
| --- | ---: | ---: | ---: | ---: | ---: |
| Check fresh | 51.30 / 176.88 | 59.45 / 183.96 | 122.45 / 294.85 | 1.133× | 2.251× |
| Build fresh | 235.69 / 430.50 | 227.95 / 441.59 | 320.40 / 802.20 | 1.013× | 1.418× |
| Check after edit | 8.77 / 23.42 | 9.72 / 36.35 | 65.54 / 152.78 | 1.245× | 7.328× |
| Build after edit | 28.53 / 98.70 | 33.53 / 86.52 | 285.32 / 672.48 | 1.084× | 8.271× |
| Check unchanged | 7.26 / 25.95 | 8.42 / 23.02 | 52.09 / 94.03 | 1.195× | 6.166× |
| Build unchanged | 18.69 / 65.37 | 22.16 / 86.06 | 230.77 / 663.14 | 1.330× | 10.879× |

Lustr used less total time than both reference compilers on all six
operations. The fresh build illustrates why the choice of statistic
matters. Its median was higher than Lust's, and the interval for the
total-time ratio includes parity. Four of the six intervals against Lust
include parity. These direct requests used NVMe work directories on a
shared Linux host. They cover one program and exclude proof checking.

| Paired 95% bootstrap interval | vs Lust | vs native Rust |
| --- | ---: | ---: |
| Check fresh | 0.838–1.481× | 1.865–2.756× |
| Build fresh | 0.913–1.114× | 1.250–1.619× |
| Check after edit | 1.081–1.418× | 6.425–8.273× |
| Build after edit | 0.920–1.267× | 7.339–9.389× |
| Check unchanged | 0.933–1.504× | 5.229–7.131× |
| Build unchanged | 1.023–1.708× | 9.335–12.654× |

The previous [fresh](docs/compiler-set/evidence/native-verification-20261227/direct-cold-c93b06f5.json)
and [warm](docs/compiler-set/evidence/native-verification-20261227/direct-warm-c93b06f5.json)
measurements at `c93b06f5` favored Lustr on all six requests, with four
intervals against Lust including parity. The comparisons vary with load.

An earlier run at [`3fe85215`](https://github.com/glopyglerky/lustr/commit/3fe85215406dc8cb012fdb5c750c71e74413e8a8)
shows why the Lust comparison still needs replication. For the same
[fresh requests](docs/compiler-set/evidence/native-verification-20261227/direct-cold-3fe85215.json)
Lustr's build ratio was 1.074× against Lust and 1.425× against rustc.
On [warm requests](docs/compiler-set/evidence/native-verification-20261227/direct-warm-3fe85215.json),
Lustr took longer than Lust for edited and unchanged checks
(0.952× and 0.967×). The edited build ratios were 1.089× against Lust
and 7.916× against rustc.
Run the same replay command with `3fe85215` to verify this sample.

At [revision 5cadcf02](https://github.com/glopyglerky/lustr/commit/5cadcf02195a831d1ea5e4d31a257908e4d71f6e)
the [fresh build](docs/compiler-set/evidence/native-verification-20261227/direct-cold-5cadcf02.json)
ratios were 1.067× against Lust and 1.317× against rustc.
The 95% interval against Lust spans 0.935–1.203×, so either compiler
could be faster on fresh builds. For [edited builds](docs/compiler-set/evidence/native-verification-20261227/direct-warm-5cadcf02.json)
the ratios were 1.282× and 7.237×. Replay this sample with the same
command and revision 5cadcf02.

On [f27bb8d4](https://github.com/glopyglerky/lustr/commit/f27bb8d4794b28e7c8addc7b5d8cc6e169971f92),
the [fresh build](docs/compiler-set/evidence/native-verification-20261227/direct-cold-f27bb8d4.json)
ratios were 0.966× against Lust and 1.223× against rustc.
The [edited build](docs/compiler-set/evidence/native-verification-20261227/direct-warm-f27bb8d4.json)
ratios were 1.033× and 7.622× respectively. The 95% intervals against
Lust include parity on five of six operations. Only the unchanged
build interval lies entirely above parity. Replay with `f27bb8d4`.

An earlier run on the same shared host used [revision d4271062](https://github.com/glopyglerky/lustr/commit/d4271062435c09eed05e243bbab020f0f48de8cf).
The [fresh build](docs/compiler-set/evidence/native-verification-20261227/direct-cold-d4271062.json)
took 487.91 ms at the median versus 473.67 ms for Lust and 640.00 ms
for rustc. By total time the ratios were 1.150× and 1.526×. The
[edited build](docs/compiler-set/evidence/native-verification-20261227/direct-warm-d4271062.json)
took 40.78 ms at the median, with ratios of 1.172× and 9.012× by total
time. All six totals favored Lustr. Five of the six intervals against
Lust included parity. Replay with `d4271062` and the accompanying
[cold](docs/compiler-set/evidence/native-verification-20261227/direct-cold-d4271062.jsonl.gz)
and [warm](docs/compiler-set/evidence/native-verification-20261227/direct-warm-d4271062.jsonl.gz) requests.

Compare the previous [fresh](docs/compiler-set/evidence/native-verification-20261227/direct-cold-60c15574.json)
and [warm](docs/compiler-set/evidence/native-verification-20261227/direct-warm-60c15574.json) runs on the same shared Linux x86-64 host.
Load varies across runs, so these measurements cannot isolate the
effect of a specific change.

The earlier package at `920333f5` has separate
[fresh](docs/compiler-set/evidence/native-verification-20261227/direct-cold-920333f5.json),
[warm](docs/compiler-set/evidence/native-verification-20261227/direct-warm-920333f5.json)
and [verified Cargo](docs/compiler-set/evidence/native-verification-20261229/verified-cargo-920333f5.json)
records.

The [fresh](docs/compiler-set/evidence/native-verification-20261227/direct-cold-97b998bb.json)
and [warm](docs/compiler-set/evidence/native-verification-20261227/direct-warm-97b998bb.json)
results at `97b998bb` favored Lust on fresh and unchanged builds.
The [verified Cargo run](docs/compiler-set/evidence/native-verification-20261229/verified-cargo-97b998bb.json)
on that package favored stock Rust in all three phases.

The [benchmark](docs/compiler-set/evidence/native-verification-20261227/direct-workers.py) rotates all six compiler orders
for [Lustr `08fa7e7f`](https://github.com/glopyglerky/lustr/commit/08fa7e7f3ceebc043e4c7ffb82f81b4dd3dfa40d),
[Lust `240e08d9`](https://github.com/t3dotgg/lust-lang/tree/240e08d91d4aed0299639f6f11fd522912b248f9)
and `rustc 1.102.0-nightly` (`5b7b37aef`). Each [cold row](docs/compiler-set/evidence/native-verification-20261227/direct-cold-08fa7e7f.json)
uses 60 fresh work directories and compiler sessions with filesystem
caches left intact. Each [warm row](docs/compiler-set/evidence/native-verification-20261227/direct-warm-08fa7e7f.json)
uses 144 requests with retained workers and incremental rustc. All enable
overflow checks, debug assertions and unwinding. Executable output is
checked outside the timer. Download the raw [cold](docs/compiler-set/evidence/native-verification-20261227/direct-cold-08fa7e7f.jsonl.gz)
and [warm](docs/compiler-set/evidence/native-verification-20261227/direct-warm-08fa7e7f.jsonl.gz) requests.

To check the numbers without running any compiler, use the
[replay script](docs/compiler-set/evidence/native-verification-20261227/replay-direct.py)
with Python 3.11 or later. It checks the request order, program results,
rejection and repair history and recomputes all six rows, resampling
blocks of six that contain every compiler order.

```sh
python3 docs/compiler-set/evidence/native-verification-20261227/replay-direct.py 08fa7e7f
```

### Nested async builds

A [two-suspension example](docs/compiler-set/evidence/native-verification-20261227/nested-futures.py) exposed repeated work
while inferring a closure's return type. The median fresh build fell from
**1065.74 ms** at `dfa29490` to **164.02 ms** at `b71c5567`.
That is a 6.52× speedup by total time. Native rustc took **113.87 ms** at
the median. With retained workers disabled, each compiler built the program
12 times. The [measurements](docs/compiler-set/evidence/native-verification-20261227/nested-b71c5567.json) include only
build time. Every executable matched the expected polling sequence, value
and destructor order. Lust has no result for this workload.

### Warm Cargo edits

These earlier runs use Lustr `89c0f9e8`. The default development profile
includes debugging information and Cargo artifact work. Each row uses 24 edits per compiler. The async case changes
a literal after a typed await and keeps the provider fixed. Each build must
produce the new result. Lust has no corresponding Cargo data in this run.

| Workload | Command | Lustr median | Native Rust median | vs `rustc` |
| --- | --- | ---: | ---: | ---: |
| 512 helpers | `cargo check` | 11.71 ms | 39.44 ms | 3.33× |
| 512 helpers | `cargo build` | 63.70 ms | 98.03 ms | 1.55× |
| Async record consumer | `cargo check` | 37.90 ms | 91.86 ms | 2.18× |
| Async record consumer | `cargo build` | 194.37 ms | 219.42 ms | 1.11× |

The [helper requests](docs/compiler-set/evidence/retained-cargo-20261226/commands-89c0f9e8.jsonl.gz) and
[async record results](docs/compiler-set/evidence/native-verification-20261227/async-89c0f9e8.json) cover different programs.
On a separate private [multi-file project](docs/compiler-set/native-verification.md#optimized-package-comparisons),
the ratios were 1.73× for checks and 1.03× for builds.

Reparsing just the edited async function improved check speed by **1.34×**
and build speed by **1.02×** in a [paired comparison of two Lustr revisions](docs/compiler-set/native-verification.md#async-edit-speed).

### Cargo test builds

Lustr reuses compiled helper code across debug test builds. On a
[32-module library](docs/compiler-set/evidence/native-verification-20261227/test-helpers.py),
edited test builds took **20.2% less total time** than the earlier
optimized Lustr package. Fresh builds took about 4% longer. **Native Rust
remained faster on all three test workloads.** Times are medians in milliseconds.
Ratios use total elapsed times as above.

| Default test profile | Lustr `b71c5567` | Lustr `dadcd021` | Native `rustc` | vs prior Lustr | vs `rustc` |
| --- | ---: | ---: | ---: | ---: | ---: |
| 32 modules, cold | 276.91 | 274.33 | 151.22 | 0.96× | 0.59× |
| 32 modules, edited | 119.52 | 151.10 | 86.48 | 1.25× | 0.73× |
| Platform library, cold | 929.82 | 987.37 | 579.82 | 1.06× | 0.64× |

The [public comparison](docs/compiler-set/evidence/native-verification-20261227/test-helpers-b71c5567.json) includes six
fresh builds and 48 edits per compiler. The [private platform comparison](docs/compiler-set/evidence/native-verification-20261227/platform-tests-b71c5567.json)
includes 18 fresh builds per compiler. Each platform binary passed all 19
tests. Only compilation and Cargo artifact work were timed. Both Lustr
packages exclude the Rust driver. A compatibility test run shared this host.

### Cargo with proof checks enabled

A separate workload has 128 helpers that each divide under a guard.
Each row compares 48 warm edits in three modes. The times are medians.
Only verified Lustr checks the pure contract and records a proof. The
last column divides total native Rust time by total verified Lustr time.

| Command | Lustr | Verified Lustr | Native `rustc` | Verified vs `rustc` |
| --- | ---: | ---: | ---: | ---: |
| `cargo check` | 12.81 ms | 13.14 ms | 33.60 ms | 2.63× |
| `cargo build` | 86.00 ms | 59.49 ms | 80.10 ms | 1.34× |

Verified checks took 0.7% more total time than ordinary Lustr checks.
Verified builds took 70% of ordinary Lustr's total build time in this
sample. These measurements do not establish a general speed benefit
from verification or [overall performance](docs/compiler-set/exclusive-coverage-contract.md).
See the [verification comparison](docs/compiler-set/evidence/native-verification-20261227/compare-89c0f9e8.json)
and [raw requests](docs/compiler-set/evidence/native-verification-20261227/compare-89c0f9e8.jsonl.gz).

### Cross-crate Cargo builds with verification

The two-crate blueFe workload calls a policy function from a client. The sole edit changes
the provider's limit from 80 to 81. Times include Cargo, compilation,
artifact publication and, for verified builds, the pure checks and proof
log. All three lanes ran the resulting executable outside the timer.

| Build | Lustr | Verified Lustr | Native `rustc` |
| --- | ---: | ---: | ---: |
| Fresh | 1,206.41 ms | 1,726.49 ms | 447.90 ms |
| Edited provider | 435.70 ms | 629.46 ms | 397.92 ms |
| Unchanged | 43.21 ms | 41.74 ms | 46.55 ms |

Each cell is the median of six runs, one per compiler order, on a shared
Linux x86-64 host with other builds running. Fresh runs start with empty
targets and separate workers. Only verified Lustr checks the pure contract.
An unchanged Cargo build can reuse artifacts without invoking the compiler.
The ratio of stock Rust to verified Lustr median time was
0.259× fresh, 0.632× after a provider edit and
1.115× unchanged. These six samples per operation cannot isolate proof cost.
Stock Rust was faster for fresh and edited builds. Verified Lustr was
faster on unchanged requests, where Cargo can skip compiler work.
The [54 observations](docs/compiler-set/evidence/native-verification-20261229/verified-cargo-08fa7e7f.json)
and [runner](docs/compiler-set/evidence/native-verification-20261229/verified-cargo.py)
cover the optimized native package at `08fa7e7f`. Stock Lust has no
equivalent Cargo measurement here.

The [d4271062 run](docs/compiler-set/evidence/native-verification-20261229/verified-cargo-d4271062.json)
recorded verified Cargo medians of 1,571.13 ms fresh, 908.81 ms after
a provider edit and 46.82 ms unchanged. Stock rustc recorded 818.92 ms,
588.30 ms and 44.57 ms. The direct compiler advantage did not carry
over to the verified workspace in any of these phases.

The [earlier c93b06f5 sample](docs/compiler-set/evidence/native-verification-20261229/verified-cargo-c93b06f5.json) is also available.
The [verified Cargo run](docs/compiler-set/evidence/native-verification-20261229/verified-cargo-3fe85215.json)
at `3fe85215` recorded verified Lustr medians of 1,840.07 ms fresh,
569.77 ms after editing the provider and 33.57 ms unchanged. Stock Rust
took 673.75 ms, 514.42 ms and 50.40 ms respectively. The fresh Cargo
build remains a substantial gap on this workload.

With the in-process archive writer, [5cadcf02](docs/compiler-set/evidence/native-verification-20261229/verified-cargo-5cadcf02.json)
recorded 1,734.07 ms fresh, 796.62 ms edited and 35.37 ms unchanged
under verification. The corresponding rustc medians were 860.51 ms,
418.39 ms and 57.33 ms. The direct speedups above do not carry over
to a fresh or edited Cargo build of this verified workspace. This run
also includes other compiler changes and cannot isolate archive cost.

The [f27bb8d4 Cargo run](docs/compiler-set/evidence/native-verification-20261229/verified-cargo-f27bb8d4.json)
took longer than stock Rust in all three phases on this shared host.
Each cell gives the median of six runs in milliseconds.

| Phase | Lustr | Lustr with verification | Stock Rust |
| --- | ---: | ---: | ---: |
| Fresh | 1,655.31 | 1,895.41 | 767.93 |
| Edited provider | 727.06 | 856.51 | 410.05 |
| Unchanged | 45.37 | 38.75 | 25.60 |

A [separate SDK loader experiment](docs/compiler-set/evidence/native-verification-20261231/sdk-loader.md)
compared 90 pairs across three runs. Streaming the bound metadata
reduced median peak memory for the loader process from about 63 MiB to
2.8 MiB. The runs measured SDK opening alone with a warm filesystem.

### Optimized execution

On Linux x86-64, each program made 16,777,216 calls to the same
cross-crate capacity function. Both returned the checksum `565548866816`.
Across [36 alternating pairs](docs/compiler-set/evidence/native-verification-20261229/runtime-f720ed84.json),
the median wall time including startup was **23.66 ms for Lustr** at
`f720ed84` and **22.65 ms for stock rustc**. Median process CPU times
were 20.27 and 20.51 ms, respectively. The
[benchmark](tools/verification/abi/runtime_reservation.py) checks that
the timed native binary contains the validated provider instructions.
The proof covers only that function. The [compiler at `60c15574`](docs/compiler-set/evidence/native-verification-20261229/reservation-60c15574.json)
also passed that translation check. This timing leaves general runtime
performance open.

## Current status

**The installed toolchain compiles native and mixed Rust workloads through Cargo.
Full Rust coverage and overall performance qualification are still in progress.**

The integration branch is [`next`](https://github.com/glopyglerky/lustr/tree/next).
Each qualification record applies to its recorded source, package and workload.

The [Linux x86-64 package at `97b998bb`](docs/compiler-set/evidence/native-verification-20261231/installed-97b998bb.json)
ran 170 installed contracts with the Rust driver absent. **160 passed and
10 failed.** None returned early. Another 31 tests were outside this
installed run. The failures cover procedural macros, static libraries,
freestanding execution, foreign functions and two cross-crate async
workspaces. The same package passed 24 tests in the unchanged policy
crate but failed its standalone library check and build.

A subsequent [callback and export change](docs/compiler-set/native-verification.md#integer-callbacks-and-c-exports)
passed the original foreign-function workspace in a development build.
The direct compiler timings above cover this newer revision.

The [older optimized native package at `60c15574`](docs/compiler-set/evidence/native-verification-20261229/installed-60c15574.json)
ran 146 installed tests on Linux x86-64. **124 passed, 21 failed and one
returned early** because the optional macro host was absent. The
[previous optimized run at `768b9a36`](docs/compiler-set/evidence/native-verification-20261229/installed-768b9a36.json)
had 118 exercised passes, 21 failures and one early return.
One failure at `60c15574` expected rejection of a generic identity
function. The verifier now proves that the input moves to the output.
A later development build at [`f6dfc03c`](https://github.com/glopyglerky/lustr/commit/f6dfc03c28bb2c62ba3a78f34e7fac05336244b7)
passed the previously failing default-profile workspace with a required
trait method, a tuple constructor, a borrowed argument and an array
constant. The counts above remain those of the measured package.
Some historical tests require Rust driver traces or mixed symbol counts. The
[development tests at `a3eee013`](docs/compiler-set/evidence/native-verification-20261229/aliases-a3eee013.json)
check both readers against local aliases for functions, constants and
generic named records. At [`75d26e68`](docs/compiler-set/evidence/native-verification-20261229/transitive-75d26e68.json),
both readers also followed an edited constant through an intermediate
library and executed a wide wrapper calling a signed 16-bit function.
[The later export tests](docs/compiler-set/evidence/native-verification-20261229/exports-fc7ef3b3.json)
also check renamed generic records, function owners and removal of stale
dependency routes. [Initializer tests](docs/compiler-set/evidence/native-verification-20261229/initializers-504a2067.json)
exercise dependencies on constants across `std` and `no_std` crates.
The [unchanged Omnidia policy library](docs/compiler-set/evidence/native-verification-20261229/policy-60c15574.json)
passed 24 unit tests. Its normal library check and build still refuse
publication. All [82 native entry checks](docs/compiler-set/evidence/native-verification-20261229/entry-da8e8243.json)
passed at `da8e8243`, including driver denial during discovery.
[Checked guards](docs/compiler-set/evidence/native-verification-20261229/inference-aba506e1.json)
can now support ordinary library publication without granting proof authority.
[File module tests](docs/compiler-set/evidence/native-verification-20261229/modules-45d73285.json)
also exercise the same library through native and Rust consumers, including
child-only edits. The direct and cross-crate compilation tables use the
later `60c15574` build.

| Capability | Implemented and exercised scope |
| --- | --- |
| Public scalar Cargo path | Native metadata, libraries and programs with integer, boolean and character signatures, branches and selected wrapping arithmetic. Linux x86-64 executables can call Rust libraries with 8-bit and 16-bit integers even with debug information disabled. |
| Public records | Named records support tuples, forward references, nested generic arguments and [fixed-length arrays](docs/compiler-set/evidence/native-verification-20261229/arrays-ba57db88.json). Multiple inherent impls can expose by-value methods on non-generic records with one scalar field. |
| Cross-crate constants | Both readers evaluate scalar returns, typed literals, comparisons, boolean combinations, guarded `u64` subtraction and `u64::div_ceil(2)`. Other constant bodies remain open. |
| Native async | Explicit polling, `poll_fn`, sequential awaits, conditional awaits with matching child types, retained locals, cancellation and [sibling destruction after an immediate await](docs/compiler-set/evidence/native-verification-20261229/async-7985f57f.json). General suspension points, custom futures and executors remain open. |
| Compile-time verification | Optional scalar purity, guarded unsigned debits and [capacity reservations](docs/compiler-set/native-verification.md#checked-capacity-reservations), increasing and decreasing loops with checked steps, and dependency proofs. Separate checks cover two frame transitions, six boolean and character functions and the [linked capacity predicate](docs/compiler-set/native-verification.md#checked-constants-across-library-boundaries) for all three `u64` arguments. [Scope and limitations](docs/compiler-set/native-verification.md). |
| Linux x86-64 native unwind | Native executable and library tests cover frame walking, panic propagation, destructor cleanup and catching in represented configurations. |
| Imported associated types | Cargo provider and consumer tests exercise lifetime-generic associated types through native checking and linking. |
| Default Cargo profiles | Represented programs have native check, build, run and test paths. Native Rust debug information covers the types and locations exercised by the debugger tests. |
| Native release links | Optimized Linux x86-64 GNU executables and tests without external crate inputs support ThinLTO via Clang and LLD, including symbol stripping. |
| Compatibility builds | The separate compatibility configuration can enter the pinned Rust driver. Its historical mixed and freestanding tests do not establish native-only coverage. |
| Full language, ecosystem and platforms | Wider native artifacts, selective complementary semantics, real dependency/proc-macro graphs and the full target/profile matrix remain open. |
| Performance and release | Scoped timing results include both gains and slower edits. Overall speed and release qualification remain open. |

### Build and use the toolchain

On Linux x86-64, install Clang, Clang++ and LLD for native ThinLTO builds.
Use the Rust SDK identified by `upstream/bluefe-core.pin` and
the pinned TinyCC build. Set `sdk`, `tinycc`, `bluefe` and `work` to their
paths. Run the constructor from a clean Lustr checkout with a work directory
outside the repository.

#### Build without the Rust driver

This mode omits the full Rust driver from both the build targets and the
installation. The SDK bootstraps Lustr and supplies Cargo, runtime libraries
and metadata. Rustdoc and the host procedural macro compiler are unavailable.
Unsupported code stops compilation.

```sh
"$sdk/bin/rustc" --edition=2024 tools/build-native-toolchain.rs -o "$work/constructor"
"$work/constructor" "$PWD" "$sdk" "$tinycc" "$work/native" --release --native-only
bin="$work/native/toolchain/bin"
python3 tools/test-retained-cargo-work.py --require-native-only \
  --package "$work/native/toolchain" --output "$work/native-work.jsonl"
```

If the build host requires a compiler admission wrapper, keep
`RUSTC_WRAPPER` set to its canonical executable path. Compile the constructor
through that wrapper, then pass `--compiler-wrapper-sha256` with its independently
reviewed digest to the constructor. Construction verifies that identity before
and after each child, preserves the wrapper for Cargo, and wraps direct Rust
compiler calls too. The output records its identity in `COMPILER-WRAPPER.txt`
and `lib/lustr-build.json`. An inherited wrapper without this explicit
declaration, a changed executable, and other implicit compiler overrides remain
errors. This declaration does not grant host admission or relax the wrapper's
resource and placement checks.

In a Cargo project use a separate target directory so Cargo cannot reuse
artifacts from a previous compiler. The installed `bin/rustc` points to Lustr.

```sh
export PATH="$bin:$PATH" RUSTC="$bin/rustc" RUSTDOC="$bin/rustdoc"
export CARGO_TARGET_DIR="$PWD/target/lustr-native" LUSTR_DENY_RUST_DRIVER=1
"$bin/cargo" check
"$bin/cargo" build
"$bin/cargo" test --lib
```

#### Verify a scalar Cargo workspace

For a trusted workspace with a lockfile, use the
[blueFe runner](https://github.com/glopyglerky/blueFe/blob/main/docs/bluefe/verified-workspaces.md)
to require a fresh proof for every ordinary workspace target and check the
artifact graph. It uses the driver-free installation above.

```sh
python3 "$bluefe/tools/bluefe-lustr-verification.py" \
  --toolchain "$work/native/toolchain" --manifest-path "$PWD/Cargo.toml" \
  --output "$work/verified-workspace"
```

For a single Cargo invocation set `CARGO_ENCODED_RUSTFLAGS=--lustr-verify=pure`.
Use a clean target directory on the first request and after a worker restart.
See the [examples and formal results](docs/compiler-set/native-verification.md).

#### Build with the compatibility components

For the broader development configuration, start in a fresh shell and use
the same constructor. This configuration can enter the pinned Rust driver.

```sh
"$work/constructor" "$PWD" "$sdk" "$tinycc" "$work/lustr" --release \
  --proc-macro-source "$bluefe" --rustdoc-source "$bluefe"
```

Use the installed compiler and Rustdoc for Cargo commands in your project. The constructor records the source and runtime dependencies in its
output directory.

```sh
export RUSTC="$work/lustr/toolchain/bin/rustc"
export RUSTDOC="$work/lustr/toolchain/bin/rustdoc"
"$work/lustr/toolchain/bin/cargo" test
```

The constructor records the compiler build profile in `BUILD-PROFILE.txt`.
Use a matching SDK `rust-src` component for Cargo builds from standard library
source. For example, `cargo build -Z build-std=core,alloc --target
wasm32-unknown-unknown` rebuilds the required libraries for a WebAssembly
`no_std` target. [Cargo standard library builds](https://doc.rust-lang.org/nightly/cargo/reference/unstable.html#build-std)

### Source-built procedural macro support

On Linux x86-64, pass `--proc-macro-source PINNED_RUST_REPOSITORY` to
`tools/build-native-toolchain.rs` with a checkout containing the revision in
`upstream/bluefe-core.pin` and the locked dependencies available to Cargo. The
constructor builds the expansion worker and includes it in the resulting
toolchain. Ordinary Cargo commands then use the pinned Rust implementation to
build the host macro crate and Lust to check and link its consumer.

The current adapter covers directly qualified function-like calls with source
token trees and expansions containing call-site identifiers, represented
literals, punctuation and visible delimiter groups. Expansions share a host
worker for each native compilation. Source-text and filename queries, tracked inputs, and emitted
errors work through this path. General expansion output, attribute and derive
macros, additional span and hygiene operations, and performance qualification remain open.

The [completion checklist](docs/compiler-set/completion-checklist.md#execution-queue)
is the sole work register. It now includes an ordered execution queue, source
entry points, dependencies, public acceptance commands, parallel assignments and
a resume record. The [architecture plan](docs/compiler-set/architecture-plan.md)
explains the shared semantic/ABI boundaries. [Contributor instructions](AGENTS.md#continue-implementation-across-checkpoints)
require agents to continue to the next ready implementation after each verified
checkpoint, preserving existing work and exact-source evidence.

The [continuation review](docs/compiler-set/evidence/continuous-completion-20261122/README.md)
records what was inspected at `bc38dece`. Earlier qualified results retain their
own source identities: the [profile/construction correction](docs/compiler-set/evidence/compiler-review-20261122/README.md),
[executable unwind review](docs/compiler-set/evidence/executable-unwind-review-20261122/README.md),
and [original public scalar checkpoint](docs/compiler-set/native-cargo-continuation.md#verified-hosted-checkpoint).
A green prior-source job, research qualifier or refusal-only release guard cannot
qualify later source or the complete compiler. Historical previews remain evidence,
not recommended packages for the current replacement.

Represented requests use Lust's retained compiler. The installed Rust component
handles additional request options and operations identified by the native
parser or verified declaration loader. Mixed units use original Rust analysis
and linking for the complementary code. Lust checks and emits its selected
bodies once from the original source. The full Rust source stays in blueFe, with
the imported component's pinned source and dependencies recorded in the package.

The public host still uses `std` and Unix sockets, and its archive/object tools
retain a substantial LLVM shared-library dependency. Those portability and size
costs remain visible. A `no_std` core and socket-independent retained transport
are preferences that must preserve speed; they do not displace completion of
ordinary compiler behavior. The [retained-work disposition](docs/compiler-set/retained-work-disposition.md)
preserves useful earlier source and failed evidence without reviving retired routes.

## Start here

| Document | Purpose |
| --- | --- |
| [Exclusive coverage contract](docs/compiler-set/exclusive-coverage-contract.md) | Sole goal, exact work sets, import closure, ownership and performance mathematics. |
| [Active correction](docs/compiler-set/active-correction.md) | One current implementation PR, exact evidence, preserved history and remaining work. |
| [Architecture plan](docs/compiler-set/architecture-plan.md) | Implementation order and architecture acceptance. |
| [Design checkpoint](docs/compiler-set/design.md) | Real source state, reusable interfaces and remaining defects. |
| [Completion checklist](docs/compiler-set/completion-checklist.md) | One work list with observable completion conditions. |
| [Implementation cleanup](docs/compiler-set/exclusive-coverage-cleanup.md) | Removed routes, preserved components, focused validation and remaining gaps. |
| [Ownership follow-through](docs/compiler-set/exclusive-coverage-followthrough.md) | Remaining bridge, daemon and acceptance conflicts, native runtime repair and portability priority. |
| [Sole-goal audit](docs/compiler-set/sole-goal-audit.md) | Recorded route cleanup, ownership and release clarification, actual public-entry results and remaining gaps. |
| [Documentation disposition](docs/compiler-set/documentation-disposition.json) | Complete baseline Markdown inventory, active authority, scoped checkpoints and untouched donor/evidence boundaries. |
| [Capability result qualification](docs/compiler-set/capability-result-qualification.md) | Compares real generated output and test outcomes through the public compiler; runs installed-package contracts in CI. |
| [Retained-history result qualifier](tools/qualify-retained-results.py) | Uses pinned acceptance expectations, separate compile/runtime results and the same surviving daemon; unresolved histories remain visible. |
| [Native Cargo continuation](docs/compiler-set/native-cargo-continuation.md) | Authored public scalar-library profile and Cargo command; existing dependency/host-script integration, retained proofs and source-bound evidence. |
| [Public scalar-library contract](docs/compiler-set/public-scalar-library.md) | Real request identity, artifact publication, retained history and current package/coverage limits. |
| [Lust upstream review](docs/compiler-set/upstream-lust-review-2026-11-19.md) | Retention, precise invalidation, CI, performance history and reverts. |
| [Rust upstream review](docs/compiler-set/upstream-rust-review-2026-11-19.md) | Existing selective reuse interfaces, dependency closure, CI and performance history. |
| [Support and cost analysis](docs/compiler-set/exclusive-coverage-mathematics.md) | Known capability rules, CI coverage limits and the cost of extra dispatch or semantic work. |
| [Performance policy](docs/compiler-set/practical-performance.md) | Overall speed threshold for the full replacement and separate near-stock optimization targets. |
| [Current performance evaluator](docs/compiler-set/current-performance-assessment.md) | Fixed-workload total-time statistics, declared evidence integrity and explicit limits; no current speed or release claim. |
| [Contributor instructions](AGENTS.md) | Rules for continuing without changing direction. |

## What the research changes

Lust's main edit-loop advantage comes from retaining checked state, patching
eligible bodies, tracking actual semantic reads and emitting affected work.
Its history includes both correctness repairs for missing dependencies and
optimizations reverted after measurement. Lustr must preserve those mechanisms.
Upstream CI's performance smoke is not a near-stock speed gate. See the
[pinned Lust review](docs/compiler-set/upstream-lust-review-2026-11-19.md).

Rust already shares type IR, trait-solving algorithms and supporting components
with a frontend that owns its own representations. Those interfaces provide a
concrete starting point for selective reuse. Importing `rustc_driver` instead
pulls in broad compiler stages and does not establish a minimal complement.
See the [pinned Rust review](docs/compiler-set/upstream-rust-review-2026-11-19.md).

## Performance evidence

The [18 November performance checkpoint](docs/compiler-set/performance-review-2026-11-18.md)
retains prior source-bound measurements, gains, losses and uncertainty. They do
not qualify this implementation correction or the complete replacement. The
[qualification checkpoint](docs/compiler-set/qualification-review-2026-11-18.md)
likewise preserves what actually ran at its recorded sources. Later repairs
need their own evidence; old failures must not be silently reclassified.

Current near-stock claims require the relative review bounds: 10% overhead for
supported warm work and 5% for ordinary complementary work, per case with paired
uncertainty. These are engineering assumptions, not demonstrated current
results or additional mandatory release thresholds. Overall speedup is a
separate end-to-end comparison using workload frequencies fixed before sampling.
Passing both subset targets does not prove that total compilation time improved.
Each current near-stock claim also uses paired total elapsed costs. Geometric
ratios and empirical p95 cannot hide expensive requests; means and maxima remain
visible. See the [latest corrections](docs/compiler-set/sole-goal-audit.md#follow-through-after-5cd40fd3).
The former 0.5 ms alternate rule remains historical; small absolute
overhead cannot excuse a large relative slowdown. Cold builds, edits, rejection,
memory and compile-plus-test remain separate. Large gains outside Lust's subset
are unnecessary.

## Source and history

The pristine [Lust donor](https://github.com/t3dotgg/lust-lang/tree/240e08d91d4aed0299639f6f11fd522912b248f9)
is identified by [`upstream/lust.pin`](upstream/lust.pin). The declared Rust SDK
identity is recorded in [`upstream/bluefe-core.pin`](upstream/bluefe-core.pin).
The [source register](docs/compiler-set/sources.md) distinguishes references,
partial imports and broad research dependencies. An SDK dependency or an import
manifest is not proof that Lustr implements the full complement.

The [prior default README](https://github.com/glopyglerky/lustr/blob/7cea76c9d3adc587b54ccff168fe07efafd40309/README.md)
retains preview commands and measurements in their original context. Earlier
compatibility packages remain historical artifacts. They do not change Lustr's
sole goal or authorize a hidden fallback in a future product.

The `preview-2026.11.09-1`, `preview-2026.11.09-2` and
`native-preview-2026.11.15-1` releases are historical coordinator or full-SDK
packages. Their downloads and installation recipes are not recommendations for
current Lustr. There is no qualified replacement release to install yet. Current
source and unfinished acceptance remain in the
[active correction record](docs/compiler-set/active-correction.md).
