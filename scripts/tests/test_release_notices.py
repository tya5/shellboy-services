"""Witness the generation and archive boundaries with synthetic inputs."""
from hashlib import sha256
from io import BytesIO
import json
from pathlib import Path
import subprocess
import sys
import tarfile
import tempfile
import unittest

SCRIPTS = Path(__file__).resolve().parents[1]


class ReleaseNotices(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.output = self.root / 'THIRD-PARTY-NOTICES.html'

    def write(self, name, data):
        path = self.root / name
        path.write_text(json.dumps(data), encoding='utf-8')
        return path

    def invoke(self, script, *args):
        return subprocess.run([sys.executable, '-B', str(SCRIPTS / script), *map(str, args)],
                              capture_output=True, text=True)

    def test_generator_requires_locked_packages_full_requirements_and_reviewed_bytes(self):
        grant = b'Full reviewed fixture grant and copyright notice\n'
        license_file = self.root / 'LICENSE'
        license_file.write_bytes(grant)
        pkg = {'id': 'fixture', 'name': 'fixture', 'version': '1.0.0',
               'source': 'registry+https://github.com/rust-lang/crates.io-index',
               'manifest_path': str(self.root / 'Cargo.toml')}
        report = {'crates': [{'package': pkg}], 'selected_requirements': {'fixture': ['MIT']},
                  'licenses': [{'id': 'MIT', 'name': 'MIT', 'text': 'Scanner fallback',
                                'used_by': [{'crate': pkg, 'requirement': 'MIT', 'path': None}]}]}
        locked = self.write('locked.json', ['fixture'])
        sources = self.write('sources.json', {'templates': {}, 'packages': {'fixture 1.0.0': {
            'licenses': ['MIT'], 'package_file': license_file.name, 'sha256': sha256(grant).hexdigest(),
        }}})

        def generate(data):
            return self.invoke('complete-third-party-notices.py', self.write('report.json', data),
                               locked, self.output, sources)

        result = generate(report)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn(grant, self.output.read_bytes())
        self.output.unlink()
        for incomplete in (
            {'crates': [], 'selected_requirements': {}, 'licenses': []},
            dict(report, selected_requirements={'fixture': ['MIT', 'Apache-2.0 WITH LLVM-exception']}),
        ):
            self.assertNotEqual(generate(incomplete).returncode, 0)
            self.assertFalse(self.output.exists())
        license_file.write_bytes(grant + b'changed')
        self.assertNotEqual(generate(report).returncode, 0)
        self.assertFalse(self.output.exists())

    def test_archive_requires_the_same_notice_at_its_root(self):
        notice = b'<!doctype html><p>fixture</p>\n'
        self.output.write_bytes(notice)
        archive = self.root / 'package.tar.gz'
        for name, data, accepted in ((self.output.name, notice, True),
                                      ('other.html', notice, False),
                                      (self.output.name, notice + b'changed', False)):
            with tarfile.open(archive, 'w:gz') as bundle:
                entry = tarfile.TarInfo(name)
                entry.size = len(data)
                bundle.addfile(entry, BytesIO(data))
            result = self.invoke('verify-release-notice.py', self.output, archive)
            self.assertEqual(result.returncode == 0, accepted, result.stderr)
