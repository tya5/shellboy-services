"""Ubuntu CI only: real Unix identities and SSH; synthetic model and messages."""
from contextlib import ExitStack
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import grp
import signal
import json
from pathlib import Path
from queue import Queue
import os
import pwd
import shlex
import stat
import sys
import subprocess
import tempfile
import threading
import time

from acp_owner import require_ready

CORE = '/opt/team-trial/shellboy'
TEAM = '/opt/team-trial/shellboy-team'
DIRECTORY = '/opt/team-trial/shellboy-directory'
STUDIO = '/opt/team-trial/shellboy-studio'
FRONT = 'team-front'
GATEWAY = 'team-gateway'
IDENTITY_HEADER = 'X-Team-Identity'
STUDIO_HOST = 'studio.example.test'
LOOPBACK = '127.0.0.1'


def run(args, *, user=None, text=None, ok=True):
    if user:
        args = ['runuser', '-u', user, '--', *args]
    p = subprocess.run(args, input=text, text=True, capture_output=True, timeout=25)
    if ok and p.returncode:
        raise AssertionError(f'{args[:5]}: {p.returncode}\n{p.stdout}\n{p.stderr}')
    return p


def owned(path, content, user, mode=0o600):
    path.write_text(content)
    u = pwd.getpwnam(user)
    path.chmod(mode)
    os.chown(path, u.pw_uid, u.pw_gid)


def until(probe):
    deadline = time.monotonic() + 15
    while time.monotonic() < deadline:
        if value := probe():
            return value
        time.sleep(.1)
    raise AssertionError('expected owner fact did not arrive')


