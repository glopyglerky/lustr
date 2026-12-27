"""Compare fresh nested async builds and check the entire observed poll/drop trace."""
import argparse
import hashlib
import itertools
import json
import os
from pathlib import Path
import statistics
import subprocess
import tempfile
import time

REVISIONS = {
    'before': 'dfa29490ec879961a5d890fc39a80d3e03346d5b',
    'after': 'b71c556792de5f865dce30373692fd680bb72df9',
}
SOURCE = r"""use std::{future::{poll_fn, Future}, task::{Context, Poll, Waker}};
struct Guard { n: u32 }
impl Drop for Guard {
    fn drop(&mut self) { println!("drop {}", self.n); }
}
async fn step(n: u32) -> u32 {
    let mut waiting = true;
    poll_fn(move |cx| {
        if waiting {
            waiting = false;
            println!("wait {n}");
            cx.waker().wake_by_ref();
            Poll::Pending
        } else {
            println!("resume {n}");
            Poll::Ready(n + 1)
        }
    }).await
}
async fn collect(n: u32) -> u32 {
    println!("start");
    let a: u32 = step(n).await;
    let guard = Guard { n: a };
    let _unused = Guard { n: a + 1 };
    let b: u32 = step(a).await;
    println!("finish");
    guard.n + b + 1
}
fn main() {
    let mut cx = Context::from_waker(Waker::noop());
    let mut f = Box::pin(collect(19));
    println!("created");
    assert!(f.as_mut().poll(&mut cx).is_pending());
    assert!(f.as_mut().poll(&mut cx).is_pending());
    let Poll::Ready(v) = f.as_mut().poll(&mut cx) else { panic!() };
    println!("{v}");
    let mut p = Box::pin(collect(6));
    assert!(p.as_mut().poll(&mut cx).is_pending());
    assert!(p.as_mut().poll(&mut cx).is_pending());
    println!("cancel");
    drop(p);
    println!("end");
}
"""
EXPECTED = b"""created
start
wait 19
resume 19
wait 20
resume 20
finish
drop 21
drop 20
42
start
wait 6
resume 6
wait 7
cancel
drop 8
drop 7
end
"""


def sha(data):
    return hashlib.sha256(data).hexdigest()


def identities(kits):
    sdk = sha((kits['sdk'] / 'bin/rustc').read_bytes())
    if sdk != 'ca9d833d09469a534ca1449e71ca9961608409cdb257df96cf8035338fac28de':
        raise ValueError('unexpected reference compiler')
    result = dict(sdk_sha256=sdk)
    for key, revision in REVISIONS.items():
        kit = kits[key]
        receipt = json.loads((kit / 'lib/lustr-build.json').read_bytes())
        if (receipt['rust_driver'] is not False or receipt['source_commit'] != revision
                or not (kit / 'bin/rustc').samefile(kit / 'bin/lustr')
                or not (kit.parent / 'BUILD-PROFILE.txt').read_text().startswith('Cargo artifact profile: release\n')
                or set(receipt['sha256']) != {'bin/lustr', 'bin/lust', 'bin/lust-core', 'bin/cargo',
                                              'lib/liblustr_native_core.so'}
                or any(sha((kit / p).read_bytes()) != digest for p, digest in receipt['sha256'].items())):
            raise ValueError(f'unexpected {key} compiler')
        result[key] = receipt
    return result


def request(name, kit):
    with tempfile.TemporaryDirectory(prefix='nf.') as tmp:
        root = Path(tmp)
        (root / 'main.rs').write_text(SOURCE)
        env = {k: v for k, v in os.environ.items() if not k.startswith(('LUST', 'CARGO', 'RUST', 'LD_LIBRARY'))}
        env.update(LUSTR_DENY_RUST_DRIVER='1', LUST_NO_DAEMON='1', LUST_CACHE_DIR=str(root / 'cache'),
                   LUST_DAEMON_SOCKET=str(root / 'sock'), LUST_DAEMON_IDLE='1')
        if name == 'sdk':
            command = [kit / 'bin/rustc', '--edition=2024', 'main.rs', '-Cpanic=unwind',
                       '-Coverflow-checks=on', '-Cdebug-assertions=on', '-o', 'app']
        else:
            command = [kit / 'bin/lustr', 'build', 'main.rs', '-C', 'panic=unwind',
                       '-C', 'overflow-checks=on', '-C', 'debug-assertions=on', '-o', 'app']
        start = time.monotonic_ns()
        subprocess.run(command, cwd=root, env=env, check=True, timeout=60)
        elapsed = time.monotonic_ns() - start
        if subprocess.check_output([root / 'app'], cwd=root, env=env, timeout=5) != EXPECTED:
            raise ValueError('poll, value or destruction mismatch')
        return elapsed


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for opt in (*REVISIONS, 'sdk', 'output'):
        parser.add_argument('--' + opt, type=Path, required=True)
    args = parser.parse_args()
    kits = {k: getattr(args, k).resolve() for k in (*REVISIONS, 'sdk')}
    ids = identities(kits)
    rows = []
    for pair, order in enumerate(list(itertools.permutations(kits)) * 2):
        for name in order:
            rows.append(dict(pair=pair, lane=name, elapsed_ns=request(name, kits[name])))
    if identities(kits) != ids:
        raise ValueError('compiler changed')
    values = {k: [row['elapsed_ns'] for row in rows if row['lane'] == k] for k in kits}
    result = dict(script_sha256=sha(Path(__file__).read_bytes()), source_sha256=sha(SOURCE.encode()),
                  trace_sha256=sha(EXPECTED), packages=ids, rows=rows, performance_qualified=False,
                  median_ms={k: statistics.median(v) / 1e6 for k, v in values.items()},
                  speed_ratio={k: sum(v) / sum(values['after']) for k, v in values.items() if k != 'after'})
    with args.output.open('x') as f:
        print(json.dumps(result, indent=2, sort_keys=True), file=f)
    print(result['median_ms'], result['speed_ratio'])


if __name__ == '__main__':
    main()
