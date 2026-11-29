#!/usr/bin/env python3
"""Fixed-route team transport; one bounded exchange per invocation."""
import json
import os
from pathlib import Path
import re
import subprocess
import sys

FRAME = 65536
TIMEOUT = 20
STORAGE = ('logical_live_bytes', 'reclaimable_bytes', 'db_bytes', 'wal_bytes',
           'managed_bytes', 'log_bytes', 'filesystem_free_bytes', 'warning_bytes', 'limit_bytes')


class Blocked(Exception):
    pass


def encode(value):
    data = json.dumps(value, ensure_ascii=False, allow_nan=False).encode()
    if len(data) > FRAME:
        raise Blocked('transport frame too large')
    return data


def exchange(argv, data=b''):
    env = {k: v for k, v in os.environ.items() if not k.startswith('SHELLBOY_')}
    try:
        return subprocess.run(argv, input=data, capture_output=True, timeout=TIMEOUT, env=env)
    except (OSError, subprocess.TimeoutExpired):
        raise Blocked('command unavailable or timed out') from None


def cli(c, *args, text='', op=None, envelope=False):
    argv = [c['shellboy'], '--data-dir', c['data_dir']]
    if op:
        argv += ['--operation-id', op]
    p = exchange(argv + list(args), text.encode())
    try:
        reply = json.loads(p.stdout)
    except ValueError:
        raise Blocked('local owner unavailable or incompatible') from None
    if p.returncode or reply.get('ok') is not True:
        code = reply.get('error', {}).get('code', 'unavailable')
        raise Blocked(f'local owner did not confirm operation: {code}')
    return reply if envelope else reply['result']


def remote(c, value):
    p = exchange(c['transport'], encode(value))
    if p.returncode or len(p.stdout) > FRAME:
        raise Blocked('receiver did not confirm the exchange')
    result = json.loads(p.stdout)
    if 'blocked' in result:
        raise Blocked(result['blocked'])
    return result


def number(x):
    return type(x) is int and x >= 0


def collect(c):
    status = cli(c, 'status', '--limit', '1', envelope=True)
    storage = cli(c, 'storage', 'status')
    failures = []
    for thread in c.get('service_threads', []):
        for item in cli(c, 'service', 'list', '--thread', thread)['items']:
            if item.get('enabled') is not False:
                continue
            latest = item.get('latest') or {}
            state = latest.get('state')
            if state in ('failed', 'exited'):
                failures.append({'service': item['schedule_id'], 'state': state})
    version = exchange([c['shellboy'], '--version'])
    if version.returncode:
        raise Blocked('local version unavailable')
    return dict(kind='health', version=version.stdout.decode().strip(),
                protocol=status['protocol_version'], storage={k: storage[k] for k in STORAGE
                if number(storage.get(k))}, service_failures=failures)


def receive_health(c, m):
    if (set(m) != {'kind', 'version', 'protocol', 'storage', 'service_failures'}
            or m['kind'] != 'health' or not isinstance(m['version'], str)
            or not re.fullmatch(r'shellboy [0-9]+\.[0-9]+\.[0-9]+[a-zA-Z0-9.+-]*', m['version'])
            or not number(m['protocol']) or not isinstance(m['storage'], dict)
            or any(k not in STORAGE or not number(v) for k,v in m['storage'].items())
            or not isinstance(m['service_failures'], list) or len(m['service_failures']) > 64
            or any(not isinstance(f, dict) or set(f) != {'service', 'state'}
                   or not isinstance(f['service'], str) or not re.fullmatch(r'[a-f0-9-]{36}', f['service'])
                   or f['state'] not in ('failed', 'exited') for f in m['service_failures'])):
        raise Blocked('invalid health report')
    cli(c, 'message', 'send', '--thread', c['thread'], '--text-stdin',
        text='Owner health from ' + c['route'] + '\n' + encode(m).decode())
    return {'accepted': True}


def serve(handler, c):
    data = sys.stdin.buffer.read(FRAME + 1)
    try:
        if len(data) > FRAME:
            raise Blocked('transport frame too large')
        request = json.loads(data)
        if not isinstance(request, dict):
            raise Blocked('invalid request')
        output = encode(handler(c, request))
    except (ValueError, Blocked) as e:
        output = encode({'blocked': str(e) if isinstance(e, Blocked) else 'invalid request'})
    sys.stdout.buffer.write(output + b'\n')


def main():
    mode, config = sys.argv[1:]
    c = json.loads(Path(config).read_text())
    if mode == 'report':
        if remote(c, collect(c)) != {'accepted': True}:
            raise Blocked('health report was not accepted')
    elif mode == 'receive-health':
        serve(receive_health, c)
    else:
        raise Blocked('unknown mode')


if __name__ == '__main__':
    try:
        main()
    except (Blocked, OSError, ValueError, KeyError, TypeError) as e:
        print(str(e) if isinstance(e, Blocked) else 'invalid configuration or response', file=sys.stderr)
        sys.exit(1)
