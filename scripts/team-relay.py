#!/usr/bin/env python3
"""Fixed-route team transport; one bounded exchange per invocation."""
import fcntl
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import uuid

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
    if not isinstance(result, dict):
        raise Blocked('invalid receiver response')
    if 'blocked' in result:
        message = result['blocked']
        if message == 'saved message exceeds the route byte bound':
            raise Blocked('saved answer exceeds the route byte bound')
        if message == 'remote duty closed without an answer':
            raise Blocked(message)
        raise Blocked('receiver could not confirm the exchange')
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
    sys.stdout.buffer.write(output)



def exact_id(value):
    return isinstance(value, str) and re.fullmatch(
        r'[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}', value)


def body(c, node, bound):
    page = cli(c, 'history', 'read', '--node', node, '--limit-bytes', str(bound))
    value = page['text']
    if page.get('next_cursor') or page.get('next_offset') is not None or len(value.encode()) > bound:
        raise Blocked('saved message exceeds the route byte bound')
    return value


def publish(path, value):
    fd, tmp = tempfile.mkstemp(dir=path.parent)
    try:
        with os.fdopen(fd, 'w') as f:
            json.dump(value, f)
            f.flush()
            os.fsync(f.fileno())
        os.replace(tmp, path)
        directory = os.open(path.parent, os.O_RDONLY)
        try:
            os.fsync(directory)
        finally:
            os.close(directory)
    finally:
        if os.path.exists(tmp):
            os.unlink(tmp)


def receive_ask(c, m):
    if not exact_id(m.get('ask')):
        raise Blocked('invalid exchange ID')
    kind = m.get('kind')
    expected = {'kind', 'ask'} | ({'text'} if kind == 'ask' else set())
    if set(m) != expected or kind not in ('ask', 'observe'):
        raise Blocked('invalid bridge request')
    state = Path(c['state_dir'])
    path = state / (m['ask'] + '.json')
    # This private directory belongs to precisely one authenticated route.
    with (state / 'lock').open('a') as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        row = json.loads(path.read_text()) if path.exists() else None
        if kind == 'ask':
            text = m['text']
            if not isinstance(text, str) or len(text.encode()) > c['request_bytes']:
                raise Blocked('request exceeds the route byte bound')
            digest = hashlib.sha256(text.encode()).hexdigest()
            if row and row['digest'] != digest:
                raise Blocked('exchange is already bound to a different request')
            if row is None:
                observed = cli(c, 'status', '--limit', '1', envelope=True)['operation_id']
                instance = observed.rsplit(':', 1)[0]
                op = instance + ':' + str(uuid.uuid4())
                row = {'digest': digest, 'operation': op}
                publish(path, row)
                accepted = cli(c, 'message', 'ask', '--thread', c['thread'],
                               '--sender-label', c['route'], '--text-stdin', text=text, op=op)
                row['message'] = accepted['message_id']
                publish(path, row)
        if row is None:
            return {'state': 'absent'}
        if 'message' not in row:
            # Never submit a second mutation when the earlier admission is uncertain.
            receipt = cli(c, 'operation', 'get', '--operation', row['operation'])
            result = receipt.get('outcome') or {}
            message = (result.get('result') or {}).get('message_id')
            if not exact_id(message) or receipt.get('result_uncertain') or receipt.get('result_expired'):
                raise Blocked('remote admission is unresolved; reconcile the original receipt')
            row['message'] = message
            publish(path, row)
        detail = cli(c, 'message', 'get', '--message', row['message'])
        reply = detail.get('reply') or {}
        if reply.get('state') == 'replied':
            return {'state': 'replied', 'text': body(c, reply['node_id'], c['answer_bytes'])}
        if reply.get('state') not in ('pending', 'awaiting_own_ask'):
            raise Blocked('remote duty closed without an answer')
        return {'state': 'pending'}


def relay_ask(c, ask):
    remote_state = remote(c, {'kind': 'observe', 'ask': ask})
    if remote_state == {'state': 'absent'}:
        remote_state = remote(c, {'kind': 'ask', 'ask': ask,
                                 'text': body(c, ask, c['request_bytes'])})
    if remote_state.get('state') == 'replied':
        text = remote_state['text']
        if not isinstance(text, str) or len(text.encode()) > c['answer_bytes']:
            raise Blocked('saved answer exceeds the route byte bound')
        cli(c, 'message', 'reply', '--message', ask, '--text-stdin', text=text)
    elif remote_state != {'state': 'pending'}:
        raise Blocked('unexpected bridge response')


def bridge(c):
    cursor = None
    blocked = False
    while True:
        args = ['message', 'list', '--awaiting', '--to', c['recipient']]
        if cursor:
            args += ['--cursor', cursor]
        page = cli(c, *args)
        for item in page['items']:
            ask = item['message_id']
            try:
                relay_ask(c, ask)
            except Blocked as e:
                print(f'{ask}: {e}', file=sys.stderr)
                blocked = True
        cursor = page.get('next_cursor')
        if not cursor:
            break
    if blocked:
        raise Blocked('one or more bridge exchanges need attention')


def main():
    mode, config = sys.argv[1:]
    c = json.loads(Path(config).read_text())
    if mode in ('bridge', 'receive-ask'):
        for field in ('answer_bytes', 'request_bytes'):
            if type(c[field]) is not int or not 1 <= c[field] <= 8192:
                raise Blocked('route byte bounds must be integers from 1 to 8192')
    if mode == 'bridge' and not re.fullmatch(r'bridge-[a-z0-9-]+', c['recipient']):
        raise Blocked('use a dedicated bridge-* recipient, never human')
    if mode == 'report':
        if remote(c, collect(c)) != {'accepted': True}:
            raise Blocked('health report was not accepted')
    elif mode == 'receive-health':
        serve(receive_health, c)
    elif mode == 'receive-ask':
        serve(receive_ask, c)
    elif mode == 'bridge':
        bridge(c)
    else:
        raise Blocked('unknown mode')


if __name__ == '__main__':
    try:
        main()
    except (Blocked, OSError, ValueError, KeyError, TypeError) as e:
        print(str(e) if isinstance(e, Blocked) else 'invalid configuration or response', file=sys.stderr)
        sys.exit(1)
