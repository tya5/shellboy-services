"""Verify the tagged Services version and its existing three-OS CI."""
import argparse
import json
import re
import subprocess
import tomllib


REQUIRED_JOBS = tuple(f'check ({os})' for os in ('ubuntu-latest', 'macos-latest', 'windows-latest'))


def require_tag_version(tag, manifest):
    version = tomllib.loads(manifest).get('package', {}).get('version')
    if not isinstance(version, str) or tag != f'v{version}':
        raise ValueError(f'Tag {tag!r} does not match Cargo.toml [package].version {version!r}')


def gh_pages(endpoint):
    return json.loads(subprocess.check_output(['gh', 'api', '--paginate', '--slurp', endpoint], text=True))


def require_three_os_ci(repo, sha, pages=gh_pages):
    actions = f'repos/{repo}/actions'
    # Push CI tests the head itself; pull request CI can test a synthetic merge instead.
    runs = pages(f'{actions}/workflows/ci.yml/runs?head_sha={sha}&event=push&per_page=100')
    rejected = []
    for page in runs:
        for run in page['workflow_runs']:
            if run['head_sha'] != sha or run['event'] != 'push':
                continue
            run_id, attempt = run['id'], run['run_attempt']
            # Re-running failed jobs leaves untouched jobs in earlier attempts of this run.
            jobs = [job for page in pages(f'{actions}/runs/{run_id}/jobs?filter=all&per_page=100')
                    for job in page['jobs']]
            failures = []
            for name in REQUIRED_JOBS:
                matches = [job for job in jobs if job['name'] == name]
                if not matches:
                    failures.append(f'{name}: missing')
                    continue
                latest_attempt = max(job['run_attempt'] for job in matches)
                latest = [job for job in matches if job['run_attempt'] == latest_attempt]
                if len(latest) != 1:
                    failures.append(f'{name}: ambiguous')
                    continue
                job = latest[0]
                if job['head_sha'] != sha:
                    failures.append(f'{name}: wrong commit')
                elif job['status'] != 'completed' or job['conclusion'] != 'success':
                    failures.append(f"{name}: {job['conclusion'] or job['status']}")
            if not failures and run['status'] == 'completed' and run['conclusion'] == 'success':
                return run_id, attempt
            result = ', '.join([run['conclusion'] or run['status'], *failures])
            rejected.append(f'run {run_id}, attempt {attempt}: {result}')
    detail = '; '.join(rejected) if rejected else f"no exact-SHA push run; missing {', '.join(REQUIRED_JOBS)}"
    raise ValueError(f'No successful three-OS CI for {sha}: {detail}')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('repo', help='GitHub owner/repo')
    parser.add_argument('tag')
    parser.add_argument('sha')
    args = parser.parse_args()
    try:
        if not re.fullmatch(r'[0-9a-f]{40}', args.sha):
            raise ValueError('Expected the full release event commit SHA')
        manifest = subprocess.check_output(['git', 'show', f'{args.sha}:Cargo.toml'], encoding='utf-8')
        require_tag_version(args.tag, manifest)
        run, attempt = require_three_os_ci(args.repo, args.sha)
        print(f'Qualified {args.tag} at {args.sha} with CI run {run}, attempt {attempt}')
    except (OSError, ValueError, KeyError, TypeError, subprocess.CalledProcessError) as error:
        parser.exit(1, f'Cannot qualify Services release: {error}\n')
