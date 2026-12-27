"""Compare helper caching for default Cargo test builds on a generated Rust 2024 library."""
import argparse
import hashlib
import itertools
import json
import os
from pathlib import Path
import shutil
import statistics
import subprocess
import tempfile
import time

REVISIONS = {
    'before': 'dadcd021d76a02e3c593f57c16a542b83dfa2bf5',
    'after': 'b71c556792de5f865dce30373692fd680bb72df9',
}
MODULES = 32


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def check_tools(tools):
    receipts = {}
    for name, commit in REVISIONS.items():
        kit = tools[name]
        receipt = json.loads((kit / 'lib/lustr-build.json').read_bytes())
        if (receipt['source_commit'] != commit or receipt['rust_driver'] is not False
                or not (kit / 'bin/rustc').samefile(kit / 'bin/lustr')
                or not (kit.parent / 'BUILD-PROFILE.txt').read_text().startswith('Cargo artifact profile: release\n')
                or set(receipt['sha256']) != {'bin/cargo', 'bin/lustr', 'bin/lust', 'bin/lust-core',
                                              'lib/liblustr_native_core.so'}
                or any(digest(kit / path) != sha for path, sha in receipt['sha256'].items())):
            raise ValueError(f'unexpected {name} toolchain')
        receipts[name] = receipt
    if len({digest(kit / 'bin/cargo') for kit in tools.values()}) != 1:
        raise ValueError('expected identical Cargo binaries')
    return receipts


def project(root):
    (root / 'src').mkdir(parents=True)
    (root / 'Cargo.toml').write_text(
        '[package]\nname = "units"\nversion = "0.1.0"\nedition = "2024"\n[workspace]\n')
    imports = ''.join(f'mod part{i};\n' for i in range(MODULES))
    expr = ' + '.join(f'part{i}::value()' for i in range(MODULES))
    (root / 'src/lib.rs').write_text(imports + '#[test]\nfn sum() {\n'
                                     + f'    let total = {expr};\n'
                                     + '    println!("computed {}", total);\n}\n')
    for i in range(MODULES):
        (root / f'src/part{i}.rs').write_text(f'pub fn value() -> u32 {{ {1000+i} }}\n')


def request(kit, env, root, lane, step, trace):
    # Keep the edit width fixed. Run the binary and check the changed sum
    # after timing so a reused stale object cannot qualify as a speedup.
    if step:
        (root / 'src/part0.rs').write_text(f'pub fn value() -> u32 {{ {1000+step} }}\n')
    trace.unlink(missing_ok=True)
    argv = [kit / 'bin/cargo', 'test', '--lib', '--no-run', '--offline', '--message-format=json']
    start = time.perf_counter_ns()
    result = subprocess.run(argv, cwd=root, env=env, capture_output=True, timeout=90)
    elapsed = time.perf_counter_ns() - start
    if result.returncode:
        raise ValueError(result.stderr.decode(errors='replace'))
    artifacts = [x for x in map(json.loads, result.stdout.splitlines()) if x['reason'] == 'compiler-artifact']
    if len(artifacts) != 1 or artifacts[0]['fresh'] or not artifacts[0]['profile']['test']:
        raise ValueError('expected a new test binary')
    if lane != 'sdk' and json.loads(trace.read_bytes()) != {'engine': 'lust', 'entry': 'daemon'}:
        raise ValueError('missing native dispatch')
    run = subprocess.run([artifacts[0]['executable'], '--nocapture', '--test-threads=1'],
                         cwd=root, env=env, capture_output=True, timeout=30)
    expected = sum(range(1000, 1000 + MODULES)) + step
    if (run.returncode or f'computed {expected}\n'.encode() not in run.stdout
            or b'1 passed; 0 failed' not in run.stdout):
        raise ValueError('stale or failed test executable')
    return dict(lane=lane, step=step, elapsed_ns=elapsed, sum=expected)


def measure(tools):
    env0 = {k: v for k, v in os.environ.items() if not k.startswith(('CARGO', 'LUST', 'RUST', 'LD_LIBRARY'))}
    for block, order in enumerate(itertools.permutations(tools)):
        with tempfile.TemporaryDirectory(prefix='test-units-') as tmp:
            directory = Path(tmp)
            root = directory / 'library'
            for lane in order:
                kit = tools[lane]
                project(root)
                private = directory / lane
                private.mkdir()
                trace = private / 'entry'
                env = dict(env0, CARGO_HOME=str(private / 'cargo'), PATH=str(kit / 'bin') + os.pathsep + env0['PATH'],
                           RUSTC=str(kit / 'bin/rustc'))
                if lane == 'sdk':
                    env['LD_LIBRARY_PATH'] = str(kit / 'lib')
                else:
                    env.update(LUST_DAEMON_SOCKET=str(private / 'socket'), LUST_DAEMON_IDLE='5',
                               LUST_CACHE_DIR=str(private / 'cache'), LUSTR_DENY_RUST_DRIVER='1',
                               LUSTR_TRACE_PATH=str(trace))
                for step in range(9):
                    yield dict(request(kit, env, root, lane, step, trace), block=block)
                shutil.rmtree(root)


def summarize(rows):
    result = {}
    for phase, cold in [('cold', True), ('edit', False)]:
        times = {name: [r['elapsed_ns'] for r in rows if (r['step'] == 0) == cold and r['lane'] == name]
                 for name in (*REVISIONS, 'sdk')}
        result[phase] = dict(median_ms={k: statistics.median(v) / 1e6 for k, v in times.items()},
                             speed_ratio={k: sum(v) / sum(times['after']) for k, v in times.items() if k != 'after'})
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in (*REVISIONS, 'sdk', 'output'):
        parser.add_argument('--' + name, required=True, type=Path)
    args = parser.parse_args()
    tools = {name: getattr(args, name).resolve() for name in (*REVISIONS, 'sdk')}
    packages = check_tools(tools)
    sdk_sha256 = digest(tools['sdk'] / 'bin/rustc')
    rows = list(measure(tools))
    if check_tools(tools) != packages or digest(tools['sdk'] / 'bin/rustc') != sdk_sha256:
        raise ValueError('toolchain changed')
    data = dict(packages=packages, sdk_sha256=sdk_sha256, script_sha256=digest(Path(__file__)),
                rows=rows, results=summarize(rows), performance_qualified=False)
    with args.output.open('x') as out:
        json.dump(data, out, sort_keys=True, indent=2)
        out.write('\n')
    print(data['results'])


if __name__ == '__main__':
    main()
