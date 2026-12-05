"""Network-free tests for the Core release guard."""
import json
from pathlib import Path
import runpy
import subprocess
import tempfile
import unittest

GUARD = runpy.run_path(str(Path(__file__).resolve().parents[1] / 'verify-release-core.py'))


class CoreReleaseTests(unittest.TestCase):
    def test_release_note_must_match_contract_and_tag(self):
        require = GUARD['require_core_note']
        line = 'Core CLI contract: 85; minimum Core release: v0.23.0.'
        require(f'## English\n{line}\n', 85, 'v0.23.0')
        require('Core CLI contract `85` / minimum Core release `v0.23.0`', 85, 'v0.23.0')
        require('Core CLI contract: 85. Minimum Core release: v0.23.0!', 85, 'v0.23.0')
        for note in ('', line.replace('85', '84'), line.replace('85', '85.1'),
                     line.replace('85', '850'), line.replace('85', '-85'), line.replace('85', '+85'),
                     line.replace('v0.23.0', 'v0.23.0+other'), line.replace('85', '85-rc1'),
                     line.replace('v0.23.0', 'v0.22.0')):
            with self.subTest(note=note), self.assertRaises(ValueError):
                require(note, 85, 'v0.23.0')

    def test_commit_and_nonstable_names_refused_before_lookup(self):
        for pin in ('a' * 40, 'main', 'v1.2.3-rc.1', ''):
            with self.subTest(pin=pin), self.assertRaises(ValueError):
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
                if 'gh' in argv:
                    self.assertIn(pin, argv)
                    self.assertIn('tya5/shellboy', argv)
                    if release is None:
                        raise subprocess.CalledProcessError(1, argv)
                    return json.dumps(release)
                self.assertIn('https://github.com/tya5/shellboy', argv)
                self.assertIn(f'refs/tags/{pin}', argv)
                if not has_tag:
                    raise subprocess.CalledProcessError(2, argv)
                return f"{'a' * 40}\trefs/tags/{pin}\n{'b' * 40}\trefs/tags/{pin}^{{}}\n"

            with self.subTest(release=release, has_tag=has_tag):
                if good:
                    GUARD['require_published_core'](pin, run=run)
                else:
                    with self.assertRaises(ValueError):
                        GUARD['require_published_core'](pin, run=run)


class CorePairingTests(unittest.TestCase):
    def test_executes_guarded_contract_discovery_and_requires_exact_output(self):
        require = GUARD['require_binary_contract']
        for output in ('1\n', '2\n', '1.0\n', '1\nignored\n'):
            def run(argv, **options):
                self.assertEqual(argv[0], 'exact-core')
                args = iter(argv[1:])
                contracts, command = [], []
                for arg in args:
                    name, separator, value = arg.partition('=')
                    if name == '--require-cli-contract':
                        contracts.append(int(value if separator else next(args)))
                    else:
                        command.append(arg)
                self.assertEqual(contracts, [1])
                self.assertEqual(command, ['protocol', 'cli-contract'])
                return output if any(options.get(key) for key in
                    ('text', 'encoding', 'universal_newlines', 'errors')) else output.encode()
            if output == '1\n':
                require('exact-core', 1, run=run)
            else:
                with self.subTest(output=output), self.assertRaises(ValueError):
                    require('exact-core', 1, run=run)

    def test_shared_parser_normalizes_and_classifies_only_allowed_forms(self):
        parse = GUARD['parse_pin']
        commit = 'a' * 40
        self.assertEqual(parse(' \tv1.2.3\r\n'), ('v1.2.3', 'tag'))
        self.assertEqual(parse(f' {commit}\n'), (commit, 'commit'))
        for bad in ('main', commit[:12], commit.upper(), 'v1.2.3-rc.1', 'v1.2.3\nmain'):
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                parse(bad)

    def test_pairing_checks_out_exact_main_ancestor_and_refuses_other_branch(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            remote = root / 'core'
            remote.mkdir()

            def git(*args):
                return subprocess.check_output(
                    ['git', '-C', remote, '-c', 'user.name=Fixture',
                     '-c', 'user.email=fixture@example.invalid', '-c', 'commit.gpgsign=false', *args],
                    text=True).strip()

            git('init', '-b', 'main')
            git('commit', '--allow-empty', '-m', 'allowed pin')
            allowed = git('rev-parse', 'HEAD')
            git('commit', '--allow-empty', '-m', 'later main commit')
            git('switch', '-c', 'task', allowed)
            git('commit', '--allow-empty', '-m', 'not on main')
            refused = git('rev-parse', 'HEAD')
            verified = root / 'verified'
            GUARD['checkout_core_main'](allowed, verified, remote=remote)
            self.assertEqual(subprocess.check_output(
                ['git', '-C', verified, 'rev-parse', 'HEAD'], text=True).strip(), allowed)
            with self.assertRaises(ValueError):
                GUARD['checkout_core_main'](refused, root / 'refused', remote=remote)
