"""Compare method symbols and executable results across base-62 index widths."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
import tempfile


def digest(data):
    return hashlib.sha256(data).hexdigest()


def compare(sdk, kit, root, count):
    receipt = json.loads((kit / 'lib/lustr-build.json').read_text())
    if receipt['rust_driver'] is not False:
        raise ValueError('Use a native-only Lustr package')
    for name, sha in receipt['sha256'].items():
        if digest((kit / name).read_bytes()) != sha:
            raise ValueError(f'Installed file changed: {name}')
    (root / 'pkg/src').mkdir(parents=True)
    (root / 'src').mkdir()
    for directory, name in [(root, 'reader'), (root / 'pkg', 'pkg')]:
        manifest = f'[package]\nname="{name}"\nversion="0.1.0"\nedition="2024"\n'
        if name == 'reader':
            manifest += '[dependencies]\npkg={path="pkg"}\n'
        (directory / 'Cargo.toml').write_text(manifest)
    provider = '#![no_std]\npub struct Token { pub x:u32 }\n' + ''.join(
        f'impl Token {{ pub fn get{i}(self) -> u32 {{ self.x.wrapping_add({i}) }} }}\n'
        for i in range(count))
    consumer = 'use pkg::Token;\nfn main() {\n' + ''.join(
        f'    println!("{{}}", Token {{ x: 1 }}.get{i}());\n' for i in range(count)) + '}\n'
    (root / 'pkg/src/lib.rs').write_text(provider)
    (root / 'src/main.rs').write_text(consumer)
    expected = ''.join(f'{i+1}\n' for i in range(count)).encode()
    symbols = {}
    opts = {k: v for k, v in os.environ.items()
            if not k.startswith(('LUST', 'RUST', 'CARGO_', 'LD_LIBRARY_PATH'))}
    for name, tool in [('reference', sdk), ('target', kit)]:
        env = dict(opts, RUSTC=str(tool / 'bin/rustc'), PATH=f"{tool}/bin:{opts['PATH']}")
        if tool == kit:
            env.update(LUSTR_DENY_RUST_DRIVER='1', LUST_DAEMON_IDLE='3',
                       LUST_DAEMON_SOCKET=str(root / 's'), LUST_CACHE_DIR=str(root / 'cache'))
        actual = subprocess.check_output(
            [tool / 'bin/cargo', 'run', '--offline', '--target-dir', name], cwd=root, env=env)
        if actual != expected:
            raise ValueError(f'{name} returned the wrong output')
        archive, = (root / name).rglob('libpkg-*.rlib')
        nm = subprocess.check_output(['nm', '-g', '--defined-only', archive], text=True)
        methods = sorted(line.split()[2] for line in nm.splitlines() if ' T _RNvM' in line)
        if len(methods) != count or len(set(methods)) != count:
            raise ValueError(f'{name} has missing or duplicate method symbols')
        symbols[name] = methods
    if symbols['reference'] != symbols['target']:
        raise ValueError('Method symbols differ')
    subprocess.run([sdk / 'bin/rustc', '--edition=2024', '--extern', f'pkg={archive}',
                    '--extern', f'pkg={archive.with_suffix(".rmeta")}', 'src/main.rs',
                    '-o', 'linked'], cwd=root, env=opts, check=True)
    if subprocess.check_output([root / 'linked'], cwd=root, env=opts) != expected:
        raise ValueError('Independent consumer returned the wrong output')
    return dict(package=receipt, methods=count, provider_sha256=digest(provider.encode()),
                consumer_sha256=digest(consumer.encode()), output_sha256=digest(expected),
                sorted_symbols_sha256=digest(('\n'.join(symbols['target']) + '\n').encode()),
                script_sha256=digest(Path(__file__).read_bytes()))


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--sdk', required=True, type=Path)
    parser.add_argument('--kit', required=True, type=Path)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix='methods-') as temp:
        print(json.dumps(compare(args.sdk.resolve(), args.kit.resolve(), Path(temp), 131),
                         sort_keys=True, indent=2))
