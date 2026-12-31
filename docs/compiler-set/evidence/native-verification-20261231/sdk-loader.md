# Opening the pinned metadata SDK on Linux x86-64

These measurements compare `920333f506b0bd852b5a0f17b2046d2a3d1b71db`
with `14a0d3f0a112e59da14f1d270d8c202d10d3c586`. Each process opens
the same SDK from [package 5cadcf02](installed-5cadcf02.json) using the
receipt's SHA-256. The new loader still checks every byte of the bound
artifacts. It retains the metadata windows needed for the pinned reader.
Both loaders returned the same core overflow symbol on every trial.

Each row gives medians for 30 pairs of fresh processes on a shared
machine with a warm filesystem. The harness alternates which loader
runs first. Wall time covers `open_bound` only. Child CPU time and peak
resident memory include process startup and the Linux status read.
Scheduling noise affects wall time. No whole-build speedup follows
from this measurement.

| Run | Wall ms before / after | CPU ms before / after | Peak KiB before / after |
| --- | ---: | ---: | ---: |
| [Initial](sdk-initial.measure.json) | 89.47 / 60.34 | 63.26 / 34.05 | 64,196 / 2,820 |
| [Repeat](sdk-exact.measure.json) | 132.28 / 58.52 | 66.98 / 36.16 | 64,210 / 2,822 |
| [Replay](sdk-replay.measure.json) | 154.67 / 89.62 | 66.42 / 36.64 | 64,204 / 2,820 |

Use two clean source trees at the revisions above and the pinned nightly
build toolchain (`5b7b37aef`) with the Cargo dependencies cached. Run in
this evidence directory. The Rust compiler builds the measurement probes.
Only the native SDK loader runs inside the timed interval.

```sh
bash sdk-compile.sh "$BEFORE_TREE" ./before
bash sdk-compile.sh "$AFTER_TREE" ./after
python3 sdk-cost.py "$PACKAGE_ROOT" ./before ./after > run.json
```

The JSON files include the receipt identity, both executable hashes,
the hash of [the timed probe](sdk-cost.rs), the returned symbol and
every sample. The [runner](sdk-cost.py) stops on a failed loader or
changed symbol.
