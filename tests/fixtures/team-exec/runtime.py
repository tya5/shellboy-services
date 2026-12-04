#!/usr/bin/env python3
import json
import os
import sys
from pathlib import Path

argv = sys.argv[1:]
assert len(argv) == 7 and argv[:3] == ['exec', '-i', '--'], argv
with Path(argv[-1]).with_name('argv.jsonl').open('a') as log:
    log.write(json.dumps(argv) + '\n')
os.execv(argv[4], argv[4:])
