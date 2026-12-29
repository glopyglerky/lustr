"""Time the two-crate blueFe verification control through Cargo.

Set LUSTR_KIT and SDK to the optimized native package and its matched SDK.
Use separate cold work directories for all six orders. Each edit changes
only the provider. Include compilation, publication and proof logging in
the timed command. Independently check the artifacts outside the timer.
"""
import hashlib
import itertools
import json
import os
from pathlib import Path
import statistics
import subprocess
import tempfile
import time


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def measure(toolchain, lane, root, order):
    (root / 'policy/src').mkdir(parents=True)
    (root / 'src').mkdir()
    manifest = '[package]\nname="client"\nversion="0.0.0"\nedition="2024"\n'
    (root / 'Cargo.toml').write_text(manifest + '[workspace]\n[dependencies]\npolicy={path="policy"}\n')
    (root / 'policy/Cargo.toml').write_text(manifest.replace('"client"', '"policy"'))
    provider = root / 'policy/src/lib.rs'
    caller = root / 'src/main.rs'
    caller.write_text('fn main() { let _ok = policy::permitted(1); }\n')
    log = root / 'proof.jsonl'
    env = {k: v for k, v in os.environ.items()
           if not k.startswith(('CARGO_', 'RUST', 'LUST_', 'LUSTR_', 'LD_LIBRARY_PATH'))}
    env.update(RUSTC=str(toolchain / 'bin/rustc'), CARGO_HOME=str(root / 'cargo'),
               CARGO_TARGET_DIR=str(root / 'target'), CARGO_INCREMENTAL='1')
    if lane == 'rust':
        env['LD_LIBRARY_PATH'] = str(toolchain / 'lib')
    else:
        env.update(LUST_DAEMON_SOCKET=str(root / 'worker.sock'), LUST_DAEMON_IDLE='10',
                   LUST_CACHE_DIR=str(root / 'cache'), LUSTR_DENY_RUST_DRIVER='1')
    if lane == 'verified':
        env.update(LUSTR_PROOF_PATH=str(log), CARGO_ENCODED_RUSTFLAGS='--lustr-verify=pure')
    cargo = toolchain / 'bin/cargo'
    for phase, limit in [('fresh', 80), ('edited', 81), ('unchanged', None)]:
        if limit is not None:
            provider.write_text(f'#![no_std]\npub fn permitted(n: u32) -> bool {{ n < {limit} }}\n')
        if phase == 'fresh':
            subprocess.run([cargo, 'generate-lockfile', '--offline'], env=env, cwd=root, check=True)
        offset = log.stat().st_size if log.exists() else 0
        start = time.monotonic_ns()
        result = subprocess.run([cargo, 'build', '--workspace', '--frozen', '-j2', '--message-format=json'],
                                env=env, cwd=root, stdout=subprocess.PIPE, check=True, timeout=120)
        elapsed = time.monotonic_ns() - start
        artifacts = {m['target']['name']: m for m in map(json.loads, result.stdout.splitlines())
                     if m['reason'] == 'compiler-artifact'}
        if set(artifacts) != {'policy', 'client'} or any(
                m['fresh'] != (phase == 'unchanged') for m in artifacts.values()):
            raise ValueError('unexpected Cargo build or reuse')
        exe = Path(artifacts['client']['executable'])
        subprocess.run([exe], check=True, cwd=root, timeout=10)
        proofs = [json.loads(line) for line in log.read_bytes()[offset:].splitlines()] if log.exists() else []
        if lane == 'verified' and phase != 'unchanged':
            lib, consumer = proofs
            archive, = [Path(p) for p in artifacts['policy']['filenames'] if p.endswith('.rlib')]
            hashes = [digest(archive), digest(archive.with_suffix('.rmeta'))]
            for proof, name, src, outputs in [(lib, 'policy', provider, hashes), (consumer, 'client', caller, [digest(exe)])]:
                # checked counts freshly checked bodies. Only the unedited
                # client may reuse its checked body. Demand its proof and new
                # dependency edge even when that count is zero.
                checked = (0, 1) if phase == 'edited' and name == 'client' else (1,)
                if (proof['schema'] != 'lustr-purity-v1' or proof['mode'] != 'build'
                    or proof['functions'] != 1 or proof['blocks'] < 1
                    or proof['scope'] != 'scalar-ir-total-pure' or proof['backend_verified'] is not False
                    or proof['root_source_sha256'] != digest(src) or proof['crate'] != name
                    or proof['artifact_sha256'] != outputs or proof['checked'] not in checked):
                    raise ValueError('proof does not bind this input and output')
            if lib['dependencies'] or consumer['dependencies'] != [dict(archive_sha256=hashes[0], metadata_input_sha256=hashes[1])]:
                raise ValueError('wrong proof dependency')
        elif proofs:
            raise ValueError('unexpected proof publication')
        yield dict(order=order, lane=lane, phase=phase, elapsed_ns=elapsed, proofs=proofs,
                   provider_sha256=digest(provider), client_sha256=digest(caller), binary_sha256=digest(exe))


def main():
    kit = Path(os.environ['LUSTR_KIT']).resolve()
    sdk = Path(os.environ['SDK']).resolve()
    package = json.loads((kit / 'lib/lustr-build.json').read_text())
    if (package['rust_driver'] is not False or not (kit / 'bin/rustc').samefile(kit / 'bin/lustr')
        or not (kit.parent / 'BUILD-PROFILE.txt').read_text().startswith('Cargo artifact profile: release\n')
        or any(digest(kit / k) != v for k, v in package['sha256'].items())
        or digest(kit / 'bin/cargo') != digest(sdk / 'bin/cargo')
        or digest(sdk / 'bin/rustc') != 'ca9d833d09469a534ca1449e71ca9961608409cdb257df96cf8035338fac28de'):
        raise ValueError('compiler identity or profile mismatch')
    lanes = dict(plain=kit, verified=kit, rust=sdk)
    rows = []
    for i, order in enumerate(itertools.permutations(lanes)):
        for lane in order:
            with tempfile.TemporaryDirectory(prefix='lup-') as root:
                rows.extend(measure(lanes[lane], lane, Path(root), i))
    medians = {phase: {lane: statistics.median(r['elapsed_ns'] for r in rows
                if r['phase'] == phase and r['lane'] == lane) / 1e6 for lane in lanes}
               for phase in ['fresh', 'edited', 'unchanged']}
    print(json.dumps(dict(package=package, script_sha256=digest(Path(__file__)), performance_qualified=False,
                          median_ms=medians, observations=rows), indent=2))


if __name__ == '__main__':
    main()
