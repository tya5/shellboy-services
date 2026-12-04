"""Require the Services ACP pin to name a published stable Core release."""
import argparse
import json
import os
from pathlib import Path
import re
import subprocess

CORE_REPO = 'tya5/shellboy'
CORE_REMOTE = f'https://github.com/{CORE_REPO}'
ROOT = Path(__file__).resolve().parents[1]
PIN_FILE = ROOT / '.github/acp-core-pin.txt'
RELEASE_NOTES = ROOT / 'docs/release-next.md'
ACP_SOURCE = ROOT / 'src/bin/shellboy-acp.rs'


def require_core_note(notes, protocol, pin):
    expected = f'Core protocol: {protocol}; minimum Core release: {pin}.'
    if expected not in notes.splitlines():
        raise ValueError(f'Release notes must contain: {expected}')



def parse_pin(text):
    pin = text.strip()
    if re.fullmatch(r'v[0-9]+\.[0-9]+\.[0-9]+', pin):
        return pin, 'tag'
    if re.fullmatch(r'[0-9a-f]{40}', pin):
        return pin, 'commit'
    raise ValueError(f'ACP Core pin {pin!r} must be a stable Core vX.Y.Z tag or a full lowercase Core main commit')


def require_published_core(pin, *, run=subprocess.check_output):
    expected = f'ACP Core pin {pin.strip()!r} must be an official published stable Core vX.Y.Z tag'
    try:
        pin, kind = parse_pin(pin)
    except ValueError as error:
        raise ValueError(expected) from error
    if kind != 'tag':
        raise ValueError(expected)
    try:
        release = json.loads(run(['gh', 'release', 'view', pin, '--repo', CORE_REPO,
                                  '--json', 'tagName,isDraft,isPrerelease,publishedAt'], text=True))
        if (release.get('tagName') != pin or release.get('isDraft') is not False
                or release.get('isPrerelease') is not False or not release.get('publishedAt')):
            raise ValueError('Core release is not published and stable')
        run(['git', 'ls-remote', '--exit-code', '--refs', '--tags',
             CORE_REMOTE, f'refs/tags/{pin}'], text=True)
    except (subprocess.CalledProcessError, OSError, ValueError) as error:
        raise ValueError(f'{expected}: {error}') from error
    return pin


def checkout_core_main(pin, directory, *, remote=CORE_REMOTE):
    pin, kind = parse_pin(pin)
    if kind != 'commit':
        raise ValueError('Core source pairing requires a full commit pin')
    subprocess.run(['git', 'init', directory], check=True)
    git = ['git', '-C', directory]
    subprocess.run([*git, 'fetch', '--no-tags', remote,
                    'refs/heads/main:refs/remotes/core/main'], check=True)
    if subprocess.run([*git, 'merge-base', '--is-ancestor', pin, 'refs/remotes/core/main']).returncode != 0:
        raise ValueError(f'ACP Core pin {pin} is not an ancestor of official Core main')
    subprocess.run([*git, 'checkout', '--detach', pin], check=True)
    if subprocess.check_output([*git, 'rev-parse', 'HEAD'], text=True).strip() != pin:
        raise ValueError(f'Core checkout does not match ACP pin {pin}')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--pairing', action='store_true', help='emit the parsed CI pin and prepare its source if needed')
    args = parser.parse_args()
    raw = PIN_FILE.read_text(encoding='utf-8')
    if args.pairing:
        pin, kind = parse_pin(raw)
        if kind == 'commit':
            checkout_core_main(pin, Path(os.environ['RUNNER_TEMP']) / 'exact-owner-source')
        with open(os.environ['GITHUB_OUTPUT'], 'a', encoding='utf-8') as output:
            print(f'pin={pin}\nkind={kind}', file=output)
    else:
        pin = require_published_core(raw)
        declaration = re.search(r'^const IPC: u64 = ([0-9]+);$', ACP_SOURCE.read_text(encoding='utf-8'), re.M)
        if declaration is None:
            raise ValueError('Cannot read the expected Core protocol from ACP')
        require_core_note(RELEASE_NOTES.read_text(encoding='utf-8'), declaration[1], pin)
        print(f'Published Core tag: {pin}; protocol: {declaration[1]}')


if __name__ == '__main__':
    try:
        main()
    except ValueError as error:
        raise SystemExit(str(error)) from error
