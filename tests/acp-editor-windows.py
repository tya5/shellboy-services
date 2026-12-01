"""Windows editor-channel witness using released Core and a scripted ACP client."""
import json
import os
from pathlib import Path
import queue
import subprocess
import sys
import tempfile
import threading
from contextlib import ExitStack

core, bridge, editor = (str(Path(arg).resolve()) for arg in sys.argv[1:])


def start(stack, command, stdin=None):
    process = subprocess.Popen(command, stdin=stdin, stdout=subprocess.PIPE)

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


with tempfile.TemporaryDirectory() as tmp, ExitStack() as stack:
    project = Path(tmp) / 'project'
    project.mkdir()
    saved = project / 'buffer.txt'
    saved.write_text('saved on disk', encoding='utf-8')
    data = str(Path(tmp) / 'owner')
    config = Path(tmp) / 'config.toml'
    config.write_text("default_connection='fixture'\ndefault_model='fixture'\n"
                      "[connections.fixture]\nbase_url='http://127.0.0.1:9/v1'\n", encoding='utf-8')
    _, event = start(stack, [core, '--data-dir', data, 'serve', '--config', str(config)])
    assert event()['event'] == 'ready'
    command = [bridge, '--shellboy', core, '--data-dir', data]

    def editor_session():
        process, receive = start(stack, command, subprocess.PIPE)
        request(process, receive, 1, 'initialize', protocolVersion=1, clientCapabilities={
            'session': {'notices': {}}, 'fs': {'readTextFile': True, 'writeTextFile': True}})
        return process, receive

    first, rx = editor_session()
    thread = request(first, rx, 2, 'session/new', cwd=str(project), mcpServers=[])['sessionId']
    env = dict(os.environ, SHELLBOY_THREAD_ID=thread)

    def call(*args, payload=None):
        result = subprocess.run([editor, *args], env=env, cwd=project, input=payload,
                                capture_output=True, timeout=15)
        return result.returncode, json.loads(result.stdout)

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
        process = subprocess.Popen([editor, *args], cwd=project, env=env,
                                   stdin=subprocess.PIPE, stdout=subprocess.PIPE)
        try:
            if payload is not None:
                process.stdin.write(payload)
            process.stdin.close()
            process.stdin = None
            frame = rx()
            assert frame['method'] == method and frame['params']['sessionId'] == thread, frame
            # Windows may spell the same file with or without a verbatim path prefix.
            assert saved.samefile(frame['params']['path']), frame
            for key, value in params.items():
                assert frame['params'][key] == value, frame
            send(first, dict(id=frame['id'], result=result))
            stdout, _ = process.communicate(timeout=15)
            assert process.returncode == 0, stdout
            return json.loads(stdout)
        finally:
            if process.poll() is None:
                process.kill()
            process.wait(timeout=15)
            process.stdout.close()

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
