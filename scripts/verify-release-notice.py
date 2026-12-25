"""Verify the notice and the package list beside it in each assembled Services archive before publication."""
from pathlib import Path
import sys
import tarfile

from notice_packages import FILE as PACKAGES


def verify(notice, archive):
    with tarfile.open(archive, 'r:gz') as package:
        for generated in (notice, notice.with_name(PACKAGES)):
            matches = [entry for entry in package if entry.name.removeprefix('./') == generated.name]
            if len(matches) != 1 or matches[0].name != generated.name or not matches[0].isfile():
                raise ValueError(f'Missing, noncanonical, or ambiguous {generated.name}: {archive}')
            with package.extractfile(matches[0]) as entry:
                if entry.read() != generated.read_bytes() or not matches[0].size:
                    raise ValueError(f'Packaged {generated.name} differs from release input: {archive}')


if __name__ == '__main__':
    notice, *archives = map(Path, sys.argv[1:])
    if not archives:
        raise ValueError('No release archives to verify')
    for archive in archives:
        verify(notice, archive)
