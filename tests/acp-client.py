#!/usr/bin/env python3
"""Scripted ACP v1 client against two processes and a disposable owner (POSIX)."""
import http.server
import json
import os
import pathlib
import queue
import shlex
import subprocess
import sys
import tempfile
import threading

core, bridge = map(lambda p: str(pathlib.Path(p).resolve()), sys.argv[1:])


class Model(http.server.BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_POST(self):
        request = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
        latest = next((item for item in reversed(request['input'])
                       if item.get('role') == 'user' or item.get('type') == 'function_call_output'), {})
        marker = json.dumps(latest)
        if latest.get('role') == 'user' and 'ACP run shell fixture' in marker:
            command = f'printf acp-terminal-marker; cat {shlex.quote(str(gate))}'
            item = dict(type='function_call', name='shell', call_id='fixture-shell',
                        arguments=json.dumps(dict(command=command)))
        else:
            item = dict(type='message', role='assistant', id='fixture-answer', status='completed',
                        content=[dict(type='output_text', text='ACP saved answer')])
        self.send_response(200)
        self.send_header('Content-Type', 'text/event-stream')
        self.end_headers()
        def emit(obj):
            self.wfile.write(f'event: {obj["type"]}\ndata: {json.dumps(obj)}\n\n'.encode())
            self.wfile.flush()
        if latest.get('role') == 'user' and 'ACP text fixture' in marker:
            emit(dict(type='response.output_text.delta', item_id='fixture-answer', output_index=0,
                      content_index=0, delta='ACP saved '))
            assert allow_answer.wait(25), 'client never observed the live text'
        emit(dict(type='response.output_item.done', output_index=0, item=item))
        emit(dict(type='response.completed', response=dict(id='fixture', output=[item], status='completed')))


def lines(stream):
    result = queue.Queue()
    def read():
        try:
            for line in stream:
                result.put(json.loads(line))
        finally:
            result.put(None)
    threading.Thread(target=read, daemon=True).start()
    return result


with tempfile.TemporaryDirectory() as tmp, http.server.ThreadingHTTPServer(('127.0.0.1', 0), Model) as server:
    root = pathlib.Path(tmp)
    gate = root / 'shell-gate'
    os.mkfifo(gate)
    allow_answer = threading.Event()
    threading.Thread(target=server.serve_forever, daemon=True).start()
    data = root / 'owner'
    config = root / 'config.toml'
    config.write_text(f"default_connection='fixture'\ndefault_model='fixture'\n[connections.fixture]\nbase_url='http://127.0.0.1:{server.server_port}/v1'\n")
    env = dict(PATH=os.defpath, HOME=tmp, NO_PROXY='127.0.0.1')
    base = [core, '--data-dir', str(data)]
    owner = subprocess.Popen(base + ['serve', '--config', str(config)], env=env, stdout=subprocess.PIPE)
    acp = None
    try:
        assert lines(owner.stdout).get(timeout=15)['event'] == 'ready'
        acp = subprocess.Popen([bridge, '--shellboy', core, '--data-dir', str(data)], env=env,
                               stdin=subprocess.PIPE, stdout=subprocess.PIPE)
        output = lines(acp.stdout)
        def tx(method, params, id=None):
            frame = dict(jsonrpc='2.0', method=method, params=params)
            if id is not None:
                frame['id'] = id
            acp.stdin.write((json.dumps(frame) + '\n').encode())
            acp.stdin.flush()
        def rx():
            frame = output.get(timeout=35)
            assert frame is not None and 'error' not in frame, frame
            return frame
        def prompt(id, text):
            tx('session/prompt', dict(sessionId=session, prompt=[dict(type='text', text=text)]), id)
        tx('initialize', dict(protocolVersion=1, clientInfo=dict(name='Zed', version='1.30.2'),
                              clientCapabilities={'_meta': {'terminal_output': True}}), 1)
        init = rx()
        assert init['id'] == 1 and init['result']['protocolVersion'] == 1
        tx('session/new', dict(cwd=tmp, mcpServers=[]), 2)
        created = rx()
        assert created['id'] == 2
        session = created['result']['sessionId']
        prompt(3, 'ACP text fixture')
        text = ''
        while True:
            frame = rx()
            if frame.get('id') == 3:
                assert frame['result']['stopReason'] == 'end_turn'
                break
            assert frame['params']['sessionId'] == session
            update = frame['params']['update']
            if update['sessionUpdate'] == 'agent_message_chunk':
                text += update['content']['text']
                if text == 'ACP saved ':
                    allow_answer.set()
        assert text == 'ACP saved answer', text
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
        def cli(*args):
            return json.loads(subprocess.check_output(base + list(args), env=env, timeout=10))['result']
        shell = cli('shell', 'get', '--execution', execution)
        assert shell['thread_id'] == session
        assert cli('turn', 'get', '--turn', shell['turn_id'])['state'] == 'stopped'
        history = cli('history', 'window', '--thread', session, '--before', '32', '--after', '0')
        excerpts = [row['excerpt'] or '' for row in history['items']]
        assert any('ACP text fixture' in x for x in excerpts)
        assert any('ACP saved answer' in x for x in excerpts)
        assert any('ACP run shell fixture' in x for x in excerpts)
        assert any(link['execution_id'] == execution for row in history['items'] for link in row.get('executions', []))
        acp.stdin.close()
        assert acp.wait(timeout=10) == 0
        print('ACP mock client: 1 passed (stream, terminal, exact cancellation, saved History)')
    finally:
        allow_answer.set()
        if acp is not None and acp.poll() is None:
            acp.kill()
            acp.wait(timeout=5)
        try:
            subprocess.run(base + ['shutdown'], env=env, capture_output=True, timeout=5)
            owner.wait(timeout=8)
        except subprocess.TimeoutExpired:
            owner.kill()
            owner.wait(timeout=5)