class Model(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_POST(self):
        data = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
        latest = next((x for x in reversed(data['input']) if x.get('role') == 'user'
                       or x.get('type') == 'function_call_output'), {})
        marker = json.dumps(latest)
        command = None
        if latest.get('role') == 'user':
            if 'fixture_begin' in marker:
                command = f'{CORE} message ask --to bridge-bob --text fixture_question'
            elif 'fixture_question' in marker:
                flag = shlex.quote(str(self.server.release))
                command = f'while [ ! -f {flag} ]; do sleep 0.1; done'
        if command:
            item = dict(type='function_call', name='shell', call_id='trial_call',
                        arguments=json.dumps({'command': command}))
        else:
            item = dict(type='message', role='assistant', id='trial_message', status='completed',
                        content=[{'type': 'output_text', 'text': 'Trial complete'}])
        events = [dict(type='response.output_item.done', output_index=0, item=item),
                  dict(type='response.completed', response=dict(id='trial_response',
                       output=[item], status='completed'))]
        payload = ''.join(f"event: {event['type']}\ndata: {json.dumps(event)}\n\n"
                          for event in events).encode()
        self.send_response(200)
        self.send_header('Content-Type', 'text/event-stream')
        self.send_header('Content-Length', str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)


class Owner:
    def __init__(self, user, port, stack, *, exact_health=False):
        self.user = user
        self.home = Path(pwd.getpwnam(user).pw_dir)
        self.data = self.home / 'owner'
        self.base = [CORE, '--data-dir', str(self.data)]
        config = self.home / 'fixture.toml'
        owned(config, f"default_connection='fixture'\ndefault_model='fixture'\n"
              f"[connections.fixture]\nbase_url='http://{LOOPBACK}:{port}/v1'\n", user)
        self.proc = subprocess.Popen(['runuser', '-u', user, '--', CORE, 'serve',
                                      '--data-dir', str(self.data), '--config', str(config)],
                                     stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, text=True)
        stack.callback(self.stop)
        if exact_health:
            records = Queue()
            def read_startup():
                for _ in range(2):
                    line = self.proc.stdout.readline()
                    records.put(json.loads(line) if line else None)
            threading.Thread(target=read_startup, daemon=True).start()
            def receive():
                nonlocal ready
                ready = records.get(timeout=10)
                return ready
            ready = None
            require_ready(receive)
        else:
            import select
            assert select.select([self.proc.stdout], [], [], 10)[0], 'Core readiness timed out'
            ready = json.loads(self.proc.stdout.readline())
            assert ready['event'] == 'ready'
        self.identity = (ready['instance_id'], ready['protocol_version'])
        self.thread = self.cli('thread', 'create', '--cwd', str(self.home))['thread_id']

    def stop(self):
        if self.proc.poll() is None:
            run(self.base + ['shutdown'], user=self.user, ok=False)
            try:
                self.proc.wait(timeout=8)
            except subprocess.TimeoutExpired:
                self.proc.terminate()
                self.proc.wait(timeout=8)
        self.proc.stdout.close()

    def cli(self, *args):
        return json.loads(run(self.base + list(args), user=self.user).stdout)['result']

    def config(self, name, **settings):
        path = self.home / (name + '.json')
        owned(path, json.dumps(dict(shellboy=CORE, data_dir=str(self.data), **settings)), self.user)
        return str(path)

    def message(self, mid):
        return self.cli('message', 'get', '--message', mid)

    def duties(self, *route):
        return self.cli('message', 'list', '--awaiting', *route)['items']


class Ingress:
    def __init__(self, directory, owner, port, stack):
        self.port = port
        self.owner = owner
        self.proc = None
        self.log = stack.enter_context((directory / f'{owner.user}.log').open('w+'))
        key = directory / f'{owner.user}-host'
        run(['ssh-keygen', '-q', '-t', 'ed25519', '-N', '', '-f', str(key)])
        self.host_public = key.with_suffix('.pub').read_text().split()[:2]
        self.config = directory / f'{owner.user}.sshd'
        self.authorized = directory / f'{owner.user}.authorized'
        self.authorized.touch(mode=0o644)
        self.config.write_text(f'''Port {port}
ListenAddress {LOOPBACK}
HostKey {key}
AuthorizedKeysFile {self.authorized}
AllowUsers {owner.user}
PubkeyAuthentication yes
AuthenticationMethods publickey
PasswordAuthentication no
KbdInteractiveAuthentication no
PermitRootLogin no
PermitUserEnvironment no
DisableForwarding yes
PermitTTY no
UsePAM no
StrictModes yes
''')
        stack.callback(self.stop)
        # Runner-only directory must be searchable to the target user; host private key is root-only.

    def start(self):
        self.proc = subprocess.Popen(['/usr/sbin/sshd', '-D', '-e', '-f', str(self.config)],
                                     stdout=self.log, stderr=self.log)
        try:
            until(lambda: run(['ssh-keyscan', '-T', '1', '-t', 'ed25519', '-p', str(self.port),
                               LOOPBACK], ok=False).returncode == 0)
        except AssertionError:
            self.log.seek(0)
            raise AssertionError(self.log.read()) from None

    def stop(self):
        if self.proc and self.proc.poll() is None:
            self.proc.terminate()
            self.proc.wait(timeout=5)

    def route(self, sender, mode, config):
        name = f'{sender.user}-{self.owner.user}-{mode}'
        key = sender.home / (name + '.key')
        run(['ssh-keygen', '-q', '-t', 'ed25519', '-N', '', '-f', str(key)], user=sender.user)
        key.chmod(0o600)
        public = Path(str(key) + '.pub').read_text().strip()
        with self.authorized.open('a') as file:
            file.write(f'restrict,command="{TEAM} {mode} {config}" {public}\n')
        known = sender.home / (name + '.known_hosts')
        owned(known, f'[{LOOPBACK}]:{self.port} {" ".join(self.host_public)}\n', sender.user)
        return ['/usr/bin/ssh', '-F', '/dev/null', '-T', '-p', str(self.port), '-i', str(key),
                '-o', 'BatchMode=yes', '-o', 'IdentitiesOnly=yes', '-o', 'IdentityAgent=none',
                '-o', 'StrictHostKeyChecking=yes', '-o', f'UserKnownHostsFile={known}',
                '-o', 'GlobalKnownHostsFile=/dev/null', '-o', 'ConnectTimeout=3',
                '-o', 'ControlMaster=no', '-o', 'ControlPath=none', f'{self.owner.user}@{LOOPBACK}']


# An OS-level probe distinguishes EACCES from a missing or dead listener.
SOCKET_PROBE = """
import errno
import socket
import sys

with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as s:
    s.settimeout(3)
    try:
        s.connect(sys.argv[1])
    except OSError as err:
        if err.errno == errno.EACCES:
            print('permission denied')
            sys.exit(13)
        raise
    s.sendall(b'GET /_team/backend-status HTTP/1.1\\r\\nHost: studio.example.test\\r\\nConnection: close\\r\\n\\r\\n')
    with s.makefile('rb') as response:
        print(response.readline(1024).decode('ascii').strip())
"""


def verify_studio_socket(path, owner, front, front_group, other_owner):
    info = path.lstat()
    gid = grp.getgrnam(front_group).gr_gid
    assert stat.S_ISSOCK(info.st_mode), f'not a Unix socket: {path}'
    assert stat.S_IMODE(info.st_mode) == 0o660, f'wrong Studio socket mode: {path}'
    assert (info.st_uid, info.st_gid) == (pwd.getpwnam(owner).pw_uid, gid)
    for user in (owner, other_owner):
        assert gid not in os.getgrouplist(user, pwd.getpwnam(user).pw_gid)
    assert gid in os.getgrouplist(front, pwd.getpwnam(front).pw_gid)
    command = [sys.executable, '-c', SOCKET_PROBE, str(path)]
    allowed = run(command, user=front)
    assert allowed.stdout.split()[:2] == ['HTTP/1.1', '204'], allowed.stdout
    refused = run(command, user=other_owner, ok=False)
    assert (refused.returncode, refused.stdout.strip()) == (13, 'permission denied'), refused


def start_studio(argv, user, stack, *, env=None):
    proc = subprocess.Popen(['runuser', '-u', user, '--', *argv], start_new_session=True,
                            stdin=subprocess.DEVNULL, env=env)

    def stop():
        if proc.poll() is None:
            os.killpg(proc.pid, signal.SIGTERM)
            try:
                proc.wait(timeout=8)
            except subprocess.TimeoutExpired:
                os.killpg(proc.pid, signal.SIGKILL)
                proc.wait(timeout=5)

    stack.callback(stop)

    return proc, stop


def start_studio_backend(root, owner, stack):
    folder = root / f'studio-{owner.user}'
    gid = grp.getgrnam(FRONT).gr_gid
    folder.mkdir()
    os.chown(folder, pwd.getpwnam(owner.user).pw_uid, gid)
    folder.chmod(0o2750)
    path = folder / 'studio.sock'
    argv = [STUDIO, '--team-backend-socket', str(path), '--data-dir', str(owner.data),
            '--config-dir', str(owner.home / 'studio-config'), '--allow-host', STUDIO_HOST]
    proc, stop = start_studio(argv, owner.user, stack)

    def ready():
        assert proc.poll() is None, f'Studio backend for {owner.user} exited: {proc.returncode}'
        if not path.is_socket():
            return False
        probe = run([sys.executable, '-c', SOCKET_PROBE, str(path)], user=owner.user, ok=False)
        return probe.returncode == 0 and probe.stdout.split()[:2] == ['HTTP/1.1', '204']

    until(ready)
    return path, stop


def http(path, user, target, *, identity=None, body=None, ok=True):
    argv = ['curl', '--silent', '--show-error', '--max-time', '4', '--noproxy', '*',
            '--unix-socket', str(path), '--write-out', '\n%{http_code}']
    if identity is not None:
        argv += ['--header', f'{IDENTITY_HEADER}: {identity}']
    if body is not None:
        argv += ['--header', 'Content-Type: application/json',
                 '--header', f'Origin: https://{STUDIO_HOST}', '--data', json.dumps(body)]
    result = run(argv + [f'http://{STUDIO_HOST}{target}'], user=user, ok=ok)
    if result.returncode:
        return None
    text, code = result.stdout.rsplit('\n', 1)
    return int(code), text


def verify_front(root, alice, bob, backends, stack):
    folder = root / 'studio-front'
    folder.mkdir()
    gateway_gid = grp.getgrnam(GATEWAY).gr_gid
    front = pwd.getpwnam(FRONT)
    gateway = pwd.getpwnam(GATEWAY)
    os.chown(folder, front.pw_uid, gateway_gid)
    folder.chmod(0o2750)
    path = folder / 'gateway.sock'
    routes = root / 'owners.json'
    config = root / 'team.json'
    routes.write_text(json.dumps([
        dict(identity=owner.user, backend=dict(socket=str(backends[owner.user][0]),
             uid=pwd.getpwnam(owner.user).pw_uid)) for owner in (alice, bob)
    ]))
    config.write_text(json.dumps(dict(listen_socket=str(path), public_host=STUDIO_HOST,
        gateway_url='https://gateway.example.test/', owner_routes=str(routes),
        trusted_proxy=dict(uid=gateway.pw_uid, identity_header=IDENTITY_HEADER))))
    for file in (routes, config):
        file.chmod(0o644)  # root-owned synthetic config; the front cannot edit it
    proc, _ = start_studio([STUDIO, '--team-config', str(config)], FRONT, stack)

    def routed(identity, target='/', body=None, *, ok=True):
        # The controlled stub supplies the principal; it never forwards caller headers.
        return http(path, GATEWAY, target, identity=identity, body=body, ok=ok)

    def ready():
        assert proc.poll() is None, f'Studio front exited: {proc.returncode}'
        return path.is_socket() and routed('alice', ok=False)

    assert until(ready)[0] == 200
    assert routed('bob')[0] == 200
    info = path.lstat()
    assert stat.S_IMODE(info.st_mode) == 0o660
    assert (info.st_uid, info.st_gid) == (front.pw_uid, gateway_gid)

    # Give the disposable backends distinct values for a real per-backend preference.
    preference = '/guide-preference'
    values = ((alice, False), (bob, True))
    for owner, enabled in values:
        assert http(backends[owner.user][0], FRONT, preference, body={'enabled': enabled})[0] == 204
    for owner, enabled in values:
        code, text = routed(owner.user, preference)
        assert code == 200 and json.loads(text) == {'enabled': enabled}
    code, body = routed('unassigned')
    assert code == 503 and 'data-entry-state="not_ready"' in body
    assert routed('alice', '/_team/backend-status')[0] == 404

    bob_socket, stop_bob = backends['bob']
    stop_bob()
    assert not bob_socket.exists(), 'Bob Studio socket was not removed on shutdown'
    code, body = routed('bob')
    assert code == 502 and 'data-entry-state="unreachable"' in body
    assert routed('alice')[0] == 200
    print('Studio front: Alice and Bob reached their own backends; unknown is Not ready; Bob down is Unreachable', flush=True)


def directory_trial(root, alice, bob, stack):
    private = root / 'directory-private'
    private.mkdir(mode=0o700)
    admin_sock, reach_sock, receiver_sock = (root / name for name in ('d-admin', 'd-reach', 'd-recv'))
    config = private / 'directory.json'
    config.write_text(json.dumps(dict(database=str(private / 'directory.sqlite'), sockets=[
        dict(path=str(admin_sock), uid=os.geteuid(), role=dict(kind='admin')),
        dict(path=str(reach_sock), uid=pwd.getpwnam(alice.user).pw_uid,
             role=dict(kind='member', member=alice.user)),
        dict(path=str(receiver_sock), uid=pwd.getpwnam(bob.user).pw_uid,
             role=dict(kind='receiver', **{'from': alice.user, 'to': bob.user})),
    ])))
    service = subprocess.Popen([DIRECTORY, 'serve', '--config', str(config)],
                               stdout=subprocess.PIPE, text=True)

    def stop():
        service.terminate()
        service.wait(timeout=5)
        service.stdout.close()

    stack.callback(stop)
    import select
    assert select.select([service.stdout], [], [], 10)[0], 'directory readiness timed out'
    assert service.stdout.readline().strip() == 'directory_ready'
    members, policy = private / 'members.json', private / 'team.toml'
    members.write_text(json.dumps(dict(schema=1, groups=[], users=[
        dict(id=owner.user, userName=owner.user, displayName=owner.user, active=True)
        for owner in (alice, bob)])))

    def publish(allow):
        tuples = "[[tuples]]\nfrom='member:alice'\nto='member:bob'\nrelation='ask'\n" if allow else ''
        policy.write_text("schema=1\nteam='trial'\n" + tuples +
                          "[relations.ask]\ntransport='restricted-ssh'\nrequest_bytes=128\nanswer_bytes=128\n")
        run([DIRECTORY, 'publish', '--socket', str(admin_sock), '--members', str(members),
             '--policy', str(policy)])
        reach = json.loads(run([TEAM, 'reach', '--socket', str(reach_sock)], user=alice.user).stdout)
        assert [edge['peer'] for edge in reach['edges']] == (['trial/bob'] if allow else [])

    def export():
        return [json.loads(line) for line in
                run([DIRECTORY, 'activity-export', '--socket', str(admin_sock)]).stdout.splitlines()]

    return receiver_sock, publish, export


def main():
    with ExitStack() as stack:
        root = Path(stack.enter_context(tempfile.TemporaryDirectory(prefix='team-trial-', dir='/run')))
        root.chmod(0o755)
        model = stack.enter_context(ThreadingHTTPServer((LOOPBACK, 0), Model))
        model.release = root / 'release'
        threading.Thread(target=model.serve_forever, daemon=True).start()
        stack.callback(model.shutdown)
        admin, alice, bob = [Owner(u, model.server_port, stack) for u in ('team-admin', 'alice', 'bob')]
        backends = {}
        for owner, other in ((alice, bob), (bob, alice)):
            path, stop = start_studio_backend(root, owner, stack)
            backends[owner.user] = path, stop
            verify_studio_socket(path, owner.user, FRONT, FRONT, other.user)
        print('Studio sockets: front group reaches both owners; different owners denied by the OS', flush=True)
        verify_front(root, alice, bob, backends, stack)
        bob_ssh = Ingress(root, bob, 22231, stack)
        admin_ssh = Ingress(root, admin, 22232, stack)
        receiver_sock, publish, activity = directory_trial(root, alice, bob, stack)
        publish(True)
        limits = dict(request_bytes=128, answer_bytes=128)
        locks = bob.home / 'directory-locks'
        run(['mkdir', '-m', '0700', str(locks)], user=bob.user)
        receive = bob.config('receive', thread=bob.thread, route='trial/alice',
                             directory_socket=str(receiver_sock), submission_lock_dir=str(locks), **limits)
        transport = bob_ssh.route(alice, 'receive-ask', receive)
        bridge = alice.config('bridge', recipient='bridge-bob', transport=transport, **limits)
        stack.callback(model.release.touch)
        bob_ssh.start()

        # A caller-supplied command does not execute; the fixed receiver handles the frame.
        probe = dict(kind='observe', ask='00000000-0000-0000-0000-000000000000')
        result = run(transport + ['echo unexpected-shell'], user=alice.user, text=json.dumps(probe))
        assert json.loads(result.stdout) == {'state': 'absent'}
        wrong_key = alice.home / 'unprovisioned.key'
        run(['ssh-keygen', '-q', '-t', 'ed25519', '-N', '', '-f', str(wrong_key)], user=alice.user)
        wrong_key.chmod(0o600)
        unauthorized = list(transport)
        unauthorized[unauthorized.index('-i') + 1] = str(wrong_key)
        denied = run(unauthorized, user=alice.user, text=json.dumps(probe), ok=False)
        assert denied.returncode == 255 and 'Permission denied' in denied.stderr
        wrong_pin = alice.home / 'wrong.known_hosts'
        owned(wrong_pin, f'[{LOOPBACK}]:{bob_ssh.port} {" ".join(admin_ssh.host_public)}\n', alice.user)
        untrusted_host = [f'UserKnownHostsFile={wrong_pin}' if arg.startswith('UserKnownHostsFile=')
                          else arg for arg in transport]
        mismatch = run(untrusted_host, user=alice.user, text=json.dumps(probe), ok=False)
        assert mismatch.returncode == 255 and 'Host key verification failed' in mismatch.stderr
        print('Pinned host key, per-route key and forced command verified', flush=True)

        alice.cli('message', 'send', '--thread', alice.thread, '--text', 'fixture_begin')
        aid = until(lambda: alice.duties('--to', 'bridge-bob'))[0]['message_id']
        run([TEAM, 'bridge', bridge], user=alice.user)
        bid = until(lambda: bob.duties('--owed-by-thread', bob.thread))[0]['message_id']
        until(lambda: bob.message(bid)['delivery_status'] == 'applied')
        bob_ssh.stop()
        assert run([TEAM, 'bridge', bridge], user=alice.user, ok=False).returncode != 0
        assert alice.message(aid)['reply']['state'] == 'pending'
        bob_ssh.start()
        publish(False)
        run([TEAM, 'bridge', bridge], user=alice.user)
        assert [d['message_id'] for d in bob.duties('--owed-by-thread', bob.thread)] == [bid]
        bob.cli('message', 'reply', '--message', bid, '--text', 'Exact SSH trial answer')
        model.release.touch()
        run([TEAM, 'bridge', bridge], user=alice.user)
        reply = alice.message(aid)['reply']
        assert reply['state'] == 'replied'
        assert alice.cli('history', 'read', '--node', reply['node_id'],
                         '--limit-bytes', '128')['text'] == 'Exact SSH trial answer'
        accepted = [row for row in activity() if row['outcome'] == 'accepted' and row['request_id'] == aid]
        assert len(accepted) == 1 and accepted[0]['from'] == 'trial/alice' and accepted[0]['to'] == 'trial/bob'
        alice.cli('message', 'send', '--thread', alice.thread, '--text', 'fixture_begin')
        denied_id = until(lambda: alice.duties('--to', 'bridge-bob'))[0]['message_id']
        refused = run([TEAM, 'bridge', bridge], user=alice.user, ok=False)
        assert refused.returncode != 0 and 'rejected-no-edge' in refused.stderr
        assert alice.message(denied_id)['reply']['state'] == 'pending'
        assert not bob.duties('--owed-by-thread', bob.thread)
        print('Directory commit: SSH ask and exact reply survived revoke; next ask refused', flush=True)

def health():
    assert run([CORE, '--version']).stdout.strip() == 'shellboy 0.24.0 (protocol 95)'
    with ExitStack() as stack:
        root = Path(stack.enter_context(tempfile.TemporaryDirectory(prefix='team-health-', dir='/run')))
        root.chmod(0o755)
        model = stack.enter_context(ThreadingHTTPServer((LOOPBACK, 0), Model))
        model.release = root / 'release'
        threading.Thread(target=model.serve_forever, daemon=True).start()
        stack.callback(model.shutdown)
        admin, bob = [Owner(user, model.server_port, stack, exact_health=True)
                      for user in ('team-admin', 'bob')]
        ingress = Ingress(root, admin, 22232, stack)
        collect = admin.config('collector', thread=admin.thread, route='bob')
        report = bob.config('report', transport=ingress.route(bob, 'receive-health', collect))
        ingress.start()
        run([TEAM, 'report', report], user=bob.user)
        def report_node():
            items = admin.cli('history', 'list', '--thread', admin.thread)['items']
            return next((item['node_id'] for item in items if item.get('kind') == 'user'), None)
        node = until(report_node)
        body = admin.cli('history', 'read', '--node', node, '--limit-bytes', '4096')['text']
        label, facts = body.split('\n', 1)
        assert label == 'Owner health from bob'
        facts = json.loads(facts)
        assert facts['kind'] == 'health'
        assert facts['version'] == '0.24.0'
        assert facts['protocol'] == bob.identity[1] == 95
        assert facts['storage']['db_bytes'] > 0 and facts['service_failures'] == []
        print('Bob health facts arrived in the admin Thread over SSH', flush=True)


if __name__ == '__main__':
    if sys.argv[1:] == ['--health']:
        health()
    else:
        assert not sys.argv[1:]
        main()
