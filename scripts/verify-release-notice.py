"""Verify the notice in each assembled Services archive before publication."""
from pathlib import Path
import sys
import tarfile


def verify(notice, archive):
    with tarfile.open(archive, 'r:gz') as package:
        matches = [entry for entry in package if entry.name.removeprefix('./') == notice.name]
        if len(matches) != 1 or matches[0].name != notice.name or not matches[0].isfile():
            raise ValueError(f'Missing, noncanonical, or ambiguous notice: {archive}')
        with package.extractfile(matches[0]) as entry:
            if entry.read() != notice.read_bytes() or not matches[0].size:
                raise ValueError(f'Packaged notice differs from release input: {archive}')


if __name__ == '__main__':
    notice, *archives = map(Path, sys.argv[1:])
    if not archives:
        raise ValueError('No release archives to verify')
    for archive in archives:
        verify(notice, archive)
