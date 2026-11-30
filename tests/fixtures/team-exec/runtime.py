#!/usr/bin/env python3
import json
import os
import sys
from pathlib import Path

argv = sys.argv[1:]
with Path(__file__).with_name('argv.jsonl').open('a') as log:
    log.write(json.dumps(argv) + '\n')
assert len(argv) == 7 and argv[:3] == ['exec', '-i', '--'], argv
os.execv(argv[4], argv[4:])
