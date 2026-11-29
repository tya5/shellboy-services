"""Offline integration: python3 tests/team-relay.py /absolute/path/to/shellboy."""
from contextlib import ExitStack
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import select
import shlex
import subprocess
import sys
import tempfile
import threading
import time

BIN = str(Path(sys.argv[1]).resolve())
RELAY = [sys.executable, str(Path(__file__).resolve().parents[1] / 'scripts/team-relay.py')]
ENV = {'PATH': os.environ['PATH'], 'NO_PROXY': '127.0.0.1'}


class Model(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_POST(self):
        request = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
        item = {'type': 'message', 'role': 'assistant', 'id': 'msg_fixture', 'status': 'completed', 'content': [
            {'type': 'output_text', 'text': 'Fixture complete'}]}
        for marker, command in self.server.commands.items():
            latest = next((x for x in reversed(request['input'])
                           if x.get('role') == 'user' or x.get('type') == 'function_call_output'), {})
            if latest.get('role') == 'user' and marker in json.dumps(latest):
                item = {'type': 'function_call', 'name': 'shell', 'call_id': 'call_' + marker,
                        'arguments': json.dumps({'command': command})}
                break
        response = {'id': 'resp_fixture', 'output': [item], 'status': 'completed'}
        events = [{'type': 'response.output_item.done', 'output_index': 0, 'item': item},
                  {'type': 'response.completed', 'response': response}]
        payload = ''.join('event: ' + e['type'] + '\ndata: ' + json.dumps(e) + '\n\n' for e in events).encode()
        self.send_response(200)
        self.send_header('Content-Type', 'text/event-stream')
        self.send_header('Content-Length', str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)


def run(argv, data='', check=True):
    p = subprocess.run(argv, input=data, capture_output=True, text=True, env=ENV, timeout=45)
    if check:
        assert p.returncode == 0, (argv, p.stdout, p.stderr)
    return p


class Owner:
    def __init__(self, root, port):
        self.data = root / 'data'
        self.log = root / 'log'
        self.config = root / 'config.toml'
        root.mkdir()
        self.config.write_text(f"default_connection='fixture'\ndefault_model='fixture'\n"
                               f"[connections.fixture]\nbase_url='http://127.0.0.1:{port}/v1'\n")
        self.start()

    def start(self):
        with self.log.open('ab') as err:
            self.proc = subprocess.Popen([BIN, 'serve', '--data-dir', str(self.data), '--config',
                                          str(self.config)], stdin=subprocess.DEVNULL,
                                         stdout=subprocess.PIPE, stderr=err, env=ENV)
        if not select.select([self.proc.stdout], [], [], 10)[0] or not (
                line := self.proc.stdout.readline()):
            self.stop()
            raise AssertionError(self.log.read_text())
        assert json.loads(line)['event'] == 'ready'

    def stop(self):
        if self.proc.poll() is None:
            run([BIN, '--data-dir', str(self.data), 'shutdown'], check=False)
            try:
                self.proc.wait(timeout=8)
            except subprocess.TimeoutExpired:
                self.proc.terminate()
                self.proc.wait(timeout=8)
        self.proc.stdout.close()

    def cli(self, *argv):
        return json.loads(run([BIN, '--data-dir', str(self.data), *argv]).stdout)['result']

    def thread(self):
        return self.cli('thread', 'create', '--cwd', str(self.config.parent))['thread_id']


def until(f):
    deadline = time.monotonic() + 10
    while time.monotonic() < deadline:
        if value := f():
            return value
        time.sleep(.04)
    raise AssertionError('synthetic condition not reached')


def main():
    with ExitStack() as stack:
        root = Path(stack.enter_context(tempfile.TemporaryDirectory(prefix='team-')))
        ENV['HOME'] = str(root)
        model = stack.enter_context(ThreadingHTTPServer(('127.0.0.1', 0), Model))
        model.commands = {}
        threading.Thread(target=model.serve_forever, daemon=True).start()
        stack.callback(model.shutdown)
        a = Owner(root / 'a', model.server_port)
        stack.callback(a.stop)
        b = Owner(root / 'b', model.server_port)
        stack.callback(b.stop)
        state = root / 'state'
        state.mkdir(mode=0o700)
        at, bt, admin = a.thread(), b.thread(), b.thread()

        def config(name, owner, **extra):
            p = root / (name + '.json')
            p.write_text(json.dumps(dict(shellboy=BIN, data_dir=str(owner.data), **extra)))
            return str(p)

        receiver = RELAY + ['receive-ask', config('receiver', b, thread=bt, route='fixture-a',
                    state_dir=str(state), request_bytes=128, answer_bytes=64)]
        sender = config('sender', a, transport=receiver, recipient='bridge-b',
                        request_bytes=128, answer_bytes=64)
        health = RELAY + ['receive-health', config('health', b, thread=admin, route='fixture-a')]
        run(RELAY + ['report', config('report', a, transport=health)])
        print('health report accepted', flush=True)

        def ask(marker, body):
            model.commands[marker] = shlex.join([BIN, 'message', 'ask', '--to', 'bridge-b', '--text', body])
            a.cli('message', 'send', '--thread', at, '--text', marker)
            try:
                return until(lambda: (a.cli('message', 'list', '--awaiting', '--to', 'bridge-b')['items'] or [None])[-1])['message_id']
            except AssertionError:
                print(a.log.read_text(), a.cli('history', 'list', '--thread', at), file=sys.stderr)
                raise

        def detail(owner, key):
            return owner.cli('message', 'get', '--message', key)['reply']

        def pulse(ok=True):
            return run(RELAY + ['bridge', sender], check=ok)

        def admitted(key):
            return json.loads((state / (key + '.json')).read_text())['message']

        # Keep B's fake model request in flight until the test replies via B's local CLI.
        backing = root / 'gate'
        model.commands['remote_fixture'] = 'while [ ! -f ' + shlex.quote(str(backing)) + ' ]; do sleep 0.1; done'
        key = ask('ask_fixture_1', 'remote_fixture one')
        b.stop()
        assert pulse(False).returncode != 0 and detail(a, key)['state'] == 'pending'
        b.start()
        pulse()
        bid = admitted(key)
        until(lambda: b.cli('message', 'get', '--message', bid)['delivery_status'] == 'applied')
        # Simulate interruption after B commits but before the relay records the B ID.
        record = state / (key + '.json')
        incomplete = json.loads(record.read_text())
        del incomplete['message']
        record.write_text(json.dumps(incomplete))
        pulse()
        assert admitted(key) == bid
        pending = b.cli('message', 'list', '--awaiting', '--owed-by-thread', bt)['items']
        assert [item['message_id'] for item in pending] == [bid]
        b.cli('message', 'reply', '--message', bid, '--text', 'Exact fixture reply')
        backing.touch()
        pulse()
        reply = detail(a, key)
        assert reply['state'] == 'replied'
        assert a.cli('history', 'read', '--node', reply['node_id'], '--limit-bytes', '64')['text'] == 'Exact fixture reply'
        print('receiver outage recovered; exact B reply closed A duty', flush=True)

        backing.unlink()
        key = ask('ask_fixture_2', 'remote_fixture two')
        pulse()
        bid = admitted(key)
        until(lambda: b.cli('message', 'get', '--message', bid)['delivery_status'] == 'applied')
        b.cli('message', 'reply', '--message', bid, '--text', 'x' * 200)
        backing.touch()
        refused = pulse(False)
        assert refused.returncode == 1 and 'byte bound' in refused.stderr, refused
        assert detail(a, key)['state'] == 'pending'
        print('oversized B answer surfaced blocker; A duty remains pending', flush=True)


if __name__ == '__main__':
    main()
