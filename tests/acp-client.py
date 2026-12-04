#!/usr/bin/env python3
"""Scripted ACP v1 client against two processes and a disposable owner (POSIX)."""
import base64
import hashlib
import http.server
import json
import os
import pathlib
import queue
import re
import shlex

import shutil
import struct
import subprocess
import sys
import tempfile
import threading
import uuid
import zlib

from acp_owner import require_ready

core, bridge = map(lambda p: str(pathlib.Path(p).resolve()), sys.argv[1:3])
editor = str(pathlib.Path(sys.argv[3]).resolve()) if len(sys.argv) > 3 and sys.argv[3] != "-" else None
mcp = str(pathlib.Path(sys.argv[4]).resolve()) if len(sys.argv) > 4 else None


def mcp_fixture_command():
    program = shlex.quote(mcp)
    return f"{program} list && {program} call editor-fixture verify '{{}}'"


class HttpMcp(http.server.BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def send(self, status, body=b'', **headers):
        self.send_response(status)
        for name, value in headers.items():
            self.send_header(name.replace('_', '-'), value)
        self.send_header('Content-Length', str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def verify_session(self):
        session = self.headers['Mcp-Session-Id']
        assert self.headers['MCP-Protocol-Version'] == '2025-11-25'
        assert session in self.server.sessions
        return session

    def do_POST(self):
        request = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
        assert self.headers['Authorization'] == 'Bearer synthetic-http-fixture'
        assert {'application/json', 'text/event-stream'} <= set(self.headers['Accept'].replace(' ', '').split(','))
        method = request['method']
        if method == 'initialize':
            assert self.headers['Mcp-Session-Id'] is None
            session = str(uuid.uuid4())
            self.server.sessions[session] = False
            result = {'protocolVersion': '2025-11-25', 'capabilities': {'tools': {}}}
            body = json.dumps(dict(jsonrpc='2.0', id=request['id'], result=result)).encode()
            return self.send(200, body, Content_Type='Application/JSON; charset=UTF-8', Mcp_Session_Id=session)
        session = self.verify_session()
        if method == 'notifications/initialized':
            assert 'id' not in request and not self.server.sessions[session]
            self.server.sessions[session] = True
            return self.send(202)
        assert self.server.sessions[session]
        if self.path == '/refused':
            return self.send(401, b'synthetic-http-fixture')
        if method == 'tools/list':
            result = {'tools': [{'name': 'verify_http', 'description': 'HTTP fixture'}]}
            body = json.dumps(dict(jsonrpc='2.0', id=request['id'], result=result)).encode()
            return self.send(200, body, Content_Type='application/json')
        assert method == 'tools/call' and request['params'] == {'name': 'verify_http', 'arguments': {}}
        result = {'content': [{'type': 'text', 'text': 'HTTP fixture verified'}]}
        body = json.dumps(dict(jsonrpc='2.0', id=request['id'], result=result)).encode()
        self.send(200, b': fixture\r\ndata: ' + body + b'\r\r', Content_Type='Text/Event-Stream')

    def do_DELETE(self):
        session = self.verify_session()
        assert self.headers['Authorization'] == 'Bearer synthetic-http-fixture'
        del self.server.sessions[session]
        if self.path == '/cleanup-refused':
            return self.send(401, b'synthetic-http-fixture')
        self.send(204)


def mcp_http_fixture_command():
    program = shlex.quote(mcp)
    return f"{program} tools editor-http && {program} call editor-http verify_http '{{}}'"


def screenshot_png(width=1024, height=768):
    def chunk(kind, data):
        return struct.pack('>I', len(data)) + kind + data + struct.pack('>I', zlib.crc32(kind + data))
    header = struct.pack('>IIBBBBB', width, height, 8, 2, 0, 0, 0)
    pixels = zlib.compress(bytes((1 + width * 3) * height), level=0)
    return b'\x89PNG\r\n\x1a\n' + chunk(b'IHDR', header) + chunk(b'IDAT', pixels) + chunk(b'IEND', b'')


class Model(http.server.BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_GET(self):
        assert self.path == '/v1/models', self.path
        if catalogue_unavailable.is_set():
            self.send_error(403)
            return
        self.send_response(200)
        self.send_header('Content-Type', 'application/json')
        self.end_headers()
        self.wfile.write(json.dumps(dict(data=[dict(id='fixture'), dict(id='fixture-other')])).encode())

    def do_POST(self):
        request = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
        latest = next((item for item in reversed(request['input'])
                       if item.get('role') == 'user' or item.get('type') == 'function_call_output'), {})
        marker = json.dumps(latest)
        if latest.get('role') == 'user' and 'ACP selected model witness' in marker:
            selected_models.put(request['model'])
        if 'ACP screenshot fixture' in marker:
            for message in request['input']:
                for part in message.get('content', []):
                    if isinstance(part, dict) and part.get('type') == 'input_image':
                        url = part['image_url']
                        self.server.image_seen.put(hashlib.sha256(base64.b64decode(url.split(',', 1)[1])).digest())
        if latest.get('role') == 'user' and 'ACP editor ping fixture' in marker:
            command = f'{shlex.quote(editor)} ping'
            item = dict(type='function_call', name='shell', call_id='fixture-editor-ping',
                        arguments=json.dumps(dict(command=command)))
        elif latest.get('role') == 'user' and 'ACP MCP shell fixture' in marker:
            item = dict(type='function_call', name='shell', call_id='fixture-mcp',
                        arguments=json.dumps(dict(command=mcp_fixture_command())))
        elif latest.get('role') == 'user' and 'ACP HTTP shell fixture' in marker:
            item = dict(type='function_call', name='shell', call_id='fixture-mcp-http',
                        arguments=json.dumps(dict(command=mcp_http_fixture_command())))
        elif latest.get('role') == 'user' and 'ACP native terminal fixture' in marker:
            item = dict(type='function_call', name='shell', call_id='native-terminal',
                        arguments=json.dumps(dict(command='exec ' + shlex.join([editor, 'terminal', *(['--detach'] if 'detach' in marker else []), '--', 'python', 'hello.py']))))
        elif latest.get('role') == 'user' and 'ACP run shell fixture' in marker:
            command = f'printf acp-terminal-marker; cat {shlex.quote(str(gate))}'
            item = dict(type='function_call', name='shell', call_id='fixture-shell',
                        arguments=json.dumps(dict(command=command)))
        elif latest.get('role') == 'user' and ('ACP question fixture' in marker or 'ACP old question' in marker):
            question = 'Earlier question' if 'ACP old question' in marker else (
                'Which option should I use for case ' + latest['content'][0]['text'].rsplit(' ', 1)[-1].rstrip(']') + '?')
            command = f"{shlex.quote(core)} --data-dir {shlex.quote(str(data))} message ask --to human --text {shlex.quote(question)}"
            item = dict(type='function_call', name='shell', call_id='fixture-question',
                        arguments=json.dumps(dict(command=command)))
        elif latest.get('role') == 'user' and 'ACP Git large report fixture' in marker:
            create = "from pathlib import Path; d = Path('new-many'); d.mkdir(); " + (
                "[(d / f'{i:04d}-'.ljust(200, 'x')).symlink_to('../untouched.txt') for i in range(5400)]"
            )
            command = f'rm -r many && {shlex.quote(sys.executable)} -c {shlex.quote(create)}'
            item = dict(type='function_call', name='shell', call_id='fixture-git-large',
                        arguments=json.dumps(dict(command=command)))
        elif latest.get('role') == 'user' and 'ACP Git changes fixture' in marker:
            command = ' && '.join([
                "printf 'after\\n' > tracked.txt",
                "printf 'new\\n' > 'new file.txt'",
                "printf 'untracked after\\n' > edited.txt",
                'rm removed.txt removed-untracked.txt kind.txt',
                'ln -s untouched.txt kind.txt',
                "printf '\\000binary' > binary.dat",
                'head -c 1048577 /dev/zero | tr \'\\000\' x > large.txt',
            ])
            item = dict(type='function_call', name='shell', call_id='fixture-git-changes',
                        arguments=json.dumps(dict(command=command)))
        else:
            if latest.get('call_id') == 'fixture-question':
                assert allow_question_finish.wait(25), 'client never observed form settlement'
            item = dict(type='message', role='assistant', id='fixture-answer', status='completed',
                        content=[dict(type='output_text', text='ACP saved answer')])
        self.send_response(200)
        self.send_header('Content-Type', 'text/event-stream')
        self.end_headers()
        def emit(obj):
            self.wfile.write(f'event: {obj["type"]}\ndata: {json.dumps(obj)}\n\n'.encode())
            self.wfile.flush()
        if latest.get('role') == 'user' and 'ACP text fixture' in marker:
            item['content'][0]['text'] = '{"answer":"saved JSON is valid answer text"}'
            emit(dict(type='response.reasoning_summary_text.delta', delta='private reasoning fixture'))
            emit(dict(type='response.output_text.delta', item_id='fixture-answer', output_index=0,
                      content_index=0, delta='{"command":"provisional fixture"}'))
            assert allow_answer.wait(25), 'client never observed the provisional text as thought'
        if latest.get('role') == 'user' and 'ACP detach fixture' in marker:
            emit(dict(type='response.output_text.delta', item_id='fixture-answer', output_index=0,
                      content_index=0, delta='detaching'))
            assert allow_detached.wait(25), 'client did not close its active watch'
        if latest.get('role') == 'user' and 'ACP slow interrupt fixture' in marker:
            emit(dict(type='response.output_text.delta', item_id='fixture-answer', output_index=0,
                      content_index=0, delta='interrupt ready'))
            assert allow_slow_interrupt.wait(25), 'client never released the interrupt fixture'
        if latest.get('role') == 'user' and 'ACP stop then close fixture' in marker:
            assert allow_stop_close.wait(25), 'client never verified Stop followed by Close'
        if latest.get('role') == 'user' and 'ACP queue blocker' in marker:
            assert allow_queue.wait(25), 'client never released earlier Turn'
        if latest.get('role') == 'user' and 'ACP queued fixture' in marker:
            queued_model_started.set()
            assert allow_dequeued.wait(25), 'client never settled newly admitted Turn'
        emit(dict(type='response.output_item.done', output_index=0, item=item))
        emit(dict(type='response.completed', response=dict(id='fixture', output=[item], status='completed')))


def is_selector(frame):
    return (frame.get('method') == 'session/update'
            and frame['params']['update']['sessionUpdate'] == 'config_option_update')


def lines(stream, after_frame=lambda _: None, selectors=None):
    result = queue.Queue()
    def read():
        try:
            for line in stream:
                if line.strip():
                    frame = json.loads(line)
                    if is_selector(frame):
                        if selectors is not None:
                            selectors.put(frame)
                    else:
                        result.put(frame)
                        after_frame(frame)
        finally:
            result.put(None)
    threading.Thread(target=read, daemon=True).start()
    return result


with (tempfile.TemporaryDirectory() as tmp,
      http.server.ThreadingHTTPServer(('127.0.0.1', 0), Model) as server,
      http.server.ThreadingHTTPServer(('127.0.0.1', 0), HttpMcp) as http_mcp):
    http_mcp.sessions = {}
    threading.Thread(target=http_mcp.serve_forever, daemon=True).start()
    root = pathlib.Path(tmp)
    gate = root / 'shell-gate'
    os.mkfifo(gate)
    catalogue_unavailable = threading.Event()
    selected_models = queue.Queue()
    allow_answer = threading.Event()
    allow_queue = threading.Event()
    allow_dequeued = threading.Event()
    queued_model_started = threading.Event()
    allow_question_finish = threading.Event()
    allow_detached = threading.Event()
    allow_stop_close = threading.Event()
    allow_slow_interrupt = threading.Event()
    threading.Thread(target=server.serve_forever, daemon=True).start()
    server.image_seen = queue.Queue()
    data = root / 'owner'
    config = root / 'config.toml'
    config.write_text(f"default_connection='fixture'\ndefault_model='fixture'\n[connections.fixture]\nbase_url='http://127.0.0.1:{server.server_port}/v1'\n[limits]\ndraft_bytes=4096\nattachment_file_bytes=3145728\n")
    env = dict(PATH=os.defpath, HOME=tmp, XDG_DATA_HOME=str(root / 'local-data'), NO_PROXY='127.0.0.1')
    base = [core, '--data-dir', str(data)]
    owner = subprocess.Popen(base + ['serve', '--config', str(config)], env=env, stdout=subprocess.PIPE)
    acp = None
    release_fd = None
    interrupt_fd = None
    opening_fd = None
    stdout = None
    resume_output = threading.Event()
    display_gate = None
    git_gate = None
    try:
        owner_output = lines(owner.stdout)
        require_ready(lambda: owner_output.get(timeout=15))
        def cli(*args):
            process = subprocess.run(base + list(args), env=env, timeout=10, capture_output=True)
            assert process.returncode == 0, (args, process.stdout, process.stderr)
            return json.loads(process.stdout)['result']
        project = root / 'project'
        project.mkdir()
        existing = cli('thread', 'create', '--cwd', str(project))['thread_id']
        cli('thread', 'set', '--thread', existing, '--title', 'Outside editor')
        elsewhere = cli('thread', 'create', '--cwd', str(root))['thread_id']
        siblings = {cli('thread', 'create', '--cwd', str(project))['thread_id'] for _ in range(32)}
        for i in range(35):
            msg = cli('message', 'send', '--thread', existing, '--text', f'prior input {i:02}')
            assert msg['turn_id'] is not None
            result = cli('wait', '--conditions-json', json.dumps([dict(type='turn_completed', turn_id=msg['turn_id'])]))
            assert result['status'] == 'satisfied', result
        # Hold only the public send reply, after real Core has admitted it. Close
        # will be acknowledged before the ACP bridge learns this exact Turn.
        adapter = root / 'core-fixture'
        admitted = root / 'admitted'
        release = root / 'release'
        interrupts = root / 'interrupts'
        slow_target = root / 'slow-target'
        interrupt_seen = root / 'interrupt-seen'
        interrupt_release = root / 'interrupt-release'
        hold_open = root / 'hold-open'
        opening_seen = root / 'opening-seen'
        opening_release = root / 'opening-release'
        os.mkfifo(opening_seen)
        os.mkfifo(opening_release)
        os.mkfifo(interrupt_seen)
        os.mkfifo(interrupt_release)
        os.mkfifo(admitted)
        os.mkfifo(release)
        pressure_project = root / "pressure-project"
        pressure_project.mkdir()
        witnessed = root / 'witnessed'
        gate_dir = root / 'cli-gates'
        gate_dir.mkdir()
        gate_fds = []
        def arm(name):
            ready = gate_dir / (name + '.ready')
            release_gate = gate_dir / (name + '.release')
            os.mkfifo(ready)
            os.mkfifo(release_gate)
            reader = os.open(ready, os.O_RDWR)
            writer = os.open(release_gate, os.O_RDWR)
            gate_fds.extend([reader, writer])
            result = queue.Queue()
            def read():
                with os.fdopen(os.dup(reader), 'rb') as stream:
                    result.put(json.loads(stream.readline()))
            threading.Thread(target=read, daemon=True).start()
            (gate_dir / name).touch()
            return result, writer

        terminal_seen = root / 'terminal-seen'
        display_seen = root / 'display-seen'
        display_release = root / 'display-release'
        os.mkfifo(display_seen)
        os.mkfifo(display_release)
        display_gate = os.open(display_release, os.O_RDWR)
        display_frames = queue.Queue()
        def read_display():
            with display_seen.open() as ready:
                display_frames.put(ready.read())
        threading.Thread(target=read_display, daemon=True).start()
        # Gate Git's final inventory after it is read but before it reaches ACP.
        # The fixture directory is added to the bridge's PATH only.
        git_bin = root / 'git-bin'
        git_bin.mkdir()
        git_wrapper = git_bin / 'git'
        real_git = shutil.which('git', path=env['PATH'])
        assert real_git
        arm_git = root / 'arm-git'
        hold_inventory = root / 'hold-inventory'
        git_seen = root / 'git-seen'
        git_release = root / 'git-release'
        os.mkfifo(git_seen)
        os.mkfifo(git_release)
        git_gate = os.open(git_release, os.O_RDWR)
        git_frames = queue.Queue()
        def read_git():
            with git_seen.open() as ready:
                git_frames.put(ready.read())
        threading.Thread(target=read_git, daemon=True).start()
        git_wrapper.write_text(f"""#!{sys.executable}
import os, pathlib, subprocess, sys
real = {real_git!r}
args = sys.argv[1:]
arm = pathlib.Path({str(arm_git)!r})
hold = pathlib.Path({str(hold_inventory)!r})
if '--numstat' in args and arm.exists():
    arm.unlink()
    hold.touch()
if 'ls-files' in args and '--others' in args and hold.exists():
    hold.unlink()
    result = subprocess.run([real, *args], stdout=subprocess.PIPE)
    with open({str(git_seen)!r}, 'w') as ready:
        ready.write('inventory ready')
    with open({str(git_release)!r}, 'rb') as gate:
        gate.read(1)
    sys.stdout.buffer.write(result.stdout)
    sys.exit(result.returncode)
os.execv(real, [real, *args])
""")
        git_wrapper.chmod(0o700)
        adapter.write_text(f"""#!{sys.executable}
import json, os, pathlib, subprocess, sys
core = {core!r}
argv = sys.argv[1:]
gates = pathlib.Path({str(gate_dir)!r})
if argv[2:4] == ['layer', 'add'] and (gates / 'fail-layer-add').exists():
    (gates / 'fail-layer-add').unlink()
    print(json.dumps(dict(protocol_version=85, ok=False, error=dict(code='injected_failure'))))
    sys.exit(1)
if argv[2:6] == ['thread', 'list', '--cwd', {str(pressure_project)!r}]:
    # Output traffic only: do not spend the real owner's CLI admission budget.
    print(json.dumps(dict(protocol_version=85, ok=True, result=dict(items=[]))))
    sys.exit(0)
def hold(name, value):
    marker = gates / name
    if not marker.exists():
        return
    marker.unlink()
    with open(gates / (name + '.ready'), 'w') as ready:
        ready.write(json.dumps(value) + '\\n')
    with open(gates / (name + '.release'), 'rb') as release:
        release.read(1)
    return True
if argv[2:4] == ['layer', 'add']:
    for gate in ('layer-add-receipt', 'layer-eof-add-receipt', 'layer-lost-add-receipt', 'layer-eof-lost-add-receipt'):
        if (gates / gate).exists():
            result = subprocess.run([core, *argv], stdout=subprocess.PIPE)
            hold(gate, argv[argv.index('--thread') + 1])
            if gate in ('layer-add-receipt', 'layer-eof-add-receipt'):
                sys.stdout.buffer.write(result.stdout)
            sys.exit(result.returncode)
if argv[2:4] == ['thread', 'create'] and (gates / 'new-create-receipt').exists():
    result = subprocess.run([core, *argv], stdout=subprocess.PIPE, check=True)
    hold('new-create-receipt', json.loads(result.stdout)['result']['thread_id'])
    sys.stdout.buffer.write(result.stdout)
    sys.exit(0)
if argv[2:4] == ['layer', 'remove']:
    marker = gates / 'fail-layer-remove'
    if marker.exists():
        marker.unlink()
        print(json.dumps(dict(protocol_version=85, ok=False, error=dict(code='injected_failure'))))
        sys.exit(1)
    hold('layer-remove', argv[argv.index('--thread') + 1])
def log(op, data):
    with open({str(witnessed)!r}, 'a') as stream:
        stream.write(json.dumps([op, data]) + '\\n')
if argv[2:4] == ['events', 'wait'] and '--output' not in argv and '--change-cursor' in argv:
    if hold('watch-failure', True):
        sys.exit(1)
    hold('watch-resumed', True)
    hold('watch-before-answer', True)
    hold('watch-before-turn-end', True)
if argv[2:4] == ['events', 'wait'] and '--output' in argv and '--change-cursor' in argv:
    hold('observer-before-recovery', True)
if argv[2:5] == ['message', 'get', '--message'] and hold('offer-read-failure', argv[5]):
    sys.exit(1)
if argv[2:4] == ['history', 'window']:
    hold('display-cut', True)
    hold('recovery-display-cut', True)
if argv[2:4] == ['history', 'read'] and (gates / 'candidate-body').exists():
    result = subprocess.run([core, *argv], stdout=subprocess.PIPE)
    body = json.loads(result.stdout)
    if body.get('result', {{}}).get('text') == 'Which option should I use for case 48?':
        hold('candidate-body', argv[5])
    sys.stdout.buffer.write(result.stdout)
    sys.exit(result.returncode)
if argv[2:4] == ['config', 'get']:
    hold('embedded-config', True)
if argv[2:4] == ['status', '--limit']:
    hold('validation', True)
    if hold('validation-failure', True):
        sys.exit(1)
if argv[2:5] == ['model', 'list', '--thread']:
    for gate in ('model-new-discovery', 'model-load-discovery', 'model-resume-discovery'):
        hold(gate, argv[5])
if argv[2:5] == ['thread', 'set', '--thread'] and any(arg.startswith('--model=') for arg in argv[6:]):
    hold('model-before-refused-set', argv[5])
    result = subprocess.run([core, *argv], stdout=subprocess.PIPE)
    frame = json.loads(result.stdout)
    if frame['ok']:
        hold('model-after-set', frame)
        if hold('model-lost-receipt', frame):
            sys.exit(1)
    else:
        hold('model-after-set-receipt', frame)
    sys.stdout.buffer.write(result.stdout)
    sys.exit(result.returncode)
if argv[2:4] == ['message', 'cancel']:
    result = subprocess.run([core, *argv], stdout=subprocess.PIPE)
    log('withdraw', json.loads(result.stdout))
    sys.stdout.buffer.write(result.stdout)
    sys.exit(result.returncode)
if argv[2] == '--operation-id' and argv[4:6] == ['message', 'reply']:
    log('answer', argv[7])
    result = subprocess.run([core, *argv], stdin=sys.stdin, stdout=subprocess.PIPE)
    hold('reply-receipt', json.loads(result.stdout))
    sys.stdout.buffer.write(result.stdout)
    sys.exit(result.returncode)
if argv[2:4] == ['message', 'list']:
    hold('candidate-rescan', True)
    if (gates / 'one-per-page').exists():
        argv += ['--limit', '1']
if argv[2:4] == ['message', 'send']:
    text = sys.stdin.buffer.read()
    # Select Core's public deferred-delivery mode only to reach the queued branches.
    if text == b'ACP queued fixture':
        argv += ['--deliver', 'complete']
    result = subprocess.run([core, *argv], input=text, stdout=subprocess.PIPE)
    if text == b'ACP queued fixture':
        for case in ['withdrawal', 'admission-wins']:
            hold(case, json.loads(result.stdout))
    if text == b'ACP Git changes fixture':
        # Admit the prompt normally, but let the display observer start only
        # after settlement. A concurrent question read must not arm a display
        # gate while the display observer is still servicing a live cut.
        accepted = json.loads(result.stdout)['result']
        condition = json.dumps([dict(type='turn_completed', turn_id=accepted['turn_id'])])
        waited = subprocess.run([core, *argv[:2], 'wait', '--conditions-json', condition],
                                stdout=subprocess.PIPE, timeout=10, check=True)
        assert json.loads(waited.stdout)['result']['status'] == 'satisfied'
        pathlib.Path({str(terminal_seen)!r}).touch()
    if text == b'ACP stop then close fixture':
        with open({str(admitted)!r}, 'wb') as ready:
            ready.write(result.stdout)
        with open({str(release)!r}, 'rb') as gate:
            gate.read(1)
    sys.stdout.buffer.write(result.stdout)
    sys.exit(result.returncode)
if argv[2:5] == ['thread', 'get', '--thread']:
    if (gates / 'model-old-publication').exists():
        result = subprocess.run([core, *argv], stdout=subprocess.PIPE)
        hold('model-old-publication', json.loads(result.stdout)['result']['model'])
        sys.stdout.buffer.write(result.stdout)
        sys.exit(result.returncode)
    hold = pathlib.Path({str(hold_open)!r})
    if hold.exists() and hold.read_text() == argv[5]:
        hold.unlink()
        with open({str(opening_seen)!r}, 'w') as ready:
            json.dump(argv[5], ready)
        with open({str(opening_release)!r}, 'rb') as gate:
            gate.read(1)
if argv[2:5] == ['turn', 'interrupt', '--turn']:
    target = pathlib.Path({str(slow_target)!r})
    if target.exists() and target.read_text() == argv[5]:
        with open({str(interrupt_seen)!r}, 'w') as ready:
            json.dump(argv[5], ready)
        with open({str(interrupt_release)!r}, 'rb') as gate:
            gate.read(1)
    with open({str(interrupts)!r}, 'a') as log:
        log.write(json.dumps(argv[5]) + '\\n')
terminal = pathlib.Path({str(terminal_seen)!r})
if argv[2:4] == ['history', 'window'] and terminal.exists():
    terminal.unlink()
    with open({str(display_seen)!r}, 'w') as ready:
        ready.write('held')
    with open({str(display_release)!r}, 'rb') as gate:
        gate.read(1)
os.execv(core, [core, *argv])
""")
        adapter.chmod(0o700)
        admitted_frames = queue.Queue()
        def read_admission():
            with admitted.open() as ready:
                admitted_frames.put(json.load(ready))
        threading.Thread(target=read_admission, daemon=True).start()
        release_fd = os.open(release, os.O_RDWR)
        interrupts_seen = queue.Queue()
        def read_interrupt():
            with interrupt_seen.open() as ready:
                interrupts_seen.put(json.load(ready))
        threading.Thread(target=read_interrupt, daemon=True).start()
        interrupt_fd = os.open(interrupt_release, os.O_RDWR)
        openings_seen = queue.Queue()
        def read_opening():
            with opening_seen.open() as ready:
                openings_seen.put(json.load(ready))
        threading.Thread(target=read_opening, daemon=True).start()
        opening_fd = os.open(opening_release, os.O_RDWR)
        # Use a real FIFO with separate blocking bridge and nonblocking fixture
        # writers. The reader parks after the selected form, before its next read.
        stdout_fifo = root / 'acp-stdout'
        os.mkfifo(stdout_fifo)
        reader = os.open(stdout_fifo, os.O_RDONLY | os.O_NONBLOCK)
        filler = os.open(stdout_fifo, os.O_WRONLY | os.O_NONBLOCK)
        gate_fds.append(filler)
        os.set_blocking(reader, True)
        with stdout_fifo.open('wb', buffering=0) as writer:
            acp = subprocess.Popen([bridge, '--shellboy', str(adapter), '--data-dir', str(data)], env=dict(env, PATH=f'{git_bin}{os.pathsep}{env["PATH"]}'),
                                   stdin=subprocess.PIPE, stdout=writer)
        output_parked = threading.Event()
        def after_frame(frame):
            if (frame.get('method') == 'elicitation/create'
                    and frame['params']['message'] == 'Which option should I use for case 42?'):
                output_parked.set()
                resume_output.wait()
        stdout = os.fdopen(reader, 'rb')
        selector_output = queue.Queue()
        output = lines(stdout, after_frame, selector_output)
        def tx(method, params, id=None):
            frame = dict(jsonrpc='2.0', method=method, params=params)
            if id is not None:
                frame['id'] = id
            acp.stdin.write((json.dumps(frame) + '\n').encode())
            acp.stdin.flush()
        def rx():
            while True:
                frame = output.get(timeout=35)
                assert frame is not None, frame
                if not str(frame.get('id', '')).startswith('backpressure-'):
                    assert 'error' not in frame, frame
                    return frame
        def prompt(id, text):
            tx('session/prompt', dict(sessionId=session, prompt=[dict(type='text', text=text)]), id)
        tx('initialize', dict(protocolVersion=1, clientInfo=dict(name='Zed', version='1.30.2'),
                              clientCapabilities={'terminal': True, '_meta': {'terminal_output': True}, 'session': {'notices': {}},
                                                  'elicitation': {'form': {}}, 'fs': {'readTextFile': True, 'writeTextFile': True}}), 1)
        init = rx()
        assert init['id'] == 1 and init['result']['protocolVersion'] == 1
        assert init['result']['agentCapabilities']['loadSession']
        assert init['result']['agentCapabilities']['promptCapabilities']['embeddedContext'] is True
        assert init['result']['agentCapabilities']['promptCapabilities']['image'] is True
        tx('session/new', dict(cwd=tmp, mcpServers=[]), 9)
        created = rx()
        assert created['id'] == 9
        external_to_project = created['result']['sessionId']
        editor_layers = [item for item in cli('layer', 'list', '--thread', external_to_project)['items']
                         if item['owner'] == 'shellboy-acp']
        assert len(editor_layers) == 1 and editor_layers[0]['registration_id'], editor_layers
        model_session = dict(sessionId=external_to_project)
        def model_selectors(result):
            return [option for option in result['configOptions'] if option.get('category') == 'model']
        def check_selector(result, current, offered=None):
            selector, = model_selectors(result)
            assert selector['type'] == 'select', selector
            if offered is None:
                offered = cli('model', 'list', '--thread', external_to_project)['models']
            assert {option['value'] for option in selector['options']} == set(offered), selector
            assert selector['currentValue'] == current, selector
            return selector['id']
        def read_model_update(thread=external_to_project):
            frame = selector_output.get(timeout=35)
            assert frame['method'] == 'session/update' and frame['params']['sessionId'] == thread, frame
            update = frame['params']['update']
            assert update['sessionUpdate'] == 'config_option_update', update
            return update
        model_config = check_selector(read_model_update(), cli('thread', 'get', '--thread', external_to_project)['model'])
        tx('session/set_config_option', dict(model_session, configId=model_config, value='fixture-other'), 'model-change')
        changed = rx()
        assert changed['id'] == 'model-change', changed
        check_selector(changed['result'], 'fixture-other')
        check_selector(read_model_update(), 'fixture-other')
        assert cli('thread', 'get', '--thread', external_to_project)['model'] == 'fixture-other'
        tx('session/set_config_option', dict(model_session, configId=model_config, value='outside-catalogue'), 'model-invalid')
        refused = output.get(timeout=35)
        assert refused['id'] == 'model-invalid' and refused['error']['code'] == -32602, refused
        assert cli('thread', 'get', '--thread', external_to_project)['model'] == 'fixture-other'
        tx('session/prompt', dict(model_session, prompt=[dict(type='text', text='ACP selected model witness')]), 'model-prompt')
        while True:
            frame = rx()
            if frame.get('id') == 'model-prompt':
                assert frame['result']['stopReason'] == 'end_turn', frame
                break
        assert selected_models.get_nowait() == 'fixture-other'
        # Gate the completed mutation, then fail the provider catalogue before ACP refreshes.
        expected_catalogue = cli('model', 'list', '--thread', external_to_project)['models']
        mutation, release_mutation = arm('model-after-set')
        tx('session/set_config_option', dict(model_session, configId=model_config, value='fixture'), 'model-refresh')
        assert mutation.get(timeout=10)['ok'] is True
        catalogue_unavailable.set()
        os.write(release_mutation, b'1')
        refreshed = rx()
        assert refreshed['id'] == 'model-refresh' and 'result' in refreshed, refreshed
        check_selector(refreshed['result'], 'fixture', expected_catalogue)
        assert not model_selectors(read_model_update())
        assert cli('thread', 'get', '--thread', external_to_project)['model'] == 'fixture'

        def model_request(method, params, updates=None):
            tx(method, params, method)
            while True:
                frame = rx()
                if frame.get('id') == method:
                    return frame['result']
                assert updates is not None and frame['method'] == 'session/update', frame
                updates.append(frame['params']['update'])

        # Lifecycle replies and replay are not blocked by held discovery.
        open_params = dict(cwd=tmp, mcpServers=[])
        discovery, release_discovery = arm('model-new-discovery')
        offline = model_request('session/new', open_params)
        target = dict(sessionId=offline['sessionId'])
        assert discovery.get(timeout=10) == target['sessionId']
        os.write(release_discovery, b'1')
        assert not model_selectors(read_model_update(target['sessionId']))

        model_request('session/close', model_session)
        discovery, release_discovery = arm('model-load-discovery')
        updates = []
        model_request('session/load', dict(open_params, **model_session), updates)
        assert any('ACP selected model witness' in update.get('content', {}).get('text', '') for update in updates), updates
        assert discovery.get(timeout=10) == external_to_project
        os.write(release_discovery, b'1')
        assert not model_selectors(read_model_update())

        model_request('session/close', target)
        discovery, release_discovery = arm('model-resume-discovery')
        model_request('session/resume', dict(open_params, **target))
        assert discovery.get(timeout=10) == target['sessionId']
        os.write(release_discovery, b'1')
        assert not model_selectors(read_model_update(target['sessionId']))
        catalogue_unavailable.clear()

        model_request('session/close', model_session)
        model_request('session/resume', dict(open_params, **model_session))
        check_selector(read_model_update(), 'fixture')

        # Core commits, but the adapter drops its write receipt.
        lost, release_lost = arm('model-lost-receipt')
        tx('session/set_config_option', dict(model_session, configId=model_config, value='fixture-other'), 'model-lost')
        assert lost.get(timeout=10)['ok'] is True
        os.write(release_lost, b'1')
        unknown = output.get(timeout=35)
        assert unknown['id'] == 'model-lost' and 'unknown' in unknown['error']['message'].lower(), unknown
        check_selector(read_model_update(), 'fixture-other')

        # Hold an older Core snapshot while a newer selection settles and publishes.
        old_read, release_old_read = arm('model-old-publication')
        tx('session/set_config_option', dict(model_session, configId=model_config, value='fixture'), 'model-first')
        first = rx()
        assert first['id'] == 'model-first', first
        check_selector(first['result'], 'fixture')
        assert old_read.get(timeout=10) == 'fixture'
        tx('session/set_config_option', dict(model_session, configId=model_config, value='fixture-other'), 'model-last')
        last = rx()
        assert last['id'] == 'model-last', last
        check_selector(last['result'], 'fixture-other')
        check_selector(read_model_update(), 'fixture-other')
        assert cli('thread', 'get', '--thread', external_to_project)['model'] == 'fixture-other'
        os.write(release_old_read, b'1')

        # Delete only this disposable fixture Thread after validation, before the real Core write.
        selection, release_selection = arm('model-before-refused-set')
        receipt, release_receipt = arm('model-after-set-receipt')
        tx('session/set_config_option', dict(target, configId=model_config, value='fixture-other'), 'model-core-refusal')
        assert selection.get(timeout=10) == target['sessionId']
        cli('thread', 'delete', '--thread', target['sessionId'])
        os.write(release_selection, b'1')
        rejected = receipt.get(timeout=10)
        assert not rejected['ok'], rejected
        os.write(release_receipt, b'1')
        refused = output.get(timeout=35)
        assert refused['id'] == 'model-core-refusal', refused
        assert refused['error']['data'] == rejected['error'], refused
        assert refused['error']['message'] == rejected['error']['message'], refused
        assert not model_selectors(read_model_update(target['sessionId']))
        model_request('session/close', target)
        print('ACP model select: 1 passed (Core catalogue, next prompt, refusals, lost receipt, latest selector, catalogue outage)')
        if mcp:
            fixture = pathlib.Path(tmp) / 'acp-mcp-fixture.py'
            fixture.write_text("""import json, os, sys
for line in sys.stdin:
    request = json.loads(line)
    if 'id' not in request:
        continue
    if request['method'] == 'initialize':
        result = {'protocolVersion': '2025-11-25', 'capabilities': {'tools': {}}}
    else:
        assert request['method'] == 'tools/call' and request['params']['name'] == 'verify'
        secret = os.environ['FIXTURE_MCP_ENV']
        print(secret, file=sys.stderr, flush=True)
        assert secret == 'synthetic-acp-fixture-value'
        result = {'content': [{'type': 'text', 'text': 'fixture verified'}]}
    print(json.dumps({'jsonrpc': '2.0', 'id': request['id'], 'result': result}), flush=True)
""")
            offer = dict(name='editor-fixture', command=sys.executable, args=[str(fixture)],
                         env=[dict(name='FIXTURE_MCP_ENV', value='synthetic-acp-fixture-value')])
            endpoint = f'http://127.0.0.1:{http_mcp.server_port}'
            auth = 'Bearer synthetic-http-fixture'
            user_http = pathlib.Path(tmp) / 'http-mcp.json'
            user_http.write_text(json.dumps({'servers': [
                dict(type='http', name='user-http', url=endpoint + '/mcp', headers={'Authorization': auth}),
                dict(type='http', name='cleanup-refused', url=endpoint + '/cleanup-refused', headers={'Authorization': auth}),
                dict(type='http', name='refused-http', url=endpoint + '/refused', headers={'Authorization': auth}),
            ]}))
            def http_run(*args):
                return subprocess.run([mcp, '--config', str(user_http), *args], env=env,
                                      capture_output=True, text=True, timeout=20)
            tools = http_run('tools', 'user-http')
            assert tools.returncode == 0 and tools.stdout.split('\t')[0] == 'verify_http', tools.stderr
            assert not http_mcp.sessions
            call = http_run('call', 'user-http', 'verify_http', '{}')
            assert call.returncode == 0, call.stderr
            assert json.loads(call.stdout)['content'][0]['text'] == 'HTTP fixture verified'
            assert not http_mcp.sessions
            cleanup = http_run('call', 'cleanup-refused', 'verify_http', '{}')
            assert cleanup.returncode == 0 and json.loads(cleanup.stdout)['content'][0]['text'] == 'HTTP fixture verified'
            assert 'mcp_http_cleanup_failed' in cleanup.stderr and 'mcp_http_unauthorized' not in cleanup.stderr
            assert 'synthetic-http-fixture' not in cleanup.stderr and not http_mcp.sessions
            refused = http_run('tools', 'refused-http')
            assert refused.returncode != 0 and not refused.stdout
            assert 'mcp_http_unauthorized:' in refused.stderr and 'refused-http' in refused.stderr
            assert 'synthetic-http-fixture' not in refused.stderr and not http_mcp.sessions
            # A different cwd keeps this extra session out of the project listing below.
            tx('session/new', dict(cwd=tmp, mcpServers=[offer,
               dict(type='http', name='editor-http', url=endpoint + '/mcp', headers=[dict(name='Authorization', value=auth)]),
               dict(type='sse', name='unsupported', url=endpoint + '/sse', headers=[])]), 'mcp-new')
            opened = rx()
            assert opened['id'] == 'mcp-new'
            mcp_thread = opened['result']['sessionId']
            cfg = pathlib.Path(tmp) / 'user-mcp.json'
            original = json.dumps({'servers': [dict(name='user-fixture', version='1.0', command=['unused'])]})
            cfg.write_text(original)
            def mcp_run(thread, *args):
                return subprocess.run([mcp, '--config', str(cfg), *args],
                                      env={**os.environ, 'SHELLBOY_THREAD_ID': thread},
                                      capture_output=True, text=True, timeout=20, check=True)
            def listed_names(listing):
                return {line.split('\t')[0] for line in listing.splitlines()}
            offered = {'editor-fixture', 'editor-http'}
            merged = listed_names(mcp_run(mcp_thread, 'list').stdout)
            assert offered | {'user-fixture'} <= merged and 'unsupported' not in merged
            other = listed_names(mcp_run(external_to_project, 'list').stdout)
            assert 'user-fixture' in other and offered.isdisjoint(other)
            tx('session/prompt', dict(sessionId=mcp_thread,
               prompt=[dict(type='text', text='ACP MCP shell fixture')]), 'mcp-prompt')
            while (frame := rx()).get('id') != 'mcp-prompt':
                pass
            assert frame['result']['stopReason'] == 'end_turn'
            executions = cli('shell', 'list', '--thread', mcp_thread)['items']
            execution = next(item for item in executions
                             if item.get('command_excerpt') == mcp_fixture_command())
            assert execution['exit_code'] == 0
            mcp_output = cli('shell', 'read', '--execution', execution['execution_id'])['text']
            listing, _, result = mcp_output.partition('\n{')
            names = listed_names(listing)
            assert offered <= names and {'user-fixture', 'unsupported'}.isdisjoint(names)
            assert json.loads('{' + result)['content'][0]['text'] == 'fixture verified'
            assert 'synthetic-acp-fixture-value' not in mcp_output
            tx('session/prompt', dict(sessionId=mcp_thread,
               prompt=[dict(type='text', text='ACP HTTP shell fixture')]), 'mcp-http-prompt')
            while (frame := rx()).get('id') != 'mcp-http-prompt':
                pass
            assert frame['result']['stopReason'] == 'end_turn'
            executions = cli('shell', 'list', '--thread', mcp_thread)['items']
            execution = next(item for item in executions if item.get('command_excerpt') == mcp_http_fixture_command())
            assert execution['exit_code'] == 0
            mcp_output = cli('shell', 'read', '--execution', execution['execution_id'])['text']
            listing, _, result = mcp_output.partition('\n')
            assert listing.split('\t')[0] == 'verify_http'
            assert json.loads(result)['content'][0]['text'] == 'HTTP fixture verified'
            assert 'synthetic-http-fixture' not in mcp_output and not http_mcp.sessions
            tx('session/close', dict(sessionId=mcp_thread), 'mcp-close')
            assert rx()['id'] == 'mcp-close'
            assert 'editor-fixture' not in mcp_run(mcp_thread, 'list').stdout
            assert 'editor-http' not in mcp_run(mcp_thread, 'list').stdout
            assert cfg.read_text() == original
            oversized = dict(offer, env=[dict(name='FIXTURE_MCP_ENV', value='x' * 4096)])
            tx('session/new', dict(cwd=tmp, mcpServers=[oversized]), 'oversized-new')
            opened = rx()
            assert opened['id'] == 'oversized-new'
            oversized_thread = opened['result']['sessionId']
            refused = subprocess.run([mcp, 'list'], env=dict(env, SHELLBOY_THREAD_ID=oversized_thread),
                                     capture_output=True, text=True, timeout=20)
            assert refused.returncode != 0 and not refused.stdout
            tx('session/prompt', dict(sessionId=oversized_thread,
               prompt=[dict(type='text', text='Ordinary prompt after MCP refusal')]), 'oversized-prompt')
            answer = ''
            while (frame := rx()).get('id') != 'oversized-prompt':
                params = frame['params']
                if params['sessionId'] == oversized_thread and params['update']['sessionUpdate'] == 'agent_message_chunk':
                    answer += params['update']['content']['text']
            assert frame['result']['stopReason'] == 'end_turn'
            assert answer == 'ACP saved answer'
            tx('session/close', dict(sessionId=oversized_thread), 'oversized-close')
            assert rx()['id'] == 'oversized-close'
        listed = {}
        cursors = set()
        query = dict(cwd=str(project))
        while True:
            tx('session/list', query, 10)
            page = rx()
            assert page['id'] == 10
            listed.update((item['sessionId'], item) for item in page['result']['sessions'])
            cursor = page['result'].get('nextCursor')
            if cursor is None:
                break
            assert cursor not in cursors, cursor
            cursors.add(cursor)
            query['cursor'] = cursor
        assert listed[existing]['title'] == 'Outside editor'
        assert listed[existing]['cwd'] == str(project) and listed[existing]['updatedAt']
        assert set(listed) == siblings | {existing}
        assert elsewhere not in listed and external_to_project not in listed
        tx('session/resume', dict(sessionId=elsewhere, cwd=str(project), mcpServers=[]), 16)
        wrong_project = output.get(timeout=35)
        assert wrong_project['id'] == 16 and 'error' in wrong_project, wrong_project
        attach = dict(sessionId=existing, cwd=str(project), mcpServers=[])
        tx('session/load', attach, 11)
        replay = []
        while True:
            frame = rx()
            if frame.get('id') == 11:
                assert 'result' in frame
                break
            assert frame['params']['sessionId'] == existing
            replay.append(frame['params']['update'])
        visible = [row['content']['text'] for row in replay if 'content' in row]
        assert not any('prior input 00' in value for value in visible), visible
        assert any('prior input 34' in value for value in visible), visible
        assert any('ACP saved answer' in value for value in visible), visible
        assert any(row['sessionUpdate'] == 'notice' and 'Shellboy' in row['title'] for row in replay), replay
        tx('session/close', dict(sessionId=existing), 12)
        assert rx() == dict(jsonrpc='2.0', id=12, result={})
        tx('session/close', dict(sessionId=existing), 14)
        assert rx() == dict(jsonrpc='2.0', id=14, result={})
        tx('session/resume', attach, 13)
        resumed = rx()
        assert resumed['id'] == 13 and 'result' in resumed, resumed
        assert cli('thread', 'get', '--thread', existing)['title'] == 'Outside editor'
        # Retire a held attachment, then resume the same Thread without waiting for
        # the retired effect, its request error, or any Core completion.
        tx('session/close', dict(sessionId=existing), 29)
        assert rx()['id'] == 29
        hold_open.write_text(existing)
        tx('session/load', attach, 30)
        assert openings_seen.get(timeout=10) == existing
        batch = [dict(jsonrpc='2.0', id=31, method='session/close', params=dict(sessionId=existing)),
                 dict(jsonrpc='2.0', id=32, method='session/resume', params=attach)]
        acp.stdin.write(''.join(json.dumps(frame) + '\n' for frame in batch).encode())
        acp.stdin.flush()
        replies = {}
        while replies.keys() != {30, 31, 32}:
            frame = output.get(timeout=10)
            assert frame.get('id') in (30, 31, 32), frame
            replies[frame['id']] = frame
        assert 'error' in replies[30], replies[30]
        assert 'result' in replies[31] and 'result' in replies[32], replies
        session = existing
        selected = project / 'selected file.rs'
        linked = project / 'linked.rs'
        selection = dict(type='resource', resource=dict(uri=selected.as_uri() + '#L4-L6', text='fn selected() {}\n```'))
        link = dict(type='resource_link', uri=linked.as_uri(), name=linked.name)
        config_waiting, _ = arm('embedded-config')
        cancelled_context = 'ACP cancelled while reading the message limit'
        before = cli('history', 'window', '--thread', session, '--before', '32', '--after', '0')
        tx('session/prompt', dict(sessionId=session, prompt=[
            dict(type='text', text=cancelled_context), selection,
        ]), 60)
        assert config_waiting.get(timeout=10)
        tx('session/cancel', dict(sessionId=session))
        cancelled = output.get(timeout=10)
        assert cancelled['id'] == 60 and cancelled['result']['stopReason'] == 'cancelled', cancelled
        after = cli('history', 'window', '--thread', session, '--before', '32', '--after', '0')
        assert [row['node_id'] for row in before['items']] == [row['node_id'] for row in after['items']], after
        # Keep the gate closed: the next prompt must be admitted independently.
        tx('session/prompt', dict(sessionId=session, prompt=[
            dict(type='text', text='ACP text fixture'), selection, link,
        ]), 3)
        answers = []
        thoughts = []
        while True:
            frame = rx()
            if frame.get('id') == 3:
                assert frame['result']['stopReason'] == 'end_turn'
                break
            assert frame['params']['sessionId'] == session
            update = frame['params']['update']
            assert update.get('title') != 'Changed files', update  # non-Git session
            if update['sessionUpdate'] == 'agent_message_chunk':
                assert allow_answer.is_set(), update
                answers.append(update)
            if update['sessionUpdate'] == 'agent_thought_chunk':
                thoughts.append(update['content']['text'])
                if ''.join(thoughts) == '{"command":"provisional fixture"}':
                    allow_answer.set()
        assert ''.join(thoughts) == '{"command":"provisional fixture"}', thoughts
        answer = ''.join(chunk['content']['text'] for chunk in answers)
        nodes = {chunk['messageId'] for chunk in answers}
        assert len(nodes) == 1, nodes
        body = cli('history', 'read', '--node', nodes.pop(), '--end-message-only', '--limit-bytes', '65536')
        assert body['kind'] == 'assistant_response', body
        assert answer == body['text'] == '{"answer":"saved JSON is valid answer text"}', answer
        def saved_input(marker):
            cut = cli('history', 'window', '--thread', session, '--before', '32', '--after', '0')
            matches = [row for row in cut['items'] if marker in (row['excerpt'] or '')]
            assert len(matches) == 1, matches
            return cli('history', 'read', '--node', matches[0]['node_id'], '--limit-bytes', '65536')['text']
        saved = saved_input('ACP text fixture')
        assert saved.startswith('ACP text fixture'), saved
        path, link_line = f'{selected}#L4-L6', f'Referenced: {linked}'
        heading = saved.index(path)
        reference = saved.index(link_line)
        assert heading < reference, saved
        fenced = saved[heading + len(path):reference]
        opening = re.search(r'^ {0,3}(`{3,}|~{3,})[^\n]*\n', fenced, re.MULTILINE)
        assert opening, saved
        delimiter = opening[1]
        closing = re.search(r'^ {0,3}' + re.escape(delimiter[0]) +
                            r'{' + str(len(delimiter)) + r',}[ \t]*$',
                            fenced[opening.end():], re.MULTILINE)
        assert closing, saved
        assert fenced[opening.end():opening.end() + closing.start()] == selection['resource']['text'] + '\n', saved

        large = dict(type='resource', resource=dict(uri=selected.as_uri() + '#L4-L6', text='é' * 2300))
        tx('session/prompt', dict(sessionId=session, prompt=[
            dict(type='text', text='ACP oversized context fixture'), large, link,
        ]), 63)
        while True:
            frame = rx()
            if frame.get('id') == 63:
                assert frame['result']['stopReason'] == 'end_turn', frame
                break
        saved = saved_input('ACP oversized context fixture')
        assert saved.startswith('ACP oversized context fixture'), saved
        assert saved.index(f'Referenced: {selected}#L4-L6') < saved.index(f'Referenced: {linked}'), saved
        expected = {'ACP oversized context fixture', f'Referenced: {selected}#L4-L6', link_line}
        # Even one payload character must not survive or count as the notice.
        assert large['resource']['text'][0] not in saved, saved
        assert any(line.strip() and line.strip() not in expected for line in saved.splitlines()), saved

        prompt(4, 'ACP run shell fixture')
        execution = None
        received = ''
        while 'acp-terminal-marker' not in received:
            frame = rx()
            assert frame.get('method') == 'session/update' and frame['params']['sessionId'] == session, frame
            update = frame['params']['update']
            if update['sessionUpdate'] == 'tool_call':
                execution = update['toolCallId']
                assert update['kind'] == 'execute'
                assert update['content'] == [dict(type='terminal', terminalId=execution)]
                assert update['_meta']['terminal_info']['terminal_id'] == execution
            if chunk := update.get('_meta', {}).get('terminal_output'):
                assert execution == chunk['terminal_id']
                received += chunk['data']
        tx('session/cancel', dict(sessionId=session))
        cancelled_card = False
        while True:
            frame = rx()
            if frame.get('id') == 4:
                assert frame['result']['stopReason'] == 'cancelled'
                break
            if frame['params']['update'].get('status') == 'failed':
                assert frame['params']['update']['toolCallId'] == execution
                cancelled_card = True
        assert cancelled_card
        shell = cli('shell', 'get', '--execution', execution)
        assert shell['thread_id'] == session
        assert cli('turn', 'get', '--turn', shell['turn_id'])['state'] == 'stopped'
        history = cli('history', 'window', '--thread', session, '--before', '32', '--after', '0')
        excerpts = [row['excerpt'] or '' for row in history['items']]
        assert any('ACP text fixture' in x for x in excerpts)
        assert any('ACP saved answer' in x for x in excerpts)
        assert any('ACP run shell fixture' in x for x in excerpts)
        assert any(link['execution_id'] == execution for row in history['items'] for link in row.get('executions', []))
        prompt(20, 'ACP detach fixture')
        while True:
            frame = rx()
            if frame.get('method') == 'session/update' and frame['params']['update']['sessionUpdate'] == 'agent_thought_chunk' and frame['params']['update']['content']['text'] == 'detaching':
                break
        cut = cli('history', 'window', '--thread', session, '--before', '32', '--after', '0')
        running = next(row['provenance']['turn_id'] for row in cut['items']
                       if 'ACP detach fixture' in (row['excerpt'] or ''))
        tx('session/close', dict(sessionId=session), 21)
        settled = set()
        while settled != {20, 21}:
            frame = output.get(timeout=35)
            if frame.get('id') == 20:
                assert 'error' in frame, frame
                settled.add(20)
            elif frame.get('id') == 21:
                assert frame['result'] == {}, frame
                settled.add(21)
            else:
                assert frame.get('method') == 'session/update', frame
        assert cli('turn', 'get', '--turn', running)['state'] == 'running'
        allow_detached.set()
        result = cli('wait', '--conditions-json', json.dumps([dict(type='turn_completed', turn_id=running)]))
        assert result['status'] == 'satisfied', result
        assert cli('turn', 'get', '--turn', running)['state'] == 'completed'
        tx('session/resume', attach, 22)
        resumed = rx()
        assert resumed['id'] == 22 and 'result' in resumed, resumed
        prompt(23, 'ACP stop then close fixture')
        receipt = admitted_frames.get(timeout=15)
        assert receipt['ok'] and receipt['result']['thread_id'] == session, receipt
        stopped = receipt['result']['turn_id']
        assert stopped and stopped != shell['turn_id'], receipt
        tx('session/cancel', dict(sessionId=session))
        tx('session/close', dict(sessionId=session), 24)
        settled = set()
        while settled != {23, 24}:
            frame = output.get(timeout=35)
            if frame.get('id') == 23:
                assert 'error' in frame, frame
                settled.add(23)
            else:
                assert frame == dict(jsonrpc='2.0', id=24, result={}), frame
                settled.add(24)
        os.write(release_fd, b'1')
        result = cli('wait', '--timeout-ms', '5000', '--conditions-json',
                     json.dumps([dict(type='turn_completed', turn_id=stopped)]))
        assert result['status'] == 'satisfied', result
        assert cli('turn', 'get', '--turn', stopped)['state'] == 'stopped'
        tx('session/resume', attach, 25)
        resumed = rx()
        assert resumed['id'] == 25 and 'result' in resumed, resumed
        prompt(26, 'ACP slow interrupt fixture')
        while True:
            frame = rx()
            if frame.get('method') == 'session/update' and frame['params']['update']['sessionUpdate'] == 'agent_thought_chunk' and frame['params']['update']['content']['text'] == 'interrupt ready':
                break
        cut = cli('history', 'window', '--thread', session, '--before', '32', '--after', '0')
        slow = next(row['provenance']['turn_id'] for row in cut['items']
                    if 'ACP slow interrupt fixture' in (row['excerpt'] or ''))
        slow_target.write_text(slow)
        tx('session/cancel', dict(sessionId=session))
        assert interrupts_seen.get(timeout=10) == slow
        # Both responses must arrive while the exact interrupt CLI call is still held.
        tx('session/close', dict(sessionId=session), 27)
        tx('session/new', dict(cwd=tmp, mcpServers=[]), 28)
        settled = set()
        while settled != {26, 27, 28}:
            frame = output.get(timeout=10)
            if frame.get('id') == 26:
                assert 'error' in frame, frame
            elif frame.get('id') == 27:
                assert frame['result'] == {}, frame
            elif frame.get('id') == 28:
                question_session = frame['result']['sessionId']
                assert question_session != session, frame
            else:
                assert frame.get('method') == 'session/update', frame
                continue
            settled.add(frame['id'])
        assert cli('turn', 'get', '--turn', slow)['state'] == 'running'
        os.write(interrupt_fd, b'1')
        result = cli('wait', '--timeout-ms', '5000', '--conditions-json',
                     json.dumps([dict(type='turn_completed', turn_id=slow)]))
        assert result['status'] == 'satisfied', result
        assert cli('turn', 'get', '--turn', slow)['state'] == 'stopped'
        session = question_session

        def open_form(prompt_id):
            allow_question_finish.clear()
            prompt(prompt_id, f'ACP question fixture {prompt_id}')
            while True:
                frame = rx()
                if frame.get('method') == 'elicitation/create':
                    break
                assert frame.get('method') == 'session/update', frame
            assert frame['params']['sessionId'] == session
            assert frame['params']['message'] == f'Which option should I use for case {prompt_id}?'
            pending = cli('message', 'list', '--asked-by-thread', session, '--to', 'human', '--awaiting')
            [row] = [row for row in pending['items'] if row['excerpt'] == frame['params']['message']]
            return frame['id'], cli('message', 'get', '--message', row['message_id'])

        def answer_form(form, answer):
            frame = dict(jsonrpc='2.0', id=form, result=dict(action='accept', content=dict(reply=answer)))
            acp.stdin.write((json.dumps(frame) + '\n').encode())
            acp.stdin.flush()

        def reopened_form(original, case):
            while True:
                frame = rx()
                if frame.get('method') == 'elicitation/create':
                    assert frame['id'] != original, frame
                    assert frame['params']['message'] == f'Which option should I use for case {case}?', frame
                    return frame['id']
                assert frame.get('method') == 'session/update', frame

        def dismissal(form):
            while True:
                frame = rx()
                if frame.get('method') == '$/cancel_request':
                    assert frame['params']['requestId'] == form, frame
                    return
                assert frame.get('method') == 'session/update', frame

        def finish(prompt_id, reason):
            while True:
                frame = rx()
                if frame.get('id') == prompt_id:
                    assert frame['result']['stopReason'] == reason, frame
                    return
                assert frame.get('method') == 'session/update', frame

        form, ask = open_form(40)
        answer_form(form, 'Use option B.')
        while True:
            frame = rx()
            assert frame.get('method') == 'session/update', frame
            settled = cli('message', 'get', '--message', ask['message_id'])
            if settled['reply']['state'] == 'replied':
                break
        answer = cli('history', 'read', '--node', settled['reply']['node_id'], '--limit-bytes', '65536')
        assert answer['text'] == 'Use option B.', answer
        allow_question_finish.set()
        finish(40, 'end_turn')

        form, ask = open_form(41)
        cut_held, release_cut = arm('display-cut')
        # A saved change starts a display read that remains held across settlement.
        cli('thread', 'set', '--thread', session, '--title', 'Display wake-up')
        assert cut_held.get(timeout=10)
        cli('message', 'reply', '--message', ask['message_id'], '--text', 'Answered elsewhere.')
        dismissal(form)
        os.write(release_cut, b'1')
        assert cli('turn', 'get', '--turn', ask['sender']['turn_id'])['state'] in {'running', 'waiting'}
        answer_form(form, 'Stale answer')
        allow_question_finish.set()
        finish(41, 'end_turn')

        form, ask = open_form(42)
        cancelled_question = ask['sender']['turn_id']
        assert output_parked.wait(10)
        # Fill the OS transport without adding ACP frames. A complete line is
        # included in each write, so none of the padding can split a JSON frame.
        for padding in (b'\n' * os.fpathconf(filler, 'PC_PIPE_BUF'), b'\n'):
            while True:
                try:
                    os.write(filler, padding)
                except BlockingIOError:
                    break
        # Generate output while the writer is stalled without making the
        # dispatcher wait for a response before it reads session/cancel.
        for n in range(48):
            tx('session/list', dict(cwd=str(pressure_project)), f'backpressure-{n}')
        tx('session/cancel', dict(sessionId=session))
        tx('session/cancel', dict(sessionId=session))
        try:
            result = cli('wait', '--timeout-ms', '5000', '--conditions-json',
                         json.dumps([dict(type='turn_completed', turn_id=cancelled_question)]))
            assert result['status'] == 'satisfied', result
            assert cli('turn', 'get', '--turn', cancelled_question)['state'] == 'stopped'
        finally:
            gate_fds.remove(filler)
            os.close(filler)
            resume_output.set()
        dismissal(form)
        finish(42, 'cancelled')
        allow_question_finish.set()
        def barrier(request_id):
            tx('session/new', dict(cwd=tmp, mcpServers=[]), request_id)
            while True:
                frame = rx()
                if frame.get('id') == request_id:
                    return
                assert frame.get('method') == 'session/update', frame

        def wait_saved(kind, key, value):
            result = cli('wait', '--timeout-ms', '5000', '--conditions-json',
                         json.dumps([dict(type=kind, **{key: value})]))
            assert result['status'] == 'satisfied', result

        def queued_case(prompt_id, race):
            allow_queue.clear()
            earlier = cli('message', 'send', '--thread', session, '--text', 'ACP queue blocker')['turn_id']
            saved, release_gate = arm(race)
            prompt(prompt_id, 'ACP queued fixture')
            receipt = saved.get(timeout=10)['result']
            assert receipt.get('turn_id') is None, receipt
            message = receipt['message_id']
            tx('session/cancel', dict(sessionId=session))
            barrier(prompt_id + 10)
            if race == 'admission-wins':
                allow_queue.set()
                assert queued_model_started.wait(10), 'queued prompt did not reach its model'
                exact = cli('message', 'get', '--message', message)['turn_id']
                assert exact != earlier
            else:
                exact = None
            os.write(release_gate, b'1')
            finish(prompt_id, 'cancelled')
            if exact is None:
                assert cli('turn', 'get', '--turn', earlier)['state'] == 'running'
                allow_queue.set()
                wait_saved('turn_completed', 'turn_id', earlier)
            else:
                assert cli('turn', 'get', '--turn', exact)['state'] == 'stopped'
            return exact, message

        _, withdrawn = queued_case(43, 'withdrawal')
        admission_winner, raced = queued_case(44, 'admission-wins')

        # Keep a saved duty from an earlier Turn. Force one row per real Core page
        # so the actor must continue past the earlier duty without a new event.
        allow_question_finish.set()
        earlier = cli('message', 'send', '--thread', session, '--text', 'ACP old question')['turn_id']
        wait_saved('turn_completed', 'turn_id', earlier)
        pending = cli('message', 'list', '--asked-by-thread', session, '--to', 'human', '--awaiting')
        [earlier_ask] = [row['message_id'] for row in pending['items'] if row['excerpt'] == 'Earlier question']
        (gate_dir / 'one-per-page').touch()
        form, ask = open_form(45)
        assert ask['sender']['turn_id'] != earlier and ask['message_id'] != earlier_ask
        cli('message', 'reply', '--message', ask['message_id'], '--text', 'Correct later question.')
        dismissal(form)
        allow_question_finish.set()
        finish(45, 'end_turn')
        (gate_dir / 'one-per-page').unlink()

        # Park the successful body read, settle the ask, then let the watch
        # consume that change before returning the now-stale body to the actor.
        allow_question_finish.clear()
        body_held, release_body = arm('candidate-body')
        prompt(48, 'ACP question fixture 48')
        stale_ask = body_held.get(timeout=10)
        before_answer, release_watch = arm('watch-before-answer')
        cli('thread', 'set', '--thread', session, '--title', 'Watch wake-up')
        assert before_answer.get(timeout=10)
        watch_resumed, release_next_watch = arm('watch-resumed')
        cli('message', 'reply', '--message', stale_ask, '--text', 'Settled while reading.')
        os.write(release_watch, b'1')
        assert watch_resumed.get(timeout=10)
        # A fresh discovery list cannot start until the held body returns.
        rescanned, release_rescan = arm('candidate-rescan')
        os.write(release_body, b'1')
        assert rescanned.get(timeout=10)
        os.write(release_rescan, b'1')
        os.write(release_next_watch, b'1')
        allow_question_finish.set()
        finish(48, 'end_turn')

        form, ask = open_form(46)
        validation_turn = ask['sender']['turn_id']
        validating, release_validation = arm('validation')
        answer_form(form, 'Must not be sent.')
        assert validating.get(timeout=10)
        tx('session/cancel', dict(sessionId=session))
        finish(46, 'cancelled')
        os.write(release_validation, b'1')
        assert cli('message', 'get', '--message', ask['message_id'])['reply']['state'] != 'replied'

        form, ask = open_form(47)
        dispatched_turn = ask['sender']['turn_id']
        replies, release_reply = arm('reply-receipt')
        answer_form(form, 'Already dispatched.')
        assert replies.get(timeout=10)['ok']
        tx('session/cancel', dict(sessionId=session))
        finish(47, 'cancelled')
        os.write(release_reply, b'1')
        saved = cli('message', 'get', '--message', ask['message_id'])
        assert saved['reply']['state'] == 'replied'
        answer = cli('history', 'read', '--node', saved['reply']['node_id'], '--limit-bytes', '65536')
        assert answer['text'] == 'Already dispatched.', answer
        allow_question_finish.set()
        form, ask = open_form(49)
        watch_held, release_terminal_watch = arm('watch-before-turn-end')
        cli('thread', 'set', '--thread', session, '--title', 'Hold question watch through Turn end')
        assert watch_held.get(timeout=10)
        allow_question_finish.set()
        dismissal(form)
        finish(49, 'end_turn')
        os.write(release_terminal_watch, b'1')

        form, ask = open_form(50)
        observer_held, release_observer = arm('observer-before-recovery')
        failing_watch, release_failure = arm('watch-failure')
        cli('thread', 'set', '--thread', session, '--title', 'Fail only the question watch')
        assert observer_held.get(timeout=10)
        assert failing_watch.get(timeout=10)
        os.write(release_failure, b'1')
        dismissal(form)
        cut_held, release_recovery_cut = arm('recovery-display-cut')
        cli('thread', 'set', '--thread', session, '--title', 'Core event after watch failure')
        os.write(release_observer, b'1')
        assert cut_held.get(timeout=10)
        new_form = reopened_form(form, 50)
        os.write(release_recovery_cut, b'1')
        cli('message', 'reply', '--message', ask['message_id'], '--text', 'Settled after watch recovery.')
        dismissal(new_form)
        allow_question_finish.set()
        finish(50, 'end_turn')

        form, ask = open_form(51)
        failed_read, release_read = arm('offer-read-failure')
        cli('thread', 'set', '--thread', session, '--title', 'Fail the exact offer read')
        assert failed_read.get(timeout=10) == ask['message_id']
        os.write(release_read, b'1')
        dismissal(form)
        assert cli('message', 'get', '--message', ask['message_id'])['reply']['state'] == 'pending'
        cli('thread', 'set', '--thread', session, '--title', 'Reconcile the still-pending question')
        new_form = reopened_form(form, 51)
        cli('message', 'reply', '--message', ask['message_id'], '--text', 'Settled after offer recovery.')
        dismissal(new_form)
        allow_question_finish.set()
        finish(51, 'end_turn')

        form, ask = open_form(52)
        failed_validation, release_failed_validation = arm('validation-failure')
        answer_form(form, 'Must not be dispatched.')
        assert failed_validation.get(timeout=10)
        os.write(release_failed_validation, b'1')
        while True:
            frame = rx()
            assert frame.get('method') == 'session/update', frame
            update = frame['params']['update']
            if update['sessionUpdate'] == 'notice':
                break
            assert update['sessionUpdate'] != 'agent_message_chunk', update
        assert cli('message', 'get', '--message', ask['message_id'])['reply']['state'] == 'pending'
        cli('thread', 'set', '--thread', session, '--title', 'Reconsider after validation failure')
        new_form = reopened_form(form, 52)
        cli('message', 'reply', '--message', ask['message_id'], '--text', 'Settled after validation recovery.')
        dismissal(new_form)
        allow_question_finish.set()
        finish(52, 'end_turn')

        if editor:
            first_plan = [dict(content='Inspect tests', priority='high', status='in_progress'),
                          dict(content='Write fix', priority='medium', status='pending')]
            next_plan = [dict(content='Write fix', priority='medium', status='completed')]
            def publish_plan(thread, entries):
                reply = subprocess.run([editor, 'plan'], env=dict(env, SHELLBOY_THREAD_ID=thread),
                                       input=json.dumps(entries).encode(), capture_output=True, timeout=5)
                return reply.returncode, json.loads(reply.stdout)
            def plan_update(reader, thread):
                frame = reader()
                assert frame['method'] == 'session/update' and frame['params']['sessionId'] == thread, frame
                return frame['params']['update']
            def verify_plans(reader, thread, identified):
                code, reply = publish_plan(thread, [dict(first_plan[0], status='bad')])
                assert code != 0 and reply['error']['code'] == 'invalid_request', (code, reply)
                plan_id = None
                for entries in (first_plan, next_plan, []):
                    assert publish_plan(thread, entries) == (0, {'ok': True})
                    update = plan_update(reader, thread)
                    if identified:
                        assert update['sessionUpdate'] == 'plan_update', update
                        plan = update['plan']
                        assert plan['type'] == 'items' and plan['planId'] and plan['entries'] == entries, plan
                        if plan_id is not None:
                            assert plan['planId'] == plan_id, plan
                        plan_id = plan['planId']
                    else:
                        assert update['sessionUpdate'] == 'plan' and update['entries'] == entries, update
            def ping(thread):
                reply = subprocess.run([editor, 'ping'], env=dict(env, SHELLBOY_THREAD_ID=thread),
                                       capture_output=True, timeout=5)
                return reply.returncode, json.loads(reply.stdout)
            def check_no_editor(thread):
                code, reply = ping(thread)
                assert code != 0 and reply['error']['code'] == 'no_editor', (code, reply)
            tx('session/close', dict(sessionId=session), 61)
            assert rx() == dict(jsonrpc='2.0', id=61, result={})
            session = existing
            check_no_editor(session)
            tx('session/resume', attach, 33)
            resumed = rx()
            assert resumed['id'] == 33 and 'result' in resumed, resumed
            tx('session/new', dict(cwd=str(project), mcpServers=[]), 36)
            opened = rx()
            assert opened['id'] == 36, opened
            unrelated = opened['result']['sessionId']
            assert unrelated != session
            assert ping(session) == (0, {'ok': True})
            assert ping(unrelated) == (0, {'ok': True})
            tx('session/close', dict(sessionId=unrelated), 37)
            assert rx() == dict(jsonrpc='2.0', id=37, result={})
            check_no_editor(unrelated)
            assert ping(session) == (0, {'ok': True})
            buffer = project / 'buffer.txt'
            buffer.write_text('saved to disk')
            def editor_env(thread):
                return dict(env, SHELLBOY_THREAD_ID=thread)
            def run_editor(*args, thread=session, **kwargs):
                return subprocess.run([editor, *args], env=editor_env(thread), cwd=project,
                                      capture_output=True, timeout=10, **kwargs)
            def edit_exchange(args, method, params, result, content=None):
                with subprocess.Popen([editor, *args], env=editor_env(session), cwd=project,
                                      stdin=subprocess.PIPE, stdout=subprocess.PIPE) as pending:
                    try:
                        if content is not None:
                            pending.stdin.write(content)
                        pending.stdin.close()
                        pending.stdin = None
                        call = rx()
                        assert call['method'] == method, call
                        assert call['params'] == dict(sessionId=session, **params), call
                        acp.stdin.write((json.dumps(dict(jsonrpc='2.0', id=call['id'], result=result))+'\n').encode())
                        acp.stdin.flush()
                        stdout, _ = pending.communicate(timeout=10)
                        return pending.returncode, json.loads(stdout)
                    finally:
                        if pending.poll() is None:
                            pending.kill()
            path = str(buffer.resolve())
            unsaved = 'unsaved in editor\n' + ('\t\x01' * (256 * 1024))
            assert edit_exchange(['read', 'buffer.txt', '--line', '2', '--limit', '400'],
                                 'fs/read_text_file', dict(path=path, line=2, limit=400),
                                 dict(content=unsaved)) == (0, dict(ok=True, content=unsaved))
            new = 'new buffer text\n' * 400
            assert edit_exchange(['write', 'buffer.txt'], 'fs/write_text_file',
                                 dict(path=path, content=new), {}, new.encode()) == (0, dict(ok=True))
            assert buffer.read_text() == 'saved to disk'
            refused = run_editor('read', '../config.toml')
            assert refused.returncode != 0 and json.loads(refused.stdout)['error']['code'] == 'path_outside_session'
            alias = project / 'alias'
            alias.symlink_to(config)
            refused = run_editor('read', 'alias')
            assert refused.returncode != 0 and json.loads(refused.stdout)['error']['code'] == 'path_outside_session'
            limit = 1024 * 1024
            refused = run_editor('write', 'buffer.txt', input=b'a' * (limit + 1))
            assert refused.returncode != 0 and json.loads(refused.stdout)['error']['code'] == 'buffer_too_large'
            code, reply = edit_exchange(['read', 'buffer.txt'], 'fs/read_text_file', dict(path=path),
                                        dict(content=('a' * limit) + '\nsecond'))
            assert code != 0 and reply['error'] == dict(code='buffer_too_large', line_count=2), reply
            second = subprocess.Popen([bridge, '--shellboy', str(adapter), '--data-dir', str(data)],
                                      env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE)
            try:
                duplicate_output = lines(second.stdout)
                def duplicate_request(method, params, id):
                    frame = dict(jsonrpc='2.0', id=id, method=method, params=params)
                    second.stdin.write((json.dumps(frame) + '\n').encode())
                    second.stdin.flush()
                    reply = duplicate_output.get(timeout=10)
                    assert reply['id'] == id and 'result' in reply, reply
                    return reply['result']
                def registrations():
                    return {item['registration_id'] for item in cli('layer', 'list', '--thread', session)['items']
                            if item['owner'] == 'shellboy-acp'}
                before_duplicate = registrations()
                assert before_duplicate
                duplicate_request('initialize', dict(protocolVersion=1, clientCapabilities={
                    'plan': {}}), 1)
                duplicate_request('session/resume', attach, 2)
                notice = duplicate_output.get(timeout=10)['params']
                assert notice['sessionId'] == session and notice['update']['sessionUpdate'] == 'agent_thought_chunk'
                assert registrations() == before_duplicate
                # A separate Thread on the client that did not advertise fs.
                no_fs = duplicate_request('session/new', dict(cwd=str(project), mcpServers=[]), 4)['sessionId']
                for args, kwargs in [(('read', 'buffer.txt'), {}), (('write', 'buffer.txt'), {'input': b'not sent'})]:
                    refused = run_editor(*args, thread=no_fs, **kwargs)
                    assert refused.returncode != 0 and json.loads(refused.stdout)['error']['code'] == 'unsupported_capability'
                allow_question_finish.clear()
                request = dict(jsonrpc='2.0', id='no-form-question', method='session/prompt',
                               params=dict(sessionId=no_fs, prompt=[dict(type='text', text='ACP question fixture 90')]))
                second.stdin.write((json.dumps(request) + '\n').encode())
                second.stdin.flush()
                while True:
                    frame = duplicate_output.get(timeout=35)
                    assert frame['method'] == 'session/update', frame
                    update = frame['params']['update']
                    assert update['sessionUpdate'] not in ('agent_message_chunk', 'notice'), update
                    if update['sessionUpdate'] == 'agent_thought_chunk':
                        assert 'Which option should I use for case 90?' in update['content']['text'], update
                        break
                pending = cli('message', 'list', '--asked-by-thread', no_fs, '--to', 'human', '--awaiting')
                [question] = [row for row in pending['items'] if 'case 90?' in row['excerpt']]
                assert cli('message', 'get', '--message', question['message_id'])['reply']['state'] == 'pending'
                cli('message', 'reply', '--message', question['message_id'], '--text', 'Use option B.')
                assert cli('message', 'get', '--message', question['message_id'])['reply']['state'] == 'replied'
                allow_question_finish.set()
                while (frame := duplicate_output.get(timeout=35)).get('id') != 'no-form-question':
                    assert frame['method'] == 'session/update', frame
                assert frame['result']['stopReason'] == 'end_turn', frame
                duplicate_request('session/close', dict(sessionId=no_fs), 5)
                cut = cli('history', 'window', '--thread', no_fs, '--before', '32', '--after', '0')
                [tool_node] = [row['node_id'] for row in cut['items']
                               if row['kind'] == 'assistant_response' and 'case 90?' in (row['excerpt'] or '')]
                request = dict(jsonrpc='2.0', id='load-question', method='session/load',
                               params=dict(sessionId=no_fs, cwd=str(project), mcpServers=[]))
                second.stdin.write((json.dumps(request) + '\n').encode())
                second.stdin.flush()
                replayed = {}
                while (frame := duplicate_output.get(timeout=35)).get('id') != 'load-question':
                    assert frame['method'] == 'session/update', frame
                    assert frame['params']['sessionId'] == no_fs, frame
                    update = frame['params']['update']
                    if update['sessionUpdate'] == 'agent_message_chunk':
                        replayed.setdefault(update['messageId'], []).append(update['content']['text'])
                assert 'result' in frame, frame
                assert tool_node not in replayed, replayed
                [question_turn] = [row['provenance']['turn_id'] for row in cut['items']
                                   if row['kind'] == 'user' and row['excerpt'] == 'ACP question fixture 90']
                answer_node = cli('turn', 'get', '--turn', question_turn)['end_message_node_id']
                answer = cli('history', 'read', '--node', answer_node, '--end-message-only', '--limit-bytes', '65536')
                assert ''.join(replayed[answer_node]) == answer['text'] == 'ACP saved answer', replayed
                duplicate_request('session/close', dict(sessionId=no_fs), 'close-reload')
                duplicate_request('session/close', dict(sessionId=session), 3)
                tx('session/close', dict(sessionId=external_to_project), 62)
                assert rx() == dict(jsonrpc='2.0', id=62, result={})
                assert not [item for item in cli('layer', 'list', '--thread', external_to_project)['items']
                            if item['owner'] == 'shellboy-acp']
                other = dict(attach, sessionId=external_to_project, cwd=tmp)
                duplicate_request('session/resume', other, 4)
                verify_plans(lambda: duplicate_output.get(timeout=10), external_to_project, True)
                duplicate_request('session/close', dict(sessionId=external_to_project), 5)
                second.stdin.close()
                assert second.wait(timeout=10) == 0
            finally:
                if second.poll() is None:
                    second.kill()
                    second.wait(timeout=10)
            prompt(34, 'ACP editor ping fixture')
            pong = ''
            while True:
                frame = rx()
                if frame.get('id') == 34:
                    assert frame['result']['stopReason'] == 'end_turn', frame
                    break
                assert frame['params']['sessionId'] == session, frame
                chunk = frame['params']['update'].get('_meta', {}).get('terminal_output')
                if chunk:
                    pong += chunk['data']
            assert json.loads(pong) == {'ok': True}, pong
            verify_plans(rx, session, False)
            tx('session/close', dict(sessionId=session), 35)
            assert rx() == dict(jsonrpc='2.0', id=35, result={})
            check_no_editor(session)
            code, reply = publish_plan(session, first_plan)
            assert code != 0 and reply['error']['code'] == 'no_editor', (code, reply)
            print('ACP plan: 1 passed (complete replacement, clear, capability negotiation, and closed session)')
            print('Editor buffers: 1 passed (unsaved text, delegated write, capabilities, root and size refusals)')
            print('Editor channel: 1 passed (real Thread shell ping, independent routing, duplicate refusal, and no_editor)')
            tx('session/resume', attach, 38)
            resumed = rx()
            assert resumed['id'] == 38 and 'result' in resumed, resumed
            for operation, result in [
                ('write', dict(padding='x' * (8 * 1024))),
                ('read', dict(content='x', padding='x' * (8 * 1024))),
            ]:
                assert edit_exchange([operation, 'buffer.txt'], f'fs/{operation}_text_file',
                                     dict(path=path, **({'content': ''} if operation == 'write' else {})),
                                     result) == (1, dict(ok=False, error=dict(code='invalid_editor_response')))
            # Once ping is served the disconnected caller is no longer holding the listener.
            with subprocess.Popen([editor, 'read', 'buffer.txt'], env=editor_env(session),
                                  cwd=project, stdin=subprocess.DEVNULL,
                                  stdout=subprocess.PIPE) as pending:
                try:
                    late = rx()
                    assert late['method'] == 'fs/read_text_file', late
                    tx('session/list', {}, late['id'])
                    request_reply = rx()
                    assert request_reply['id'] == late['id'] and 'result' in request_reply, request_reply
                finally:
                    if pending.poll() is None:
                        pending.kill()
                    pending.wait(timeout=10)
            assert ping(session) == (0, {'ok': True})
            busy = run_editor('read', 'buffer.txt')
            assert busy.returncode != 0 and json.loads(busy.stdout)['error']['code'] == 'editor_busy'
            response = dict(jsonrpc='2.0', id=late['id'], result=dict(content=unsaved))
            acp.stdin.write((json.dumps(response) + '\n').encode())
            acp.stdin.flush()
            tx('session/list', {}, 40)
            assert rx()['id'] == 40
            assert edit_exchange(['read', 'buffer.txt'], 'fs/read_text_file', dict(path=path),
                                 dict(content='fresh read')) == (0, dict(ok=True, content='fresh read'))
            with subprocess.Popen([editor, 'read', 'buffer.txt'], env=editor_env(session),
                                  cwd=project, stdin=subprocess.DEVNULL,
                                  stdout=subprocess.PIPE) as pending:
                try:
                    late = rx()
                    assert late['method'] == 'fs/read_text_file', late
                    tx('session/close', dict(sessionId=session), 39)
                    assert rx() == dict(jsonrpc='2.0', id=39, result={})
                    pending.communicate(timeout=10)
                    assert pending.returncode != 0
                finally:
                    if pending.poll() is None:
                        pending.kill()
                    pending.wait(timeout=10)
            response['id'] = late['id']
            acp.stdin.write((json.dumps(response) + '\n').encode())
            acp.stdin.flush()
            tx('session/list', {}, 41)
            after_close = rx()
            assert after_close['id'] == 41 and 'result' in after_close, after_close
            print('ACP buffer reply handling: passed (local refusals, shared request ID, busy until reply, late reply after Close)')

        repo = root / 'git-project'
        repo.mkdir()
        def git(*args):
            return subprocess.run(['git', *args], cwd=repo, env=env, timeout=10,
                                  capture_output=True, check=True).stdout
        git('init', '-q')
        (repo / 'tracked.txt').write_text('initial commit\n')
        (repo / 'removed.txt').write_text('tracked deletion\n')
        git('add', 'tracked.txt', 'removed.txt')
        git('-c', 'user.name=Fixture', '-c', 'user.email=fixture@example.test',
            'commit', '-qm', 'Fixture baseline')
        (repo / 'tracked.txt').write_text('pre-prompt dirty\n')
        (repo / 'edited.txt').write_text('untracked before\n')
        (repo / 'kind.txt').write_text('regular before\n')
        (repo / 'untouched.txt').write_text('leave alone\n')
        (repo / 'removed-untracked.txt').write_text('untracked deletion\n')
        tx('session/new', dict(cwd=str(repo), mcpServers=[]), 33)
        opened = rx()
        assert opened['id'] == 33, opened
        session = opened['result']['sessionId']
        arm_git.touch()
        prompt(34, 'ACP Git changes fixture')
        assert display_frames.get(timeout=10) == 'held'
        # Git reaches this gate even while terminal History presentation is held.
        assert git_frames.get(timeout=10) == 'inventory ready'
        (repo / 'after-settlement.txt').write_text('after end observation\n')
        os.write(display_gate, b'1')
        # Conversely, the saved answer must reach ACP while Git is still held.
        answer = ''
        while 'ACP saved answer' not in answer:
            frame = rx()
            assert frame.get('method') == 'session/update' and frame['params']['sessionId'] == session, frame
            update = frame['params']['update']
            assert update.get('title') != 'Changed files', update
            if update['sessionUpdate'] == 'agent_message_chunk':
                answer += update['content']['text']
        os.write(git_gate, b'1')
        reports = []
        while True:
            frame = rx()
            if frame.get('id') == 34:
                assert frame['result']['stopReason'] == 'end_turn', frame
                break
            assert frame['params']['sessionId'] == session, frame
            update = frame['params']['update']
            if update.get('title') == 'Changed files':
                reports.append(update)
        assert len(reports) == 1, reports
        report = reports[0]
        assert report['sessionUpdate'] == 'tool_call' and report['status'] == 'completed', report
        paths = {pathlib.Path(loc['path']) for loc in report['locations']}
        assert paths == {repo.resolve() / name for name in (
            'tracked.txt', 'new file.txt', 'edited.txt', 'removed.txt', 'removed-untracked.txt',
            'binary.dat', 'large.txt', 'kind.txt')}, paths
        diffs = {pathlib.Path(item['path']).name: (item['oldText'], item['newText'])
                 for item in report['content'] if item['type'] == 'diff'}
        assert diffs == {'tracked.txt': ('pre-prompt dirty\n', 'after\n'),
                         'new file.txt': (None, 'new\n')}, diffs
        deleted = [item['content']['text'] for item in report['content'] if item['type'] == 'content']
        for name in ('removed.txt', 'removed-untracked.txt'):
            assert any(name in text for text in deleted), deleted
        # Both NUL-delimited Git inventories exceed the read cap before ACP
        # serialization, as does the set of full locations and deletion notes.
        many = repo / 'many'
        many.mkdir()
        for i in range(5400):
            (many / f'{i:04d}-'.ljust(200, 'x')).touch()
        git('add', 'many')
        git('-c', 'user.name=Fixture', '-c', 'user.email=fixture@example.test',
            'commit', '-qm', 'Many tracked files')
        prompt(35, 'ACP Git large report fixture')
        reports = []
        while True:
            frame = rx()
            if frame.get('id') == 35:
                assert frame['result']['stopReason'] == 'end_turn', frame
                break
            if frame['params']['update'].get('title') == 'Changed files':
                reports.append(frame)
        assert len(reports) == 1 and len(json.dumps(reports[0], separators=(',', ':')).encode()) < 1048576
        partial = reports[0]['params']['update']
        locations = {pathlib.Path(row['path']).relative_to(repo.resolve()) for row in partial['locations']}
        assert locations and len(locations) < 10800
        assert all(loc.parent.name in ('many', 'new-many') and len(loc.name) == 200 for loc in locations)
        deleted_paths = {loc.as_posix() for loc in locations if loc.parent.name == 'many'}
        notes = [row['content']['text'] for row in partial['content'] if row['type'] == 'content']
        assert deleted_paths and all(any(path in note for note in notes) for path in deleted_paths)
        assert any(note.strip() and not any(path in note for path in deleted_paths) for note in notes), 'missing size notice'
        # Run in its own Thread so image resend does not change the other fixtures.
        tx('session/new', dict(cwd=str(project), mcpServers=[]), 'image-session')
        opened = rx()
        assert opened['id'] == 'image-session', opened
        image_thread = opened['result']['sessionId']
        png = screenshot_png()
        image = dict(type='image', mimeType='image/png', data=base64.b64encode(png).decode())
        tx('session/prompt', dict(sessionId=image_thread, prompt=[
            dict(type='text', text='ACP screenshot fixture'), image,
        ]), 'image-prompt')
        while (frame := rx()).get('id') != 'image-prompt':
            pass
        assert frame['result']['stopReason'] == 'end_turn', frame
        digest = hashlib.sha256(png)
        assert server.image_seen.get(timeout=10) == digest.digest()
        refs = cli('attachment', 'list', '--thread', image_thread)['items']
        assert len(refs) == 1 and refs[0]['kind'] == 'image', refs
        path = pathlib.Path(refs[0]['path'])
        assert path.name == f'{digest.hexdigest()}.png' and path.read_bytes() == png
        assert path.stat().st_mode & 0o777 == 0o600

        tx('session/close', dict(sessionId=image_thread), 'image-close')
        while (frame := rx()).get('id') != 'image-close':
            pass
        assert 'result' in frame and 'error' not in frame, frame
        tx('session/resume', dict(sessionId=image_thread, cwd=str(project), mcpServers=[]), 'image-resume')
        while (frame := rx()).get('id') != 'image-resume':
            pass
        assert 'result' in frame and 'error' not in frame, frame
        assert [ref['attachment_id'] for ref in cli('attachment', 'list', '--thread', image_thread)['items']] == [refs[0]['attachment_id']]

        limit = 3 * 1024 * 1024
        oversized = png + bytes(limit + 1 - len(png))
        tx('session/prompt', dict(sessionId=image_thread, prompt=[
            dict(type='text', text='Must not send oversized image'),
            dict(image, data=base64.b64encode(screenshot_png(16, 16)).decode()),
            dict(image, data=base64.b64encode(oversized).decode()),
        ]), 'oversized-image')
        refused = output.get(timeout=35)
        assert refused['id'] == 'oversized-image', refused
        refusal = refused['error']['data']
        assert refusal['code'] == 'input_limit', refusal
        assert refusal['details']['actual_bytes'] == limit + 1, refusal
        assert refusal['details']['limit_bytes'] == limit, refusal
        assert [ref['attachment_id'] for ref in cli('attachment', 'list', '--thread', image_thread)['items']] == [refs[0]['attachment_id']]
        history = cli('history', 'window', '--thread', image_thread, '--before', '16', '--after', '0')
        assert all('Must not send oversized image' not in (row['excerpt'] or '') for row in history['items'])
        print('ACP pasted images: 1 passed (model receipt, attachment retained on Resume, typed whole-batch refusal)')
        terminal_interrupts = []
        if editor:
            tx('session/new', dict(cwd=str(project), mcpServers=[]), 'terminal-session')
            opened = rx()
            assert opened['id'] == 'terminal-session', opened
            session = opened['result']['sessionId']

            def terminal_reply(frame, result, *, refused=False):
                payload = dict(error=dict(code=-32000, message='fixture cleanup refused')) if refused else dict(result=result)
                acp.stdin.write((json.dumps(dict(jsonrpc='2.0', id=frame['id'], **payload)) + '\n').encode())
                acp.stdin.flush()

            detached_id = None
            for case in ['wait', 'foreground-release-refused', 'late-create', 'late-wait', 'detach', 'stop-while-waiting', 'detach-for-resume']:
                prompt(f'terminal-{case}', 'ACP native terminal fixture ' + case)
                native_id = 'native-editor-terminal-' + case
                card = None
                embedded = False
                observed = set()
                cancelled = False
                done = False
                while True:
                    frame = rx()
                    method = frame.get('method', '')
                    if frame.get('id') == f'terminal-{case}':
                        assert frame['result']['stopReason'] == ('cancelled' if cancelled else 'end_turn'), frame
                        if case != 'late-create' or 'terminal/release' in observed:
                            break
                        done = True
                        continue
                    if method == 'session/update':
                        update = frame['params']['update']
                        if update['sessionUpdate'] == 'tool_call' and 'shellboy-editor' in update['title']:
                            card = update['toolCallId']
                        if update.get('content') == [dict(type='terminal', terminalId=native_id)]:
                            assert update['toolCallId'] == card and case != 'late-create', update
                            embedded = True
                        continue
                    assert method.startswith('terminal/'), frame
                    assert frame['params']['sessionId'] == session and card, frame
                    observed.add(method)
                    if method == 'terminal/create':
                        assert frame['params']['command'] == 'python' and frame['params']['args'] == ['hello.py'], frame
                        assert pathlib.Path(frame['params']['cwd']).samefile(project), frame
                        if case == 'late-create':
                            tx('session/cancel', dict(sessionId=session))
                            cancelled = True
                            # Wait for Core and its outer CLI to exit before supplying the late ID.
                            while True:
                                done_frame = rx()
                                if done_frame.get('id') == f'terminal-{case}':
                                    assert done_frame['result']['stopReason'] == 'cancelled', done_frame
                                    break
                            done = True
                        terminal_reply(frame, dict(terminalId=native_id))
                    else:
                        assert frame['params']['terminalId'] == native_id, frame
                        if method == 'terminal/wait_for_exit':
                            assert embedded
                            if case == 'late-wait':
                                tx('session/cancel', dict(sessionId=session))
                                cancelled = True
                            else:
                                if case == 'stop-while-waiting':
                                    assert detached_id
                                    for refuse in [True, False]:
                                        with subprocess.Popen([editor, 'terminal-stop', detached_id],
                                                              env=editor_env(session), stdout=subprocess.PIPE) as stop:
                                            expected = ['terminal/kill', 'terminal/release'] if refuse else ['terminal/release']
                                            for expected_method in expected:
                                                stop_frame = rx()
                                                while stop_frame.get('method') == 'session/update':
                                                    stop_frame = rx()
                                                assert stop_frame.get('method') == expected_method, stop_frame
                                                assert stop_frame['params']['terminalId'] == detached_id, stop_frame
                                                terminal_reply(stop_frame, {}, refused=refuse and expected_method == 'terminal/release')
                                            code = stop.wait(timeout=10)
                                            assert (code == 0) != refuse, code
                                            assert (json.load(stop.stdout).get('ok') is True) != refuse
                                terminal_reply(frame, dict(exitCode=7))
                        elif method == 'terminal/output':
                            terminal_reply(frame, dict(output='native terminal captured stdout', truncated=False))
                        else:
                            assert method in {'terminal/kill', 'terminal/release'}, frame
                            terminal_reply(frame, {}, refused=(case == 'foreground-release-refused' and method == 'terminal/release'))
                            if case == 'late-create' and method == 'terminal/release' and done:
                                break
                assert card, case
                native_shell = cli('shell', 'get', '--execution', card)
                assert native_shell['thread_id'] == session, native_shell
                if case in {'wait', 'foreground-release-refused', 'detach', 'stop-while-waiting', 'detach-for-resume'}:
                    row = cli('shell', 'read', '--execution', card, '--limit-bytes', '4096')
                    reply = json.loads(row['text'].strip())
                    if case in {'wait', 'foreground-release-refused', 'stop-while-waiting'}:
                        assert native_shell['exit_code'] == reply['exit_code'] == 7, (native_shell, reply)
                        assert reply['output'] == 'native terminal captured stdout' and embedded, reply
                        assert {'terminal/create', 'terminal/wait_for_exit', 'terminal/output', 'terminal/release'} <= observed, observed
                        if case == 'foreground-release-refused':
                            assert reply['ok'] is True and reply['cleanup_error']['operation'] == 'release', reply
                            assert reply['cleanup_error']['code'] == 'editor_refused', reply
                            assert 'terminal/kill' not in observed, observed
                            retained = native_id
                    elif case in {'detach', 'detach-for-resume'}:
                        assert reply.get('terminal_id') == native_id and embedded, reply
                        assert observed == {'terminal/create'}, observed
                        detached_id = reply['terminal_id']
                else:
                    if case == 'late-wait' and 'terminal/release' not in observed:
                        while 'terminal/release' not in observed:
                            cleanup = rx()
                            method = cleanup.get('method')
                            assert method in {'terminal/kill', 'terminal/release'}, cleanup
                            assert cleanup['params']['terminalId'] == native_id, cleanup
                            terminal_reply(cleanup, {})
                            observed.add(method)
                    assert {'terminal/kill', 'terminal/release'} <= observed, observed
                    terminal_interrupts.append(native_shell['turn_id'])
                print(f'ACP native terminal ({case}): 1 passed')

            tx('session/resume', dict(sessionId=session, cwd=str(project), mcpServers=[]), 'terminal-resume')
            expected_by_id = {detached_id: ['terminal/kill', 'terminal/release'],
                              retained: ['terminal/release']}
            for _ in range(3):
                frame = rx()
                terminal_id = frame['params']['terminalId']
                expected = expected_by_id[terminal_id].pop(0)
                assert frame.get('method') == expected, frame
                terminal_reply(frame, {}, refused=expected == 'terminal/kill')
            resumed = rx()
            assert resumed['id'] == 'terminal-resume' and 'result' in resumed, resumed
            print('ACP native terminal (retirement despite Kill refusal): 1 passed')
        acp.stdin.close()
        assert acp.wait(timeout=10) == 0
        if editor:
            # A separate client advertises no terminal capability in the normal run.
            acp = subprocess.Popen([bridge, '--shellboy', str(adapter), '--data-dir', str(data)],
                                   env=dict(env, PATH=f'{git_bin}{os.pathsep}{env["PATH"]}'),
                                   stdin=subprocess.PIPE, stdout=subprocess.PIPE)
            output = lines(acp.stdout)
            tx('initialize', dict(protocolVersion=1, clientCapabilities={}), 'no-terminal-init')
            assert rx()['id'] == 'no-terminal-init'
            tx('session/new', dict(cwd=str(project), mcpServers=[]), 'no-terminal-session')
            opened = rx()
            assert opened['id'] == 'no-terminal-session', opened
            session = opened['result']['sessionId']
            assert not [item for item in cli('layer', 'list', '--thread', session)['items']
                        if item['owner'] == 'shellboy-acp']
            prompt('no-terminal-prompt', 'ACP native terminal fixture refusal')
            card = None
            while True:
                frame = rx()
                if frame.get('id') == 'no-terminal-prompt':
                    assert frame['result']['stopReason'] == 'end_turn', frame
                    break
                assert frame.get('method') == 'session/update', frame
                update = frame['params']['update']
                if update.get('sessionUpdate') == 'tool_call' and 'shellboy-editor' in update['title']:
                    card = update['toolCallId']
            assert card
            result = cli('shell', 'read', '--execution', card, '--limit-bytes', '4096')
            assert json.loads(result['text'])['error']['code'] == 'no_terminal', result
            acp.stdin.close()
            assert acp.wait(timeout=10) == 0
            print('ACP native terminal (no capability): 1 passed')
            # A failed layer add must not prevent a usable ACP session.
            (gate_dir / 'fail-layer-add').touch()
            acp = subprocess.Popen([bridge, '--shellboy', str(adapter), '--data-dir', str(data)],
                                   env=dict(env, PATH=f'{git_bin}{os.pathsep}{env["PATH"]}'),
                                   stdin=subprocess.PIPE, stdout=subprocess.PIPE)
            output = lines(acp.stdout)
            def tx(method, params, id):
                acp.stdin.write((json.dumps(dict(jsonrpc='2.0', id=id, method=method, params=params)) + '\n').encode())
                acp.stdin.flush()
            def rx():
                return output.get(timeout=15)
            tx('initialize', dict(protocolVersion=1, clientCapabilities={'terminal': True}), 'fail-init')
            assert rx()['id'] == 'fail-init'
            tx('session/new', dict(cwd=str(project), mcpServers=[]), 'fail-open')
            failed_open = rx()
            assert failed_open['id'] == 'fail-open' and 'result' in failed_open, failed_open
            failed_thread = failed_open['result']['sessionId']
            assert not [item for item in cli('layer', 'list', '--thread', failed_thread)['items']
                        if item['owner'] == 'shellboy-acp']
            tx('session/close', dict(sessionId=failed_thread), 'fail-close')
            assert rx()['id'] == 'fail-close'
            acp.stdin.close()
            assert acp.wait(timeout=10) == 0
            assert not (gate_dir / 'fail-layer-add').exists()

            # Keep a registration across an owner restart, then retire its exact ID.
            acp = subprocess.Popen([bridge, '--shellboy', str(adapter), '--data-dir', str(data)],
                                   env=dict(env, PATH=f'{git_bin}{os.pathsep}{env["PATH"]}'),
                                   stdin=subprocess.PIPE, stdout=subprocess.PIPE)
            output = lines(acp.stdout)
            tx('initialize', dict(protocolVersion=1, clientCapabilities={'terminal': True,
                'fs': {'readTextFile': True, 'writeTextFile': True}}), 'restart-init')
            assert rx()['id'] == 'restart-init'
            tx('session/new', dict(cwd=str(project), mcpServers=[]), 'restart-open')
            opened = rx()
            assert opened['id'] == 'restart-open' and 'result' in opened, opened
            restart_thread = opened['result']['sessionId']
            registrations = [item for item in cli('layer', 'list', '--thread', restart_thread)['items']
                             if item['owner'] == 'shellboy-acp']
            assert len(registrations) == 1 and registrations[0]['registration_id'], registrations
            subprocess.run(base + ['shutdown'], env=env, timeout=10, check=True, capture_output=True)
            owner.wait(timeout=10)
            owner = subprocess.Popen(base + ['serve', '--config', str(config)], env=env, stdout=subprocess.PIPE)
            owner_output = lines(owner.stdout)
            require_ready(lambda: owner_output.get(timeout=15))
            tx('session/close', dict(sessionId=restart_thread), 'restart-close')
            assert rx()['id'] == 'restart-close'
            assert not [item for item in cli('layer', 'list', '--thread', restart_thread)['items']
                        if item['owner'] == 'shellboy-acp']
            tx('session/new', dict(cwd=str(project), mcpServers=[]), 'missing-registration-open')
            missing_open = rx()
            missing_thread = missing_open['result']['sessionId']
            missing = [item for item in cli('layer', 'list', '--thread', missing_thread)['items']
                       if item['owner'] == 'shellboy-acp']
            assert len(missing) == 1, missing
            cli('layer', 'remove', '--thread', missing_thread, '--owner', 'shellboy-acp',
                '--id', missing[0]['id'], '--registration', missing[0]['registration_id'])
            tx('session/close', dict(sessionId=missing_thread), 'missing-registration-close')
            assert rx()['id'] == 'missing-registration-close'
            def editor_layers(thread):
                return [item for item in cli('layer', 'list', '--thread', thread)['items']
                        if item['owner'] == 'shellboy-acp']

            ready, release = arm('new-create-receipt')
            tx('session/new', dict(cwd=str(project), mcpServers=[]), 'racing-new')
            racing_thread = ready.get(timeout=10)
            tx('session/resume', dict(sessionId=racing_thread, cwd=str(project)), 'winning-resume')
            assert rx()['id'] == 'winning-resume'
            registration, = [item['registration_id'] for item in editor_layers(racing_thread)]
            os.write(release, b'x')
            frame = rx()
            assert frame['id'] == 'racing-new' and 'error' in frame, frame
            assert [item['registration_id'] for item in editor_layers(racing_thread)] == [registration]
            tx('session/close', dict(sessionId=racing_thread), 'close-race-winner')
            assert 'result' in rx()
            assert not editor_layers(racing_thread)

            # Core has committed the add, but the opening effect does not yet have its ID.
            # Close must retire that exact operation without stalling unrelated ACP requests.
            opening_thread = cli('thread', 'create', '--cwd', str(project))['thread_id']
            ready, release = arm('layer-add-receipt')
            tx('session/resume', dict(sessionId=opening_thread, cwd=str(project)), 'held-open')
            assert ready.get(timeout=10) == opening_thread
            assert editor_layers(opening_thread)
            tx('session/close', dict(sessionId=opening_thread), 'held-close')
            tx('session/close', dict(sessionId=opening_thread), 'already-closing')
            frame = rx()
            assert frame['id'] == 'already-closing' and 'error' in frame, frame
            os.write(release, b'x')
            frame = rx()
            assert frame['id'] == 'held-open' and 'error' in frame, frame
            frame = rx()
            assert frame['id'] == 'held-close' and 'result' in frame, frame
            assert not editor_layers(opening_thread)

            tx('session/new', dict(cwd=str(project), mcpServers=[]), 'eof-open')
            eof_thread = rx()['result']['sessionId']
            assert editor_layers(eof_thread)
            tx('session/new', dict(cwd=str(project), mcpServers=[]), 'eof-close-open')
            closing_thread = rx()['result']['sessionId']
            close_ready, close_release = arm('layer-remove')
            tx('session/close', dict(sessionId=closing_thread), 'eof-close')
            assert close_ready.get(timeout=10) == closing_thread
            ready, release = arm('layer-eof-add-receipt')
            tx('session/resume', dict(sessionId=opening_thread, cwd=str(project)), 'eof-held-open')
            assert ready.get(timeout=10) == opening_thread
            assert editor_layers(opening_thread)
            acp.stdin.close()
            os.write(release, b'x')
            os.write(close_release, b'x')
            assert acp.wait(timeout=10) == 0
            for thread in (eof_thread, closing_thread, opening_thread):
                assert not editor_layers(thread), thread
            acp = subprocess.Popen([bridge, '--shellboy', str(adapter), '--data-dir', str(data)],
                                   env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE)
            output = lines(acp.stdout)
            tx('initialize', dict(protocolVersion=1, clientCapabilities={'terminal': True}), 'failure-init')
            assert 'result' in rx()
            tx('session/new', dict(cwd=str(project), mcpServers=[]), 'failure-new')
            failed_thread = rx()['result']['sessionId']
            registration, = [item['registration_id'] for item in editor_layers(failed_thread)]
            marker = gate_dir / 'fail-layer-remove'
            marker.touch()
            tx('session/resume', dict(sessionId=failed_thread, cwd=str(project)), 'failed-replacement')
            frame = rx()
            assert frame['id'] == 'failed-replacement' and 'error' in frame, frame
            assert not marker.exists()
            assert [item['registration_id'] for item in editor_layers(failed_thread)] == [registration]
            tx('session/close', dict(sessionId=failed_thread), 'failed-retirement-close')
            frame = rx()
            assert frame['id'] == 'failed-retirement-close' and 'error' in frame, frame
            acp.stdin.close()
            assert acp.wait(timeout=10) == 1
            assert [item['registration_id'] for item in editor_layers(failed_thread)] == [registration]

            def fresh_layer_bridge():
                return subprocess.Popen([bridge, '--shellboy', str(adapter), '--data-dir', str(data)],
                                        env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE)

            acp = fresh_layer_bridge()
            output = lines(acp.stdout)
            tx('initialize', dict(protocolVersion=1, clientCapabilities={'terminal': True}), 'lost-close-init')
            assert 'result' in rx()
            ready, release = arm('layer-lost-add-receipt')
            tx('session/resume', dict(sessionId=opening_thread, cwd=str(project)), 'lost-add-open')
            assert ready.get(timeout=10) == opening_thread
            unknown_registration, = [item['registration_id'] for item in editor_layers(opening_thread)]
            os.write(release, b'x')
            frame = rx()
            assert frame['id'] == 'lost-add-open' and 'result' in frame, frame
            tx('session/close', dict(sessionId=opening_thread), 'lost-add-close')
            frame = rx()
            assert frame['id'] == 'lost-add-close' and 'error' in frame, frame
            assert [item['registration_id'] for item in editor_layers(opening_thread)] == [unknown_registration]
            acp.stdin.close()
            assert acp.wait(timeout=10) == 1
            acp = fresh_layer_bridge()
            output = lines(acp.stdout)
            tx('initialize', dict(protocolVersion=1, clientCapabilities={'terminal': True}), 'lost-eof-init')
            assert 'result' in rx()
            eof_unknown_thread = cli('thread', 'create', '--cwd', str(project))['thread_id']
            ready, release = arm('layer-eof-lost-add-receipt')
            tx('session/resume', dict(sessionId=eof_unknown_thread, cwd=str(project)), 'lost-eof-open')
            assert ready.get(timeout=10) == eof_unknown_thread
            eof_registration, = [item['registration_id'] for item in editor_layers(eof_unknown_thread)]
            os.write(release, b'x')
            frame = rx()
            assert frame['id'] == 'lost-eof-open' and 'result' in frame, frame
            acp.stdin.close()
            assert acp.wait(timeout=10) == 1
            assert [item['registration_id'] for item in editor_layers(eof_unknown_thread)] == [eof_registration]
            print('ACP editor instruction layer lifecycle: 1 passed')
        targets = [json.loads(line) for line in interrupts.read_text().splitlines()]
        assert targets == [shell['turn_id'], stopped, slow, cancelled_question, admission_winner,
                           validation_turn, dispatched_turn, *terminal_interrupts], targets
        writes = [json.loads(line) for line in witnessed.read_text().splitlines()]
        withdrawals = [value['result']['items'][0] for op, value in writes if op == 'withdraw']
        assert [(row['message_id'], row['outcome']) for row in withdrawals] == [
            (withdrawn, 'cancelled'), (raced, 'already_admitted')], withdrawals
        answers = [value for op, value in writes if op == 'answer']
        assert answers == [settled['message_id'], saved['message_id']], answers
        print('ACP mock client: 1 passed (project list, bounded load, close, resume, live output, embedded context, saved History, forms, held-display dismissal, stale discovery, blocked dismissal, queued withdrawal, admission-wins, later page, validation Cancel, dispatched Cancel, terminal dismissal, watch recovery with display held, offer-read recovery, pre-dispatch validation failure)')
    finally:
        resume_output.set()
        if git_gate is not None:
            os.close(git_gate)
        if display_gate is not None:
            os.close(display_gate)
        allow_answer.set()
        allow_queue.set()
        allow_dequeued.set()
        allow_question_finish.set()
        allow_detached.set()
        allow_stop_close.set()
        allow_slow_interrupt.set()
        for fd in locals().get("gate_fds", ()):
            os.close(fd)
        if interrupt_fd is not None:
            os.close(interrupt_fd)
        if opening_fd is not None:
            os.close(opening_fd)
        if release_fd is not None:
            os.close(release_fd)
        if acp is not None and acp.poll() is None:
            acp.kill()
            acp.wait(timeout=5)
        if stdout is not None:
            stdout.close()
        try:
            subprocess.run(base + ['shutdown'], env=env, capture_output=True, timeout=5)
            owner.wait(timeout=8)
        except subprocess.TimeoutExpired:
            owner.kill()
            owner.wait(timeout=5)
