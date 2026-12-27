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
compilations run independently. Lustr can now poll and cancel native futures,
including a consumer of [public record metadata](docs/compiler-set/native-verification.md#native-async-and-records).
The unchanged platform library's 18 unit tests pass in both the default
test and release profiles. Publishing that full library for another
crate still fails.

**Native compile-time verification is available for scalar Cargo programs.**
The [pure contract](docs/compiler-set/native-verification.md) checks function
effects, guarded signed and unsigned division and remainder, assertions,
termination including guarded unsigned countdowns, and the exact provider
bytes used across crates. It refuses unsupported operations. General Rust and full program correctness remain open.

## Numbers

### Warm edits compared with Lust and native Rust

On a Rust 2024 workload with 512 helpers, the optimized driver-free build
checked a one-literal edit in **4.32 ms** and built it in **7.17 ms** at
the median. These are direct compiler measurements. Each time cell shows
**median / p95** in milliseconds. Speedup divides the reference compiler's
total time by Lustr's total for the same requests. Above 1× means Lustr
was faster.

| Warm request | Lustr ms | Lust ms | Native `rustc` ms | vs Lust | vs `rustc` |
| --- | ---: | ---: | ---: | ---: | ---: |
| Check after edit | 4.32 / 6.09 | 4.34 / 6.62 | 29.81 / 32.86 | 1.004× | 6.54× |
| Build after edit | 7.17 / 12.80 | 6.82 / 12.54 | 78.07 / 129.74 | 0.952× | 10.95× |
| Check unchanged | 3.48 / 5.60 | 3.66 / 6.28 | 25.24 / 27.74 | 1.045× | 6.78× |
| Build unchanged | 4.95 / 9.74 | 5.10 / 10.12 | 64.10 / 109.72 | 1.108× | 12.76× |

**Edited builds took about 5% longer than Lust on this run.** The paired
95% bootstrap interval was 0.916–0.989×. Checks were close to parity
at 0.954–1.060×. Against rustc the intervals were 6.28–6.82× for checks
and 10.56–11.35× for builds. The [earlier runs](docs/compiler-set/native-verification.md#optimized-package-comparisons)
show how these results varied on a shared host.

Each row used 144 requests per compiler on Linux x86-64 with
[Lustr `89c0f9e8`](https://github.com/glopyglerky/lustr/commit/89c0f9e8c67daa9354d54b2ae705128d9fe08d87),
[Lust `240e08d9`](https://github.com/t3dotgg/lust-lang/tree/240e08d91d4aed0299639f6f11fd522912b248f9)
and incremental `rustc 1.102.0-nightly` (`5b7b37aef`). The
[benchmark](docs/compiler-set/evidence/retained-cargo-20261226/direct.py) rotated all six orders 24 times, used separate
warm caches, enabled overflow checks, debug assertions and unwinding,
and checked executable output outside the timer. See the [package and statistics](docs/compiler-set/evidence/retained-cargo-20261226/optimized-89c0f9e8.json)
and [direct requests](docs/compiler-set/evidence/retained-cargo-20261226/direct-89c0f9e8.jsonl.gz).

### Warm Cargo edits

The default development profile includes debugging information and Cargo
artifact work. Each row uses 24 edits per compiler. The async case changes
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

The [latest test build comparison](docs/compiler-set/native-verification.md#debug-test-build-times)
measures batching of small LLVM units. Each time is the median in
milliseconds. The ratios compare total elapsed times with Lustr at
`dadcd021`. Both versions exclude the Rust driver.

| Default test profile | Lustr `dadcd021` | Lustr `89c0f9e8` | Native `rustc` | vs prior Lustr | vs `rustc` |
| --- | ---: | ---: | ---: | ---: | ---: |
| 32 modules, cold | 346 | 547 | 190 | 1.81× | 0.59× |
| 32 modules, edited | 186 | 172 | 105 | 0.94× | 0.58× |
| Platform library, cold | 1,165 | 1,271 | 687 | 1.07× | 0.58× |

**Native Rust won all three test build comparisons.** Batching sped up
fresh builds of the public library but added about 7% to total edit time.
On the private project Lustr beat its previous build in 13 of 18 trials.
The 95% interval of 0.98–1.16× includes parity. Each platform executable
passed all 18 tests. Test execution was outside the timer.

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

## Current status

**The installed toolchain compiles native and mixed Rust workloads through Cargo.
Full Rust coverage and overall performance qualification are still in progress.**

The integration branch is [`next`](https://github.com/glopyglerky/lustr/tree/next).
Each qualification record applies to its recorded source, package and workload.

The driver-free package [reported 67 passes and 22 failures in 89 installed tests](docs/compiler-set/native-verification.md#installed-package-coverage).
The separate compatibility package reported 89 passes with the Rust
driver available. Some tests skip work when optional tools are absent.
Open native gaps include procedural macros, generic library metadata,
unsafe and foreign calls, and additional targets.

| Capability | Implemented and exercised scope |
| --- | --- |
| Public scalar Cargo path | Native metadata, libraries and programs with integer, boolean and character signatures, branches and selected wrapping arithmetic. |
| Public records | Native providers and consumers preserve nominal type identity, ownership, field order and scalar field types across Cargo edits. |
| Native async | Free async functions, blocks, ready values, tail awaits and a leading await binding or statement support explicit polling with a no-op waker. General suspension points, custom futures and executors remain open. |
| Compile-time verification | Optional scalar purity and termination checks with worker-held dependency proofs. [Scope and limitations](docs/compiler-set/native-verification.md). |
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
