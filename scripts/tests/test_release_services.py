"""Network-free tests for the Services release guard."""
from pathlib import Path
import runpy
import unittest
from urllib.parse import urlsplit

GUARD = runpy.run_path(str(Path(__file__).resolve().parents[1] / 'verify-release-services.py'))
SHA = 'a' * 40
REPO = 'tya5/shellboy-services'
LINUX = 'check (ubuntu-latest)'
MACOS = 'check (macos-latest)'
WINDOWS = 'check (windows-latest)'


def run(run_id=7, **changes):
    return dict(id=run_id, event='push', head_sha=SHA, run_attempt=2,
                status='completed', conclusion='success') | changes


def job(name, **changes):
    return dict(name=name, head_sha=SHA, run_attempt=2, status='completed', conclusion='success') | changes


class ReleaseServicesTests(unittest.TestCase):
    def check_ci(self, run_pages, jobs=None):
        def pages(endpoint):
            path = urlsplit(endpoint).path.split('/')
            if path[-1] == 'runs':
                return [{'workflow_runs': page} for page in run_pages]
            if path[-1] != 'jobs' or 'attempts' not in path:
                self.fail(f'Expected a run attempt job read, got: {endpoint}')
            run_id = int(path[path.index('runs') + 1])
            attempt = int(path[path.index('attempts') + 1])
            return [{'jobs': page} for page in (jobs or {})[run_id, attempt]]

        return GUARD['require_three_os_ci'](REPO, SHA, pages)

    def test_release_tag_matches_cargo_package_version(self):
        require = GUARD['require_tag_version']
        manifest = '[package]\nversion = "0.14.0"\n[dependencies]\nversion = "0.13.0"\n'
        require('v0.14.0', manifest)
        for tag in ('v0.13.0', '0.14.0', 'v0.14.0-rc.1'):
            with self.subTest(tag=tag), self.assertRaises(ValueError):
                require(tag, manifest)
        with self.assertRaises(ValueError):
            require('v0.14.0', '[package]\nname = "shellboy-cgi"\n')

    def test_one_exact_push_run_must_have_all_three_jobs(self):
        actual = self.check_ci([[], [run()]], {(7, 2): [[job(LINUX)], [job(MACOS), job(WINDOWS)]]})
        self.assertEqual(actual[0], 7)

    def test_names_missing_job(self):
        with self.assertRaises(ValueError) as refusal:
            self.check_ci([[run()]], {(7, 2): [[job(LINUX), job(WINDOWS)]]})
        self.assertIn(MACOS, str(refusal.exception))

    def test_partial_rerun_includes_retained_job_results(self):
        # Recorded shape: run 52128247064, attempt 2. Ubuntu and Windows retain
        # their original start times, but GitHub lists them in attempt 2.
        retained = [job(LINUX, started_at='2026-12-27T10:00:00Z'),
                    job(WINDOWS, started_at='2026-12-27T10:00:00Z')]
        cancelled_mac = job(MACOS, started_at='2026-12-27T11:00:00Z', conclusion='cancelled')
        with self.assertRaises(ValueError) as refusal:
            self.check_ci([[run(conclusion='cancelled')]], {(7, 2): [retained, [cancelled_mac]]})
        for name in (LINUX, WINDOWS):
            self.assertNotIn(name, str(refusal.exception))
        self.assertIn(MACOS, str(refusal.exception))
        rerun_mac = cancelled_mac | {'conclusion': 'success'}
        self.assertEqual(self.check_ci([[run()]], {(7, 2): [retained, [rerun_mac]]})[0], 7)

    def test_duplicate_required_job_refuses_the_attempt(self):
        with self.assertRaises(ValueError) as refusal:
            self.check_ci([[run()]], {(7, 2): [[job(LINUX), job(MACOS), job(WINDOWS), job(WINDOWS)]]})
        self.assertIn(WINDOWS, str(refusal.exception))

    def test_wrong_sha_and_pr_cannot_supply_a_run(self):
        with self.assertRaises(ValueError):
            self.check_ci([[run(head_sha='b' * 40), run(8, event='pull_request')]])

    def test_wrong_sha_job_cannot_complete_a_run(self):
        with self.assertRaises(ValueError) as refusal:
            self.check_ci([[run()]], {(7, 2): [[job(LINUX), job(MACOS), job(WINDOWS, head_sha='b' * 40)]]})
        self.assertIn(WINDOWS, str(refusal.exception))

    def test_job_must_be_completed_and_successful(self):
        for status, conclusion in (('completed', 'skipped'), ('completed', 'cancelled'),
                                   ('completed', 'failure'), ('in_progress', None)):
            with self.subTest(status=status, conclusion=conclusion):
                windows = job(WINDOWS, status=status, conclusion=conclusion)
                with self.assertRaises(ValueError) as refusal:
                    self.check_ci([[run()]], {(7, 2): [[job(LINUX), job(MACOS), windows]]})
                self.assertIn(WINDOWS, str(refusal.exception))
                if conclusion:
                    self.assertIn(conclusion, str(refusal.exception).lower())

    def test_three_green_jobs_cannot_override_a_non_successful_run(self):
        for status, conclusion in (('completed', 'cancelled'), ('in_progress', None)):
            with self.subTest(status=status, conclusion=conclusion), self.assertRaises(ValueError):
                self.check_ci([[run(status=status, conclusion=conclusion)]],
                              {(7, 2): [[job(LINUX), job(MACOS), job(WINDOWS)]]})

    def test_does_not_combine_jobs_from_different_runs(self):
        with self.assertRaises(ValueError) as refusal:
            self.check_ci([[run(), run(8)]], {(7, 2): [[job(LINUX), job(MACOS)]], (8, 2): [[job(WINDOWS)]]})
        for name in (LINUX, MACOS, WINDOWS):
            self.assertIn(name, str(refusal.exception))
