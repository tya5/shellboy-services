"""Require the Services ACP pin to name a published stable Core release."""
import json
from pathlib import Path
import re
import subprocess

CORE_REPO = 'tya5/shellboy'
PIN_FILE = Path(__file__).resolve().parents[1] / '.github/acp-core-pin.txt'


def require_published_core(pin, *, run=subprocess.check_output):
    expected = f'ACP Core pin {pin!r} must be an official published stable Core vX.Y.Z tag'
    if not re.fullmatch(r'v[0-9]+\.[0-9]+\.[0-9]+', pin):
        raise ValueError(expected)
    try:
        release = json.loads(run(['gh', 'release', 'view', pin, '--repo', CORE_REPO,
                                  '--json', 'tagName,isDraft,isPrerelease,publishedAt'], text=True))
        if (release.get('tagName') != pin or release.get('isDraft') is not False
                or release.get('isPrerelease') is not False or not release.get('publishedAt')):
            raise ValueError('Core release is not published and stable')
        run(['git', 'ls-remote', '--exit-code', '--refs', '--tags',
             f'https://github.com/{CORE_REPO}', f'refs/tags/{pin}'], text=True)
    except (subprocess.CalledProcessError, OSError, ValueError) as error:
        raise ValueError(f'{expected}: {error}') from error


if __name__ == '__main__':
    pin = PIN_FILE.read_text(encoding='utf-8').strip()
    try:
        require_published_core(pin)
    except ValueError as error:
        raise SystemExit(str(error)) from error
    print(f'Published Core tag: {pin}')
