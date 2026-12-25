"""Witness the generation and archive boundaries with synthetic inputs."""
import csv
from hashlib import sha256
from html.parser import HTMLParser
from io import BytesIO, StringIO
import json
from pathlib import Path
import subprocess
import sys
import tarfile
import tempfile
import unittest

SCRIPTS = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(SCRIPTS))
import notice_packages  # noqa: E402


class VisibleText(HTMLParser):
    def __init__(self):
        super().__init__()
        self.parts = []
        self.items = []
        self.item = False

    def handle_starttag(self, tag, attrs):
        self.item = tag == 'li'

    def handle_data(self, text):
        self.parts.append(text)
        if self.item:
            self.items.append(text)
            self.item = False


class ReleaseNotices(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.output = self.root / 'THIRD-PARTY-NOTICES.html'
        self.listing = self.root / notice_packages.FILE

    def write(self, name, data):
        path = self.root / name
        path.write_text(json.dumps(data), encoding='utf-8')
        return path

    def invoke(self, script, *args):
        return subprocess.run([sys.executable, '-B', str(SCRIPTS / script), *map(str, args)],
                              capture_output=True, text=True)

    def test_generator_requires_locked_packages_full_requirements_and_reviewed_bytes(self):
        packages, associations, approved, grants = [], [], {}, {}
        for name in ('alpha', 'beta'):
            root = self.root / name
            root.mkdir()
            grant = f'Complete fixture grant and copyright for {name}\n'.encode()
            (root / 'LICENSE').write_bytes(grant)
            pkg = {'id': name, 'name': name, 'version': '1.0.0',
                   'source': 'registry+https://github.com/rust-lang/crates.io-index',
                   'manifest_path': str(root / 'Cargo.toml')}
            packages.append({'package': pkg})
            associations.append({'crate': pkg, 'requirement': 'MIT', 'path': None})
            identity = f'{name} 1.0.0'
            grants[identity] = grant.decode().strip()
            approved[identity] = {'licenses': ['MIT'], 'package_file': 'LICENSE',
                                  'sha256': sha256(grant).hexdigest()}
        report = {'crates': packages, 'selected_requirements': {'alpha': ['MIT'], 'beta': ['MIT']},
                  'licenses': [{'id': 'MIT', 'name': 'MIT', 'text': 'Scanner fallback',
                                'used_by': associations}]}
        locked = self.write('locked.json', ['alpha', 'beta'])

        def generate(data, rows=approved):
            sources = self.write('sources.json', {'packages': rows})
            return self.invoke('complete-third-party-notices.py', self.write('report.json', data),
                               locked, self.output, sources)

        result = generate(report)
        self.assertEqual(result.returncode, 0, result.stderr)
        html = self.output.read_text(encoding='utf-8')
        text = VisibleText()
        text.feed(html)
        visible = ' '.join(''.join(text.parts).split())
        for identity, grant in grants.items():
            self.assertIn(f'{identity} {grant}', visible)
        # The notice opens with one count per license kind, as Core's does.
        summary = html[:html.index('</table>')]
        self.assertIn('<tr><td>MIT</td><td>2</td></tr>', summary)
        self.assertIn('<td>All packages</td><td>2</td>', summary)
        # The package list has the shared shape and names exactly the packages the notice names.
        data = self.listing.read_bytes()
        self.assertTrue(data.startswith(b'package,version,license,copyright,parts\r\n'))
        rows = list(csv.DictReader(StringIO(data.decode('utf-8'), newline='')))
        self.assertEqual({f"{row['package']} {row['version']}" for row in rows}, set(text.items))
        self.assertEqual([(row['package'], row['license'], row['parts']) for row in rows],
                         [('alpha', 'MIT', 'Services'), ('beta', 'MIT', 'Services')])
        self.output.unlink()
        self.listing.unlink()

        def refused(result):
            self.assertNotEqual(result.returncode, 0)
            self.assertFalse(self.output.exists())
            self.assertFalse(self.listing.exists())

        refused(generate({'crates': [], 'selected_requirements': {}, 'licenses': []}))
        refused(generate(dict(report, selected_requirements={
            'alpha': ['MIT', 'Apache-2.0 WITH LLVM-exception'], 'beta': ['MIT'],
        })))
        alpha, beta = approved['alpha 1.0.0'], approved['beta 1.0.0']
        refused(generate(report, {'alpha 1.0.0': dict(alpha, source='git+https://example.invalid/alpha'),
                                  'beta 1.0.0': beta}))
        refused(generate(report, {'alpha 2.0.0': alpha, 'beta 1.0.0': beta}))
        license_file = self.root / 'alpha' / 'LICENSE'
        license_file.write_bytes(license_file.read_bytes() + b'changed')
        refused(generate(report))

    def test_archive_requires_the_same_notice_and_package_list_at_its_root(self):
        notice, listing = b'<!doctype html><p>fixture</p>\n', b'package,version,license,copyright,parts\r\n'
        self.output.write_bytes(notice)
        self.listing.write_bytes(listing)
        archive = self.root / 'package.tar.gz'
        both = {self.output.name: notice, self.listing.name: listing}
        for members, accepted in ((both, True),
                                  ({self.output.name: notice}, False),
                                  ({'other.html': notice, self.listing.name: listing}, False),
                                  ({self.output.name: notice + b'changed', self.listing.name: listing}, False),
                                  ({self.output.name: notice, self.listing.name: listing + b'changed'}, False)):
            with tarfile.open(archive, 'w:gz') as bundle:
                for name, data in members.items():
                    entry = tarfile.TarInfo(name)
                    entry.size = len(data)
                    bundle.addfile(entry, BytesIO(data))
            result = self.invoke('verify-release-notice.py', self.output, archive)
            self.assertEqual(result.returncode == 0, accepted, result.stderr)

    def test_a_failure_replaces_neither_file(self):
        self.output.write_text('old notice', encoding='utf-8')
        self.listing.write_bytes(b'old list')
        report = self.write('report.json', {'crates': [], 'selected_requirements': {}, 'licenses': []})
        result = self.invoke('complete-third-party-notices.py', report, self.write('locked.json', ['alpha']),
                             self.output, self.write('sources.json', {'packages': {}}))
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(self.output.read_text(encoding='utf-8'), 'old notice')
        self.assertEqual(self.listing.read_bytes(), b'old list')
        self.assertEqual(sorted(path.name for path in self.root.glob('*.part')), [])

    def test_the_copyright_rule_is_the_shared_contract(self):
        clause = '(c) You must retain, in the Source form of any Derivative Works that You distribute, all notices'
        first = f'{clause}\n(c) 2019 Alpha\nCopyright (c) 2020 Beta\n'
        second = '  © Gamma\nCOPYRIGHT AND PERMISSION NOTICE\nCopyright [yyyy] [name of copyright owner]\n(C) Delta\n'
        expected = ['(c) 2019 Alpha', 'Copyright (c) 2020 Beta', '© Gamma']
        self.assertEqual(notice_packages.copyright_lines([first, second]), expected)
        self.assertEqual(notice_packages.copyright_lines([second, first, first]), expected)
