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
PROTOCOL_FILE = ROOT / '.github/acp-core-protocol.txt'


def note_tokens(line, label):
    # Separators never consume signs. Strip only surrounding prose punctuation.
    pattern = rf'\b{label}\b[ \t]*[:=]?[ \t]+([^\s;,]+)'
    return [value.strip('`\"\'()[]{}').rstrip('.!?`\"\')]}')
            for value in re.findall(pattern, line, re.I)]


def require_core_note(notes, protocol, pin):
    for line in notes.splitlines():
        if (note_tokens(line, 'Core protocol') == [str(protocol)]
                and note_tokens(line, 'minimum Core release') == [pin]):
            return
    raise ValueError(f'Release notes must name Core protocol {protocol} and minimum Core release {pin} on one line')


def parse_pin(text):
    pin = text.strip()
    if re.fullmatch(r'v[0-9]+\.[0-9]+\.[0-9]+', pin):
        return pin, 'tag'
    if re.fullmatch(r'[0-9a-f]{40}', pin):
        return pin, 'commit'
    raise ValueError(f'ACP Core pin {pin!r} must be a stable Core vX.Y.Z tag or a full lowercase Core main commit')


def require_schema_protocol(pin, schema, protocol):
    actual = schema.get('protocol_version') if isinstance(schema, dict) else None
    if type(actual) is not int or actual != protocol:
        raise ValueError(f'Core {pin} declares protocol {actual!r}, expected {protocol}')
    return actual


def require_published_core(pin, protocol, *, run=subprocess.check_output):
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
        ref = f'refs/tags/{pin}'
        tags = dict((name, oid) for oid, name in (
            line.split() for line in run(['git', 'ls-remote', '--exit-code', '--tags',
                                          CORE_REMOTE, ref, ref + '^{}'], text=True).splitlines()))
        if ref not in tags:
            raise ValueError('Core tag is absent')
        commit = tags.get(ref + '^{}', tags[ref])
        if not re.fullmatch(r'[0-9a-f]{40}', commit):
            raise ValueError('Invalid Core tag object ID')
        schema = json.loads(run(['gh', 'api', '-H', 'Accept: application/vnd.github.raw+json',
                                 f'repos/{CORE_REPO}/contents/docs/reference/protocol.schema.json?ref={commit}'], text=True))
        actual = require_schema_protocol(pin, schema, protocol)
    except (subprocess.CalledProcessError, OSError, ValueError) as error:
        raise ValueError(f'{expected}: {error}') from error
    return pin, actual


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
    protocol = int(PROTOCOL_FILE.read_text(encoding='utf-8'))
    if args.pairing:
        pin, kind = parse_pin(raw)
        if kind == 'commit':
            directory = Path(os.environ['RUNNER_TEMP']) / 'exact-owner-source'
            checkout_core_main(pin, directory)
            schema = json.loads((directory / 'docs/reference/protocol.schema.json').read_text(encoding='utf-8'))
            require_schema_protocol(pin, schema, protocol)
        with open(os.environ['GITHUB_OUTPUT'], 'a', encoding='utf-8') as output:
            print(f'pin={pin}\nkind={kind}', file=output)
    else:
        pin, protocol = require_published_core(raw, protocol)
        require_core_note(RELEASE_NOTES.read_text(encoding='utf-8'), protocol, pin)
        print(f'Published Core tag: {pin}; protocol: {protocol}')


if __name__ == '__main__':
    try:
        main()
    except ValueError as error:
        raise SystemExit(str(error)) from error
