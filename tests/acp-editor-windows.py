"""Windows editor-channel witness using released Core and a scripted ACP client."""
import http.server
import json
import os
from pathlib import Path
import queue
import shlex
import subprocess
import sys
import tempfile
import threading
import uuid
from contextlib import ExitStack

core, bridge, editor = (str(Path(arg).resolve()) for arg in sys.argv[1:])


class Model(http.server.BaseHTTPRequestHandler):
    commands = {}

    def log_message(self, *_):
        pass

    def do_GET(self):
        assert self.path == '/v1/models', self.path
        self.send_response(200)
        self.send_header('Content-Type', 'application/json')
        self.end_headers()
        self.wfile.write(json.dumps(dict(data=[dict(id='fixture'), dict(id='fixture-other')])).encode())

    def do_POST(self):
        request = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
        latest = next(item for item in reversed(request['input'])
                      if item.get('role') == 'user' or item.get('type') == 'function_call_output')
        if latest.get('role') == 'user':
            key, = (key for key in self.commands if key in json.dumps(latest))
            item = dict(type='function_call', name='shell', call_id=key,
                        arguments=json.dumps(dict(command=self.commands[key])))
        else:
            item = dict(type='message', role='assistant', id='fixture-answer', status='completed',
                        content=[dict(type='output_text', text='Editor command finished')])
        self.send_response(200)
        self.send_header('Content-Type', 'text/event-stream')
        self.end_headers()
        for event in [dict(type='response.output_item.done', output_index=0, item=item),
                      dict(type='response.completed', response=dict(id='fixture', output=[item], status='completed'))]:
            self.wfile.write(f'event: {event["type"]}\ndata: {json.dumps(event)}\n\n'.encode())


def start(stack, command, stdin=None, env=None):
    process = subprocess.Popen(command, stdin=stdin, stdout=subprocess.PIPE, env=env)

    def stop():
        if process.poll() is None:
            process.kill()
        process.wait(timeout=15)
        process.stdout.close()
        if process.stdin is not None:
            process.stdin.close()

    stack.callback(stop)
    output = queue.Queue()

    def receive():
        try:
            for line in process.stdout:
                output.put(json.loads(line))
        finally:
            output.put(None)

    threading.Thread(target=receive, daemon=True).start()
    return process, lambda: output.get(timeout=20)


def send(process, frame):
    process.stdin.write((json.dumps(dict(jsonrpc='2.0', **frame)) + '\n').encode())
    process.stdin.flush()


def request(process, receive, ident, method, **params):
    send(process, dict(id=ident, method=method, params=params))
    reply = receive()
    assert reply['id'] == ident and 'result' in reply, reply
    return reply['result']


