"""Copy the validated release notes blob from the release event's tagged commit."""
import argparse
from pathlib import Path
import re
import subprocess

TAG = re.compile(r'v[0-9]+\.[0-9]+\.[0-9]+')
HOLD = re.compile(rb'^[ \t]*Held:', re.IGNORECASE | re.MULTILINE)


def tagged_notes(tag, commit):
    if not TAG.fullmatch(tag):
        raise ValueError(f'Expected a stable Services release tag, got {tag!r}')
    if not re.fullmatch(r'[0-9a-f]{40}', commit):
        raise ValueError('Expected the full release event commit SHA')
    path = f'docs/release-{tag}.md'
    result = subprocess.run(['git', 'show', f'{commit}:{path}'], capture_output=True, check=False)
    if result.returncode != 0:
        raise ValueError(f'{path} is missing from the tagged commit {commit}')
    if not result.stdout.strip():
        raise ValueError(f'{path} at {tag} is empty')
    if HOLD.search(result.stdout.removeprefix(b'\xef\xbb\xbf')):
        raise ValueError(f'{path} at {tag} is marked Held:')
    return result.stdout


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('tag')
    parser.add_argument('commit')
    parser.add_argument('output', type=Path)
    args = parser.parse_args()
    try:
        args.output.write_bytes(tagged_notes(args.tag, args.commit))
    except (OSError, ValueError) as error:
        parser.exit(1, f'Cannot prepare Services release notes: {error}\n')
