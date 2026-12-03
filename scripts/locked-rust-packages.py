"""Inventory exact locked package IDs reachable from Services' release recipes."""
from collections import defaultdict
import json
import re
from pathlib import Path
import subprocess
import sys


def inventory(matrix):
    cargo = ['cargo', '+1.99.1']
    metadata = json.loads(subprocess.check_output(cargo + ['metadata', '--frozen', '--format-version', '1']))
    identities = defaultdict(list)
    for pkg in metadata['packages']:
        identities[pkg['name'], pkg['version']].append(pkg)
    result = set()
    for target in sorted({row['target'] for row in matrix['include']}):
        # Cargo tree resolves normal/build edges without dev feature activation.
        command = cargo + ['tree', '--frozen', '--target', target, '--edges', 'normal,build',
                           '--prefix', 'none', '--format', '{p}']
        for line in subprocess.check_output(command, text=True).splitlines():
            name, version = re.fullmatch(r'(\S+) v(\S+)(?: .*)?', line).groups()
            pkg, = identities[name, version]  # Ambiguous source identities fail closed.
            if pkg['source'] is not None:
                result.add(pkg['id'])
    return sorted(result)


if __name__ == '__main__':
    matrix, destination = map(Path, sys.argv[1:])
    destination.write_text(json.dumps(inventory(json.loads(matrix.read_bytes()))), encoding='utf-8')
