# Translation validation for Lustr's bool and char bridge

Run from the repository root with Python 3.11+, Clang, `llvm-as` and a trusted
native-only Lustr kit for `x86_64-unknown-linux-gnu`. Point `LUSTR_TEST_PACKAGE`
at the kit directory containing `bin/`. This is a standalone qualification
step after kit installation. It adds no work to the compiler.

```sh
python3 -B tools/verification/abi/verify.py --kit "$LUSTR_TEST_PACKAGE"
```

Require exit status zero and retain stdout as a JSON receipt. Errors go to
stderr. Missing inputs, incomplete reports, failed tools, unrecognized IR
and failed proof obligations stop the check. There is no skip or compiler
fallback. The runner accepts no external fixture, model, or cached proof.

## Claim

For each of the six functions in [the fixed two-crate fixture](verify.py),
the emitted LLVM function terminates with the following result for every
defined pair of Rust inputs. There are 2,224,128 pairs per function. The
first input ranges over both booleans and the second over all 1,112,064
Unicode scalar values, including noncharacters and excluding surrogates.

| Function of `a: bool` and `c: char` | Independent expected result |
| --- | --- |
| `gates::Gate::permits` (by-value receiver with field `a`) | True exactly when `a` and `c != 'x'` |
| `gates::Gate::blocks` (second inherent implementation) | True exactly when `!a` or `c == 'x'` |
| `gates::enabled` (private) | True exactly when `a` and `c != 'x'` |
| `gates::decide` | True exactly when `a` or `c == 'x'` |
| `gates::choose` | `c` when `a` and `c != 'x'`, otherwise `'z'` |
| `relay::route` | `c` when `!a` and `c != 'x'`, otherwise `'z'` |

The fixture exercises the bridge introduced in `89b53c52` through local
calls, an imported boolean return and an imported character return. The
[specification](bitvectors.py) gives each function a closed form without
calling the others. The interpreter follows the actual argument and return
values through the complete call graph.

## What is checked

1. In a private temporary directory the runner creates only the fixed Rust
   sources, manifests and lockfile as build inputs. It invokes the kit's
   Cargo with `build --frozen --jobs 1 --message-format=json`, isolated
   homes, cache, daemon and target directory, kit `bin` first on `PATH`,
   `RUSTC` set to the kit's `rustc` alias of `lustr`, and
   `LUSTR_DENY_RUST_DRIVER=1`. Both fresh builds must trace to the Lust
   daemon. The libraries use edition 2024, `no_std`, dev, optimization and
   debuginfo level zero, abort on panic, overflow checks and debug assertions.
2. `LUSTR_LIBRARY_REPORT_DIR` supplies each original LLVM module, object,
   symbol map and renamed object. The runner checks source and artifact
   hashes, the imported metadata path, Cargo's published files and archive
   membership. It reassembles the IR with `llvm-as`, recompiles it with
   the Clang recipe in [cc.rs](../../../compiler/native/src/cc.rs),
   and replays the kit's symbol rename. Both original and renamed objects
   must match byte for byte, including the corresponding published rlib
   members. The receipt includes the IR, symbols, hashes, tool identities,
   statement, input counts and negative control. Temporary build paths can
   affect metadata, so receipts identify individual builds.
3. The checker requires exact definitions, declarations and call signatures.
   Booleans cross the boundary as `zeroext i1` and occupy an `i8` slot.
   Characters use `i32`. Local calls resolve to native symbols and imported
   calls to the provider's mapped Rust symbols. Each scalar slot is separate,
   naturally aligned, accessed at its own width and initialized before loads.
   The only producers of stored bytes yield 0 or 1. Character values come
   from scalar inputs and valid scalar constants. This also establishes the
   accepted load range and definedness annotations.
4. The finite decision procedure packs one lane per scalar into Python
   integers and uses one plane per value bit. Bit `k` of the input alternates
   runs of `2**k` zeros and ones. The domain masks out U+D800 through U+DFFF.
   XOR, comparison, zero extension and truncation operate independently in
   each lane. The interpreter checks both sides of every branch with separate
   local state and merges results using the branch mask. It rejects loops,
   unknown operations, unchecked blocks and calls outside the fixed acyclic
   graph. For both boolean inputs it ORs the XOR differences of every result
   bit against the specification. A zero mask proves equality in every lane.
5. The runner changes the second `trunc i8` in the emitted caller to take
   zero. This well-typed mutation must assemble and fail the same decision
   procedure with `route(false, U+0000)` returning 122 instead of 0.
   Changing `blocks` from `icmp eq` to `icmp ne` must separately yield
   `blocks(true, U+0000)` returning true instead of false.
   A parser, build, or hash failure cannot satisfy either control.

6. A C caller linked with the six exact renamed objects repeats the
   computation on every defined input, including both values of the
   single-field boolean receiver. It checks the loop count and each
   result. A second link inverts the comparison in `Gate::permits` and
   must return 11. A third exchanges the exported names of `permits`
   and `blocks` without changing the caller, bodies or signatures.
   It must return 17 from the `blocks` check. The runner also checks the
   impl ordinal, crate backreference and common crate identity in the
   original method symbols before linking.
   Compiler failures, signals and failures in other checks are rejected.

## Trust and limits

The proof depends on the hand-written correspondence of the source and
specification, the small LLVM parser and interpreter, Python integer
semantics, LLVM's verifier, the stated target ABI, sufficient stack space
and direct resolution to the checked definitions. The build binding trusts
the supplied kit, its reports, the platform, tool binaries and their runtime
dependencies. Tool hashes identify the installation. They do not certify
its source provenance. Object replay connects the checked IR to the archive
but cannot establish that Clang, symbol rewriting, linking or hardware
preserve its semantics.

The executable comparison depends on the C caller, the system linker
and the host. It checks results for this finite domain. It cannot prove
the absence of all other observable behaviors. Separate Rust consumer
checks live in
[`cargo_native_bool_char_signatures_are_distinct_from_same_width_integers`](../../../tests/compiler_contract.rs).
This check makes no claim about other programs, invalid inputs, metadata
semantics in general, other profiles or targets, unwinding, the Rust frontend,
compiler correctness as a whole, or speed.
