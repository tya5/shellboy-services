"""Network-free tests for the Services release guard."""
from pathlib import Path
import runpy
import unittest

GUARD = runpy.run_path(str(Path(__file__).resolve().parents[1] / 'verify-release-services.py'))
SHA = 'a' * 40
REPO = 'tya5/shellboy-services'
ACTIONS = f'repos/{REPO}/actions'
LINUX = 'check (ubuntu-latest)'
MACOS = 'check (macos-latest)'
WINDOWS = 'check (windows-latest)'


def run(run_id=7, **changes):
    return dict(id=run_id, event='push', head_sha=SHA, run_attempt=2,
                status='completed', conclusion='success') | changes


def job(name, **changes):
    return dict(name=name, head_sha=SHA, status='completed', conclusion='success') | changes


class ReleaseServicesTests(unittest.TestCase):
    def check_ci(self, run_pages, jobs=None):
        def pages(endpoint):
            if endpoint == f'{ACTIONS}/workflows/ci.yml/runs?head_sha={SHA}&event=push&per_page=100':
                return [{'workflow_runs': page} for page in run_pages]
            for run_id, job_pages in (jobs or {}).items():
                if endpoint == f'{ACTIONS}/runs/{run_id}/attempts/2/jobs?per_page=100':
                    return [{'jobs': page} for page in job_pages]
            self.fail(f'Unexpected request: {endpoint}')

        return GUARD['require_three_os_ci'](REPO, SHA, pages)

    def test_release_tag_matches_cargo_package_version(self):
        require = GUARD['require_tag_version']
        manifest = '[package]\nversion = "0.14.0"\n[dependencies]\nversion = "0.13.0"\n'
        require('v0.14.0', manifest)
        for tag in ('v0.13.0', '0.14.0', 'v0.14.0-rc.1'):
            with self.subTest(tag=tag), self.assertRaisesRegex(ValueError, 'does not match Cargo.toml'):
                require(tag, manifest)
        with self.assertRaisesRegex(ValueError, 'does not match Cargo.toml'):
            require('v0.14.0', '[package]\nname = "shellboy-cgi"\n')

    def test_one_exact_push_run_must_have_all_three_jobs(self):
        actual = self.check_ci([[], [run()]], {7: [[job(LINUX)], [job(MACOS), job(WINDOWS)]]})
        self.assertEqual(actual, (7, 2))
        with self.assertRaisesRegex(ValueError, r'check \(macos-latest\): missing'):
            self.check_ci([[run()]], {7: [[job(LINUX), job(WINDOWS)]]})

    def test_wrong_sha_and_pr_cannot_supply_a_run(self):
        with self.assertRaisesRegex(ValueError, r'no exact-SHA push run; missing .*check \(windows-latest\)'):
            self.check_ci([[run(head_sha='b' * 40), run(8, event='pull_request')]])

    def test_wrong_sha_job_cannot_complete_a_run(self):
        with self.assertRaisesRegex(ValueError, r'check \(windows-latest\): missing'):
            self.check_ci([[run()]], {7: [[job(LINUX), job(MACOS), job(WINDOWS, head_sha='b' * 40)]]})

    def test_job_must_be_completed_and_successful(self):
        for status, conclusion in (('completed', 'skipped'), ('completed', 'cancelled'),
                                   ('completed', 'failure'), ('in_progress', None)):
            with self.subTest(status=status, conclusion=conclusion), self.assertRaisesRegex(
                    ValueError, rf'check \(windows-latest\): {conclusion or status}'):
                self.check_ci([[run()]], {7: [[job(LINUX), job(MACOS),
                                                  job(WINDOWS, status=status, conclusion=conclusion)]]})

    def test_three_green_jobs_cannot_override_a_non_successful_run(self):
        for status, conclusion in (('completed', 'cancelled'), ('in_progress', None)):
            with self.subTest(status=status, conclusion=conclusion), self.assertRaisesRegex(
                    ValueError, f'run 7, attempt 2: {conclusion or status}'):
                self.check_ci([[run(status=status, conclusion=conclusion)]],
                              {7: [[job(LINUX), job(MACOS), job(WINDOWS)]]})

    def test_does_not_combine_jobs_from_different_runs(self):
        with self.assertRaisesRegex(ValueError, r'run 7.*windows-latest\): missing; run 8.*ubuntu-latest\): missing'):
            self.check_ci([[run(), run(8)]], {7: [[job(LINUX), job(MACOS)]], 8: [[job(WINDOWS)]]})