with (tempfile.TemporaryDirectory() as tmp, ExitStack() as stack,
      http.server.ThreadingHTTPServer(('127.0.0.1', 0), Model) as model):
    threading.Thread(target=model.serve_forever, daemon=True).start()
    stack.callback(model.shutdown)
    project = Path(tmp) / 'project'
    project.mkdir()
    saved = project / 'buffer.txt'
    saved.write_text('saved on disk', encoding='utf-8')
    data = str(Path(tmp) / 'owner')
    config = Path(tmp) / 'config.toml'
    config.write_text("default_connection='fixture'\ndefault_model='fixture'\n"
                      f"[connections.fixture]\nbase_url='http://127.0.0.1:{model.server_port}/v1'\n"
                      "[shell]\ndescribe_calls=false\n", encoding='utf-8')
    owner_env = os.environ.copy()
    owner_env.pop('SHELLBOY_THREAD_ID', None)
    _, event = start(stack, [core, '--data-dir', data, 'serve', '--config', str(config)], env=owner_env)
    assert event()['event'] == 'ready'
    command = [bridge, '--shellboy', core, '--data-dir', data]

    def editor_session():
        process, receive = start(stack, command, subprocess.PIPE)
        request(process, receive, 1, 'initialize', protocolVersion=1, clientCapabilities={
            'session': {'notices': {}}, 'fs': {'readTextFile': True, 'writeTextFile': True}})
        return process, receive

    first, rx = editor_session()
    thread = request(first, rx, 2, 'session/new', cwd=str(project), mcpServers=[])['sessionId']
    # This adapter only supplies fixture stdin and propagates the native exit. It
    # does not set routing; the editor subprocess inherits Core's Thread-shell env.
    adapter = project / 'run-editor.py'
    adapter.write_text(f"""import subprocess, sys
from pathlib import Path
args = sys.argv[2:]
payload = Path(args[0] + '.stdin').read_bytes() if args[0] in ('plan', 'write') else None
result = subprocess.run([{editor!r}, *args], input=payload)
raise SystemExit(result.returncode)
""", encoding='utf-8')

    def cli(*args):
        result = subprocess.run([core, '--data-dir', data, *args],
                                capture_output=True, timeout=25)
        assert result.returncode == 0, (args, result.stdout, result.stderr)
        return json.loads(result.stdout)['result']

    def begin(*args, payload=None):
        if payload is not None:
            (project / (args[0] + '.stdin')).write_bytes(payload)
        key = 'editor-' + uuid.uuid4().hex
        argv = [sys.executable, str(adapter), key, *args]
        if os.name == 'nt':
            command = '& ' + ' '.join("'" + arg.replace("'", "''") + "'" for arg in argv)
            command += '; exit $LASTEXITCODE'
        else:
            command = shlex.join(argv)
        Model.commands[key] = command
        turn = cli('message', 'send', '--thread', thread, '--text', key)['turn_id']
        return turn, command

    def finish(turn, command):
        wait = cli('wait', '--conditions-json', json.dumps([dict(type='turn_completed', turn_id=turn)]))
        assert wait['status'] == 'satisfied', wait
        executions = cli('shell', 'list', '--thread', thread)['items']
        execution, = (item for item in executions if item.get('command_excerpt') == command)
        reply = cli('shell', 'read', '--execution', execution['execution_id'])
        return execution['exit_code'], json.loads(reply['text'])

    def call(*args, payload=None):
        return finish(*begin(*args, payload=payload))

    assert call('ping') == (0, {'ok': True})
    second, second_rx = editor_session()
    request(second, second_rx, 2, 'session/resume', sessionId=thread, cwd=str(project), mcpServers=[])
    notice = second_rx()['params']
    assert notice['sessionId'] == thread and notice['update']['sessionUpdate'] == 'notice'
    request(second, second_rx, 3, 'session/close', sessionId=thread)
    assert call('ping') == (0, {'ok': True})

    entries = [dict(content='Inspect buffer', priority='high', status='in_progress')]
    assert call('plan', payload=json.dumps(entries).encode()) == (0, {'ok': True})
    update = rx()['params']
    assert update['sessionId'] == thread and update['update']['entries'] == entries, update

    def edit(method, params, result, *args, payload=None):
        started = begin(*args, payload=payload)
        frame = rx()
        assert frame['method'] == method and frame['params']['sessionId'] == thread, frame
        assert saved.samefile(frame['params']['path']), frame
        for key, value in params.items():
            assert frame['params'][key] == value, frame
        send(first, dict(id=frame['id'], result=result))
        code, reply = finish(*started)
        assert code == 0, reply
        return reply

    unsaved = 'unsaved\n' * 1500
    assert edit('fs/read_text_file', {}, {'content': unsaved}, 'read', 'buffer.txt') == {
        'ok': True, 'content': unsaved}
    contents = 'replacement\n' * 1500
    assert edit('fs/write_text_file', {'content': contents}, {}, 'write', 'buffer.txt',
                payload=contents.encode()) == {'ok': True}
    assert saved.read_text(encoding='utf-8') == 'saved on disk'
    request(first, rx, 3, 'session/close', sessionId=thread)
    code, reply = call('ping')
    assert code != 0 and reply['error']['code'] == 'no_editor', reply
    request(second, second_rx, 4, 'session/resume', sessionId=thread, cwd=str(project), mcpServers=[])
    assert call('ping') == (0, {'ok': True})
    request(second, second_rx, 5, 'session/close', sessionId=thread)
    subprocess.run([core, '--data-dir', data, 'shutdown'], check=True, timeout=15, capture_output=True)

print('Scripted ACP editor channel: 1 passed (claim, ping, plan, read, write, close)')
