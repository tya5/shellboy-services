"""Exercise the release-notes command with committed and working-tree fixtures."""
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

SCRIPT = Path(__file__).resolve().parents[1] / 'release-notes.py'
TAG = 'v1.2.3'
CHANGELOG = b'**Full Changelog**: https://example.invalid/compare/v1.2.2...v1.2.3'
READY = b'# Services v1.2.3\r\n\r\nA feature description.\r\n\r\nDraft: an example in the body.\r\n\r\n' + CHANGELOG


class ReleaseNotesTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.output = self.root / 'release-body.md'
        self.notes = self.root / f'docs/release-{TAG}.md'
        self.notes.parent.mkdir()
        self.git('init', '-q')
        self.git('config', 'core.autocrlf', 'false')
        self.git('config', 'user.name', 'Fixture')
        self.git('config', 'user.email', 'fixture@example.invalid')
        # A rolling draft is never a fallback for a missing tagged file.
        (self.notes.parent / 'release-next.md').write_bytes(READY)

    def git(self, *args):
        return subprocess.check_output(['git', '-c', 'commit.gpgsign=false', *args], cwd=self.root, text=True).strip()

    def run_notes(self, content):
        if content is None:
            self.notes.unlink(missing_ok=True)
        else:
            self.notes.write_bytes(content)
        self.git('add', '-A')
        self.git('commit', '--allow-empty', '-qm', 'Tagged notes fixture')
        commit = self.git('rev-parse', 'HEAD')
        self.notes.write_bytes(b'Not from the tagged commit.')
        return subprocess.run([sys.executable, '-B', SCRIPT, TAG, commit, self.output], cwd=self.root,
                              capture_output=True, text=True)

    def test_copies_tagged_bytes_without_generating_notes(self):
        result = self.run_notes(READY)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.output.read_bytes(), READY)

    def test_refuses_invalid_notes_without_preparing_a_release_body(self):
        for content, error in (
            (None, 'is missing from the tagged commit'),
            (b' \n', 'is empty'),
            (b'<!--\nDraft, not a release candidate.\n-->\n' + READY, 'held draft'),
            (b'# Services v1.2.3\n\n## English\n\nDraft. Pairing pending.\n\n' + CHANGELOG, 'held draft'),
            (b'# Services v1.2.3\n\nNo comparison line.', 'exactly one Full Changelog line'),
            (READY + b'\n' + CHANGELOG, 'exactly one Full Changelog line'),
        ):
            with self.subTest(error=error):
                result = self.run_notes(content)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn(error, result.stderr)
                self.assertFalse(self.output.exists())
