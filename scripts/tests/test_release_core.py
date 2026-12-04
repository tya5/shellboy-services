"""Network-free tests for the Core release guard."""
import json
from pathlib import Path
import runpy
import subprocess
import unittest

GUARD = runpy.run_path(str(Path(__file__).resolve().parents[1] / 'verify-release-core.py'))


class CoreReleaseTests(unittest.TestCase):
    def test_commit_and_nonstable_names_refused_before_lookup(self):
        for pin in ('a' * 40, 'main', 'v1.2.3-rc.1', ''):
            with self.subTest(pin=pin), self.assertRaisesRegex(ValueError, 'published stable Core vX.Y.Z'):
                GUARD['require_published_core'](pin, run=lambda *a, **kw: self.fail('unexpected lookup'))

    def test_exact_public_release_and_tag_required(self):
        pin = 'v1.2.3'
        published = dict(tagName=pin, isDraft=False, isPrerelease=False, publishedAt='2026-12-04T00:00:00Z')
        for release, has_tag, good in (
            (published, True, True),
            (published, False, False),
            (None, True, False),
            (published | {'tagName': 'v1.2.4'}, True, False),
            (published | {'isDraft': True}, True, False),
            (published | {'isPrerelease': True}, True, False),
            (published | {'publishedAt': None}, True, False),
        ):
            def run(argv, *, text):
                if argv[0] == 'gh':
                    self.assertEqual(argv[1:6], ['release', 'view', pin, '--repo', 'tya5/shellboy'])
                    if release is None:
                        raise subprocess.CalledProcessError(1, argv)
                    return json.dumps(release)
                self.assertEqual(argv[-2:], ['https://github.com/tya5/shellboy', f'refs/tags/{pin}'])
                if not has_tag:
                    raise subprocess.CalledProcessError(2, argv)
                return f"{'a' * 40}\trefs/tags/{pin}\n"

            with self.subTest(release=release, has_tag=has_tag):
                if good:
                    GUARD['require_published_core'](pin, run=run)
                else:
                    with self.assertRaisesRegex(ValueError, 'v1.2.3.*published stable Core vX.Y.Z'):
                        GUARD['require_published_core'](pin, run=run)
