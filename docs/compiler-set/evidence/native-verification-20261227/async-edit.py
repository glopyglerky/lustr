"""Compare the two adjacent Lustr builds on identical blueFe async edits."""
import argparse
import gzip
import hashlib
import importlib.util
import json
from pathlib import Path
import random
import statistics
import tempfile


REVISIONS = {
    'before': '82bc6373062611f75f768f24b01590394fc98074',
    'after': '89c0f9e8c67daa9354d54b2ae705128d9fe08d87',
}


def summary(rows):
    milliseconds = {lane: [r['elapsed_ns'] / 1e6 for r in rows if r['lane'] == lane and r['pair']]
                    for lane in REVISIONS}
    # Keep both execution orders in each resampled block.
    blocks = {k: [a + b for a, b in zip(v[::2], v[1::2])] for k, v in milliseconds.items()}
    count = len(blocks['before'])
    rng = random.Random(20261227)
    ratios = []
    for _ in range(20000):
        draw = rng.choices(range(count), k=count)
        ratios.append(sum(blocks['before'][i] for i in draw) / sum(blocks['after'][i] for i in draw))
    ratios.sort()
    return dict(pairs=count * 2, median_ms={k: statistics.median(v) for k, v in milliseconds.items()},
                before_over_after=sum(blocks['before']) / sum(blocks['after']),
                ratio_95=[ratios[499], ratios[19499]])


def measure(api, kits, operation, rounds):
    with tempfile.TemporaryDirectory(prefix='async-edit-') as tmp:
        work = {}
        for lane, kit in kits.items():
            root = Path(tmp) / lane
            root.mkdir()
            work[lane] = api.record_workspace(kit, root, True)
        for pair in range(rounds + 1):
            mask = 1000 + pair
            source = api.RECORD_CLIENT.replace('result ^ 0u32', f'result ^ {mask}u32')
            if source == api.RECORD_CLIENT:
                raise ValueError('unrecognized edit site')
            for lane in (['after', 'before'] if pair % 2 else ['before', 'after']):
                cargo, env, provider, client, binary = work[lane]
                root = client.parents[1]
                client.write_text(source)
                result, events, row = api.cargo_request(cargo, [operation, '--bin', 'decode'], root, env, jobs=1)
                built = ['decode'] if pair else ['replies', 'decode']
                artifacts = [e['target']['name'] for e in events if e.get('reason') == 'compiler-artifact']
                if (result.returncode or artifacts != ['replies', 'decode'] or row['built'] != built
                        or not api.native_work(row, built, operation, False)
                        or provider.read_text() != api.RECORD or client.read_text() != source):
                    raise ValueError(f'bad {lane} compilation at {operation} pair {pair}')
                if operation == 'build':
                    run = api.run([binary], root, env)
                    if run.returncode or run.stdout != f'{42 ^ mask}\n':
                        raise ValueError('stale or incorrect executable')
                    row['stdout'] = run.stdout
                for event in row['work']:
                    event.pop('pid', None)
                yield dict(row, operation=operation, lane=lane, pair=pair,
                           provider_sha256=api.digest(provider), consumer_sha256=api.digest(client))


def main():
    p = argparse.ArgumentParser(description=__doc__)
    for key in ('bluefe', 'before', 'after', 'output'):
        p.add_argument('--' + key, required=True, type=Path)
    args = p.parse_args()
    script = args.bluefe / 'tools/bluefe-lustr-pairing.py'
    if hashlib.sha256(script.read_bytes()).hexdigest() != '004319397115bef69db68a16db1b804b493d0310ed381dc95db7bbbce0067912':
        raise ValueError('expected the blueFe pairing script at 27a236f1')
    spec = importlib.util.spec_from_file_location('pairing', script)
    api = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(api)
    kits = {k: getattr(args, k).resolve() for k in REVISIONS}
    receipts = {k: json.loads((kit / 'lib/lustr-build.json').read_bytes()) for k, kit in kits.items()}

    def verify():
        for lane, kit in kits.items():
            rec = receipts[lane]
            if (rec['source_commit'] != REVISIONS[lane] or rec['rust_driver'] is not False
                    or not (kit / 'bin/rustc').samefile(kit / 'bin/lustr')
                    or not (kit.parent / 'BUILD-PROFILE.txt').read_text().startswith('Cargo artifact profile: release\n')
                    or set(rec['sha256']) != api.REQUIRED_COMPONENTS - {api.HOST_COMPILER}
                    or any(api.digest(kit / path) != sha for path, sha in rec['sha256'].items())):
                raise ValueError('unexpected package for ' + lane)
        if len({r['sha256']['bin/cargo'] for r in receipts.values()}) != 1:
            raise ValueError('different Cargo binaries')

    verify()
    results = {}
    raw = bytearray()
    for op in ['check', 'build']:
        rows = list(measure(api, kits, op, 48))
        results[op] = summary(rows)
        for row in rows:
            raw.extend((json.dumps(row, sort_keys=True) + '\n').encode())
    verify()
    args.output.mkdir(exist_ok=False)
    data = dict(packages=receipts, script_sha256=api.digest(script), rows_sha256=hashlib.sha256(raw).hexdigest(),
                results=results, performance_qualified=False)
    (args.output / 'async-edit.jsonl.gz').write_bytes(gzip.compress(raw, mtime=0))
    (args.output / 'async-edit.json').write_text(json.dumps(data, sort_keys=True, indent=2) + '\n')


if __name__ == '__main__':
    main()
