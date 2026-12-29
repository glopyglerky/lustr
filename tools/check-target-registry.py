#!/usr/bin/env python3
"""Check discovery provenance against the pinned Rust tree held by blueFe."""
import argparse
import hashlib
import json
from pathlib import Path
import re
import subprocess

ROOT = Path(__file__).resolve().parents[1]


def validate(bluefe: Path) -> None:
    inventory = json.loads((ROOT / 'upstream/complement-imports.json').read_text())
    target = next(component for component in inventory['imports'] if component['id'] == 'rust-target-discovery')
    revision = inventory['rust_source']
    sources = {}
    for path, digest in target['upstream_paths'].items():
        blob = subprocess.check_output(['git', '-C', bluefe, 'show', f'{revision}:{path}'])
        if hashlib.sha256(blob).hexdigest() != digest:
            raise ValueError(f'changed discovery source {path}')
        sources[path] = blob.decode()
    spec = sources['compiler/rustc_target/src/spec/mod.rs']
    body = spec.split('\nsupported_targets! {\n', 1)[1].split('\n}', 1)[0]
    names = []
    for line in body.splitlines():
        if not line.strip() or line.lstrip().startswith('//'):
            continue
        entry = re.fullmatch(r'\s*\("([^"]+)",\s*\w+\),\s*', line)
        if not entry:
            raise ValueError(f'unrecognized built-in target declaration {line!r}')
        names.append(entry[1])
    expected = ''.join(name + '\n' for name in sorted(names)).encode()
    path = 'upstream/rust-target-list.txt'
    if (not names or len(names) != len(set(names)) or expected != (ROOT / path).read_bytes()
            or target['generated_inputs'] != {path: hashlib.sha256(expected).hexdigest()}):
        raise ValueError('target catalogue does not match the selected Rust tree')
    print(f'{len(names)} built-in target names match {revision}')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('bluefe', type=Path)
    validate(parser.parse_args().bluefe)
