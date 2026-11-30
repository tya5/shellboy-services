#!/usr/bin/env python3
"""Drive the live directory and fixed helpers through their public commands."""
import json
import os
import queue
import subprocess
import sys
import tempfile
import threading
from pathlib import Path

team, directory = map(str, map(Path, sys.argv[1:]))
fixture = Path(__file__).parent / 'fixtures' / 'team-exec'


def run(*args, value=None, ok=True):
    result = subprocess.run(args, input=None if value is None else json.dumps(value),
                            text=True, capture_output=True, timeout=15)
    assert (result.returncode == 0) == ok, result
    return result.stdout if ok else result.stderr


with tempfile.TemporaryDirectory(prefix='sb17-', dir='/tmp') as tmp:
    root = Path(tmp)
    admin, relay, receiver, member = (root / name for name in ('admin', 'relay', 'dest', 'member'))
    config, policy, source, sender_cfg, receiver_cfg = (root / f'{name}.json' for name in
                                                        ('service', 'policy', 'source', 'sender', 'receiver'))
    uid = os.geteuid()
    endpoint = lambda path, **role: dict(path=str(path), uid=uid, role=role)
    route = {'from': 'alice', 'to': 'bob'}
    config.write_text(json.dumps(dict(database=str(root / 'db'), sockets=[
        endpoint(admin, kind='admin'), endpoint(relay, kind='exec_relay', **route),
        endpoint(receiver, kind='receiver', **route), endpoint(member, kind='member', member='alice'),
    ])))
    runtime, core = (root / name for name in ('runtime.py', 'core.py'))
    for script in (runtime, core):
        lines = (fixture / script.name).read_text().split('\n', 1)[1]
        script.write_text(f'#!{sys.executable}\n{lines}')
        script.chmod(0o700)
    for name in ('alice', 'bob', 'lock'):
        (root / name).mkdir(mode=0o700)
    sender_cfg.write_text(json.dumps(dict(shellboy=str(core), data_dir=str(root / 'alice'),
                                          recipient='bridge-bob', request_bytes=1024, answer_bytes=1024)))
    receiver_cfg.write_text(json.dumps(dict(shellboy=str(core), data_dir=str(root / 'bob'),
        thread='00000000-0000-0000-0000-000000000001', route='fixture/alice',
        directory_socket=str(receiver), submission_lock_dir=str(root / 'lock'),
        request_bytes=1024, answer_bytes=1024)))
    source.write_text(json.dumps(dict(schema=1, users=[
        dict(id=name, userName=name, displayName=name, active=True) for name in ('alice', 'bob')], groups=[])))
    a, b = 'a' * 64, 'b' * 64
    def write_policy(bound=True, edge=True, container=b):
        text = 'schema=1\nteam="fixture"\n'
        if edge:
            text += '[[tuples]]\nfrom="member:alice"\nto="member:bob"\nrelation="ask"\n'
        if bound:
            text += f'''[[bindings]]
from="alice"
to="bob"
transport="exec"
runtime={json.dumps(str(runtime))}
sender={{container="{a}",binary={json.dumps(team)},config={json.dumps(str(sender_cfg))}}}
receiver={{container="{container}",binary={json.dumps(team)},config={json.dumps(str(receiver_cfg))}}}
'''
        policy.write_text(text + '[relations.ask]\ntransport="restricted-ssh"\nrequest_bytes=1024\nanswer_bytes=1024\n')
    write_policy()
    proc = subprocess.Popen([directory, 'serve', '--config', config], text=True, stdout=subprocess.PIPE)
    ready = queue.Queue()
    threading.Thread(target=lambda: ready.put(proc.stdout.readline()), daemon=True).start()
    try:
        assert ready.get(timeout=10).strip() == 'directory_ready'
        publish = (directory, 'publish', '--socket', admin, '--policy', policy)
        run(*publish, '--members', source)
        run(directory, 'render', '--members', source, '--policy', policy, '--output', root / 'rendered')
        rendered = json.loads((root / 'rendered' / 'directory.json').read_text())
        assert rendered['bindings'][0]['receiver']['container'] == b, rendered
        # Neither a malformed replacement nor editing the offline view changes the live binding.
        (root / 'rendered' / 'directory.json').unlink()
        write_policy(container='alias')
        run(*publish, ok=False)
        run(team, 'exec-bridge', member, ok=False)
        argv_log = root / 'argv.jsonl'
        assert not argv_log.exists()
        for ident in ('00000000-0000-0000-0000-000000000007', '00000000-0000-0000-0000-000000000008'):
            for kind in ('read', 'reply'):
                payload = dict(kind=kind, ask=ident)
                if kind == 'reply':
                    payload['text'] = 'never posted'
                assert 'blocked' in json.loads(run(team, 'exec-sender', sender_cfg, value=payload))
        calls = root / 'alice' / 'cli.jsonl'
        assert all(json.loads(line)[:2] == ['message', 'get'] for line in calls.read_text().splitlines())
        run(team, 'exec-bridge', relay)
        assert (root / 'alice' / 'reply').read_text() == 'A literal reply: $HOME; two words'
        prior_calls = len(calls.read_text().splitlines())
        replied = dict(kind='read', ask='00000000-0000-0000-0000-000000000003')
        assert 'blocked' in json.loads(run(team, 'exec-sender', sender_cfg, value=replied))
        assert all(json.loads(line)[:2] == ['message', 'get']
                   for line in calls.read_text().splitlines()[prior_calls:])
        entries = run(directory, 'activity-export', '--socket', admin).splitlines()
        assert any(json.loads(row)['outcome'] == 'accepted' for row in entries), entries
        expected = {('exec', '-i', '--', a, team, 'exec-sender', str(sender_cfg)),
                    ('exec', '-i', '--', b, team, 'receive-exec-ask', str(receiver_cfg))}
        assert {tuple(json.loads(line)) for line in argv_log.read_text().splitlines()} == expected
        # Removing the policy edge does not require a render or restart; receiver refuses fresh work.
        write_policy(edge=False)
        run(*publish)
        fresh = dict(kind='ask', ask='00000000-0000-0000-0000-000000000099', text='new')
        assert json.loads(run(team, 'receive-exec-ask', receiver_cfg, value=fresh))['blocked'] == 'rejected-no-edge'
        write_policy(bound=False, edge=False)
        run(*publish)
        rows = [json.loads(line) for line in run(directory, 'entitlement-export', '--socket', admin).splitlines()]
        removed = next(row for row in rows if row['subject'] == ['transport-binding', 'alice', 'bob']
                       and row['after'] is None)
        assert removed['before']['receiver']['container'] == b
        before = argv_log.read_bytes()
        run(team, 'exec-bridge', relay, ok=False)
        assert argv_log.read_bytes() == before
    finally:
        proc.terminate()
        proc.wait(timeout=5)
