"""Copy the validated release notes blob from the release event's tagged commit."""
import argparse
from pathlib import Path
import re
import subprocess

TAG = re.compile(r'v[0-9]+\.[0-9]+\.[0-9]+')
HOLD = re.compile(r'^[#* \t]*(?:draft[.,:]|held draft(?:[.,:* \t]|$))', re.I)
CHANGELOG = re.compile(r'^\s*(?:\*\*Full Changelog\*\*|Full Changelog):\s*\S', re.I)


def held(notes):
    # Status is declared in a leading comment or the opening statement, not in body prose.
    opening = notes.lstrip()
    while opening:
        if opening.startswith('<!--'):
            comment, end, opening = opening[4:].partition('-->')
            if not end:
                raise ValueError('has an unclosed front-matter comment')
            first = next(iter(comment.lstrip().splitlines()), '')
            if HOLD.match(first):
                return True
            opening = opening.lstrip()
            continue
        line, _, rest = opening.partition('\n')
        if HOLD.match(line):
            return True
        if not (line.startswith('# ') or line.rstrip() == '## English'
                or re.fullmatch(r'\[[^]]+\]\(#[^)]*\)', line.rstrip())):
            break
        opening = rest.lstrip('\r\n')
    return False


def tagged_notes(tag, commit):
    if not TAG.fullmatch(tag):
        raise ValueError(f'Expected a stable Services release tag, got {tag!r}')
    if not re.fullmatch(r'[0-9a-f]{40}', commit):
        raise ValueError('Expected the full release event commit SHA')
    path = f'docs/release-{tag}.md'
    result = subprocess.run(['git', 'show', f'{commit}:{path}'], capture_output=True, check=False)
    if result.returncode != 0:
        raise ValueError(f'{path} is missing from the tagged commit {commit}')
    try:
        text = result.stdout.decode('utf-8-sig')
        if not text.strip():
            raise ValueError('is empty')
        if held(text):
            raise ValueError('is still marked as a held draft')
        if sum(bool(CHANGELOG.match(line)) for line in text.splitlines()) != 1:
            raise ValueError('must contain exactly one Full Changelog line')
    except ValueError as error:
        raise ValueError(f'{path} at {tag}: {error}') from error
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
