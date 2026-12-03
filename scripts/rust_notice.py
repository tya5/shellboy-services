"""Validate cargo-about package coverage before rendering the notice document."""

from collections import defaultdict
from hashlib import sha256
from pathlib import Path


SOURCES = Path(__file__).with_name('notice-sources')


def reviewed_text(path, digest):
    data = path.read_bytes()
    if sha256(data).hexdigest() != digest:
        raise ValueError(f'Notice source differs from reviewed bytes: {path}')
    return data.decode('utf-8')


def supplement(pkg, identity, source, templates):
    root = Path(pkg['manifest_path']).parent
    if 'template' in source:
        name = source['template']
        template = templates[name]
        if source['licenses'] != template['licenses']:
            raise ValueError(f'Notice template does not match the reviewed requirements: {identity}')
        text = reviewed_text(SOURCES / name, template['sha256'])
    elif 'package_file' in source:
        text = reviewed_text(root / source['package_file'], source['sha256'])
    else:
        text = reviewed_text(SOURCES / source['upstream_file'], source['sha256'])
    if 'copyright_file' in source:
        lines = reviewed_text(root / source['copyright_file'], source['copyright_sha256']).splitlines()
        number = source['copyright_line']
        if not 1 <= number <= len(lines):
            raise ValueError(f'Invalid reviewed copyright line: {identity}')
        line = lines[number - 1].strip().removeprefix('// ').removeprefix('* ')
        text = f"{line} (source: {source['copyright_file']})\n\n{text}"
    if 'upstream_url' in source:
        text = f"Source: {source['upstream_url']}\n\n{text}"
    return text


def collect(report, sources, locked):
    templates = sources['templates']
    packages = {row['package']['id']: row['package'] for row in report['crates']}
    third_party = {key for key, pkg in packages.items() if pkg['source'] is not None}
    names = {key: f"{pkg['name']} {pkg['version']}" for key, pkg in packages.items()}
    if not locked or set(locked) - third_party:
        raise ValueError(f'Locked packages missing from the scanner: {sorted(set(locked) - third_party)}')
    selected = report['selected_requirements']
    if any(not selected.get(key) for key in third_party):
        raise ValueError('Scanner omitted selected requirements for a third-party package')
    expected = {(key, requirement) for key in third_party for requirement in selected[key]}
    coverage = set()
    missing = defaultdict(set)
    sections = []
    for row in report['licenses']:
        used_by = set()
        for item in row['used_by']:
            key = item['crate']['id']
            if key not in third_party:
                continue
            requirement = item.get('requirement')
            if not requirement or 'path' not in item:
                raise ValueError(f"Missing license provenance for {names[key]}")
            if item['path'] is None:
                missing[key].add(requirement)
            coverage.add((key, requirement))
            used_by.add(names[key])
        if used_by:
            if not row['text'].strip():
                raise ValueError(f"Empty license text: {row['id']}")
            sections.append((row['name'], tuple(sorted(used_by)), row['text']))
    if expected != coverage:
        raise ValueError(f'Scanner associations differ from selected requirements: {sorted(expected ^ coverage)}')

    for key in sorted(third_party, key=names.__getitem__):
        pkg, identity = packages[key], names[key]
        needed = missing[key]
        # The combined AWS-LC notice is required even when the scanner finds
        # constituent SPDX texts. New versions require a new source review.
        if not needed and pkg['name'] != 'aws-lc-sys':
            continue
        source = sources['packages'].get(identity)
        if (not source
                or pkg['source'] != source.get('source', 'registry+https://github.com/rust-lang/crates.io-index')
                or not needed <= set(source['licenses'])):
            raise ValueError(f"No reviewed notice source for {identity}: {sorted(needed)}")
        text = supplement(pkg, identity, source, templates)
        sections.append(('Upstream notice', (identity,), text))
    return sections
