"""Disposable Linux CI: production Unix front with a loopback HTTPS issuer."""
import base64
from contextlib import ExitStack
import grp
import hashlib
import json
import os
from pathlib import Path
import pwd
import runpy
import select
import secrets
import ssl
import subprocess
import sys
import tempfile
import time
from threading import Thread
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import parse_qs, urlencode, urlsplit
from urllib.request import Request, urlopen

trial = runpy.run_path(str(Path(__file__).with_name('team-trial.py')))
FRONT, GATEWAY, STUDIO, HOST = (trial[k] for k in ('FRONT', 'GATEWAY', 'STUDIO', 'STUDIO_HOST'))
CALLBACK = f'https://{HOST}/_team/callback'
CLIENT = 'studio-ci'


def b64(data):
    return base64.urlsafe_b64encode(data).rstrip(b'=').decode()


def fixture_issuer(root, stack):
    # Short-lived, job-local TLS and signing keys. Trust only this fixture for discovery.
    ca_key, ca, tls_key, leaf, csr, extensions, signing = [root / name for name in (
        'ca.key', 'issuer.crt', 'tls.key', 'server.crt', 'server.csr', 'server.ext', 'signing.key',
    )]
    extensions.write_text('basicConstraints=critical,CA:FALSE\nsubjectAltName=IP:127.0.0.1\n'
                          'extendedKeyUsage=serverAuth\nkeyUsage=critical,digitalSignature,keyEncipherment\n')
    for command in (
        ['req', '-x509', '-newkey', 'rsa:2048', '-nodes', '-days', '1', '-subj', '/CN=OIDC Fixture CA',
         '-addext', 'basicConstraints=critical,CA:TRUE', '-addext', 'keyUsage=critical,keyCertSign,cRLSign',
         '-keyout', ca_key, '-out', ca],
        ['req', '-new', '-newkey', 'rsa:2048', '-nodes', '-subj', '/CN=127.0.0.1', '-keyout', tls_key, '-out', csr],
        ['x509', '-req', '-in', csr, '-CA', ca, '-CAkey', ca_key, '-CAcreateserial', '-days', '1',
         '-extfile', extensions, '-out', leaf],
        ['genpkey', '-algorithm', 'RSA', '-pkeyopt', 'rsa_keygen_bits:2048', '-out', signing],
    ):
        subprocess.run(['openssl', *command], check=True, capture_output=True, timeout=10)
    ca.chmod(0o644)
    modulus = subprocess.check_output(['openssl', 'rsa', '-in', signing, '-noout', '-modulus'], timeout=5)
    jwk = dict(kty='RSA', use='sig', alg='RS256', kid='fixture', e='AQAB', n=b64(bytes.fromhex(modulus.decode().strip().split('=')[1])))
    grants = {}

    class Issuer(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def reply(self, value):
            data = json.dumps(value).encode()
            self.send_response(200)
            self.send_header('Content-Type', 'application/json')
            self.send_header('Content-Length', str(len(data)))
            self.end_headers()
            self.wfile.write(data)

        def do_GET(self):
            path = urlsplit(self.path)
            if path.path == '/.well-known/openid-configuration':
                self.reply(dict(issuer=base, authorization_endpoint=base + '/authorize', token_endpoint=base + '/token',
                                jwks_uri=base + '/keys', response_types_supported=['code'], subject_types_supported=['public'],
                                id_token_signing_alg_values_supported=['RS256']))
            elif path.path == '/keys':
                self.reply({'keys': [jwk]})
            elif path.path == '/authorize':
                query = parse_qs(path.query)
                subject = self.headers.get('X-Fixture-Subject')
                if (subject not in ('alice', 'bob', 'unassigned') or query.get('client_id') != [CLIENT]
                        or query.get('redirect_uri') != [CALLBACK] or query.get('response_type') != ['code']
                        or query.get('scope') != ['openid'] or query.get('code_challenge_method') != ['S256']
                        or len(query.get('code_challenge', [''])[0]) != 43 or not query.get('nonce') or not query.get('state')):
                    self.send_error(400)
                    return
                code = secrets.token_urlsafe(24)
                grants[code] = (subject, query['nonce'][0], query['code_challenge'][0])
                self.reply({'callback': CALLBACK + '?' + urlencode(dict(code=code, state=query['state'][0]))})
            else:
                self.send_error(404)

        def do_POST(self):
            if self.path != '/token':
                self.send_error(404)
                return
            form = parse_qs(self.rfile.read(int(self.headers['Content-Length'])).decode())
            grant = grants.pop(form.get('code', [''])[0], None)
            if (not grant or b64(hashlib.sha256(form.get('code_verifier', [''])[0].encode()).digest()) != grant[2]
                    or form.get('redirect_uri') != [CALLBACK] or form.get('grant_type') != ['authorization_code']):
                self.send_error(400)
                return
            subject, nonce, _ = grant
            now = int(time.time())
            claims = dict(iss=base, sub=subject, aud=CLIENT, nonce=nonce, iat=now, exp=now + 600)
            header = b64(b'{"alg":"RS256","kid":"fixture"}')
            payload = f'{header}.{b64(json.dumps(claims).encode())}'.encode()
            signature = subprocess.run(['openssl', 'dgst', '-sha256', '-sign', signing], input=payload,
                                       check=True, capture_output=True, timeout=5).stdout
            self.reply(dict(id_token=payload.decode() + '.' + b64(signature), access_token='fixture-unused', token_type='Bearer'))

    server = stack.enter_context(ThreadingHTTPServer(('127.0.0.1', 0), Issuer))
    base = f'https://127.0.0.1:{server.server_port}'
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain(leaf, tls_key)
    server.socket = context.wrap_socket(server.socket, server_side=True)
    Thread(target=server.serve_forever, daemon=True).start()
    stack.callback(server.shutdown)
    return base, ca


# The gateway peer makes the Unix connection; cookie values pass via stdin only.
GATEWAY_CLIENT = r'''
import base64, http.client, json, os, socket, sys
path, host, method = sys.argv[1:]
target, headers = json.load(sys.stdin)
sock = socket.socket(socket.AF_UNIX)
sock.settimeout(10)
sock.connect(path)
conn = http.client.HTTPConnection(host)
conn.sock = sock
if method == 'WS':
    headers.update(Connection='Upgrade', Upgrade='websocket', **{
        'Sec-WebSocket-Key': base64.b64encode(os.urandom(16)).decode(), 'Sec-WebSocket-Version': '13'})
conn.request('GET' if method == 'WS' else method, target, headers=headers)
response = conn.getresponse()
if method == 'WS':
    assert response.status == 101, f'WebSocket upgrade: HTTP {response.status}'
    # The hello frame can already be buffered after the upgrade headers.
    opcode, size = response.fp.read(2)
    assert opcode == 0x81 and size <= 126, 'expected an unmasked Studio hello text frame'
    if size == 126:
        size = int.from_bytes(response.fp.read(2), 'big')
    hello = json.loads(response.fp.read(size))
    assert hello['t'] == 'hello' and hello['owner']['state'] == 'connected', 'Studio did not reach Core'
    info = hello['owner']['info']
    print(json.dumps([info['instance_id'], info['protocol_version']]), flush=True)
    while response.fp.read1(4096):
        pass
else:
    print(json.dumps([response.status, response.getheaders(), response.read().decode()]))
'''


def verify_oidc(root, stack, backends, alice_instance):
    issuer, ca = fixture_issuer(root, stack)
    issuer_tls = ssl.create_default_context(cafile=str(ca))
    folder = root / 'oidc-front'
    folder.mkdir()
    gateway = pwd.getpwnam(GATEWAY)
    os.chown(folder, pwd.getpwnam(FRONT).pw_uid, grp.getgrnam(GATEWAY).gr_gid)
    folder.chmod(0o2750)
    listener = folder / 'gateway.sock'
    routes = root / 'oidc-owners.json'
    routes.write_text(json.dumps([
        dict(identity=dict(issuer=issuer, subject=user), backend=dict(socket=str(path), uid=pwd.getpwnam(user).pw_uid))
        for user, path in backends.items()
    ]))
    config = root / 'oidc-team.json'
    config.write_text(json.dumps(dict(listen_socket=str(listener), public_host=HOST, owner_routes=str(routes),
                                      oidc=dict(peer_uid=gateway.pw_uid, issuer=issuer, client_id=CLIENT, callback=CALLBACK))))
    empty_certs = root / 'empty-cert-dir'
    empty_certs.mkdir(mode=0o755)
    proc, _ = trial['start_studio']([STUDIO, '--team-config', str(config)], FRONT, stack,
                                   env=dict(os.environ, SSL_CERT_FILE=str(ca), SSL_CERT_DIR=str(empty_certs)))

    def ready():
        assert proc.poll() is None, f'OIDC front exited: {proc.returncode}'
        return listener.is_socket()

    trial['until'](ready)

    def command(method):
        return [sys.executable, '-c', GATEWAY_CLIENT, str(listener), HOST, method]

    def headers(cookie):
        return dict(Cookie=cookie, Origin=f'https://{HOST}') if cookie else {}

    def call(method, target, cookie=None):
        p = trial['run'](command(method), user=GATEWAY, text=json.dumps([target, headers(cookie)]), ok=False)
        assert p.returncode == 0, 'fixture gateway request did not complete'
        return json.loads(p.stdout)

    def header(fields, name, prefix=''):
        return next(value for key, value in fields if key.lower() == name and value.startswith(prefix))

    def login(subject):
        code, fields, _ = call('GET', '/_team/sign-in')
        assert code == 303, f'{subject}: sign-in returned HTTP {code}'
        authorize = header(fields, 'location')
        assert authorize.startswith(issuer + '/authorize?')
        binding = header(fields, 'set-cookie', '__Host-studio-login=').split(';', 1)[0]
        with urlopen(Request(authorize, headers={'X-Fixture-Subject': subject}), context=issuer_tls, timeout=5) as response:
            callback = json.load(response)['callback']
        assert callback.startswith(CALLBACK + '?')
        code, fields, _ = call('GET', callback.removeprefix(f'https://{HOST}'), binding)
        assert code == 303 and header(fields, 'location') == '/', f'{subject}: callback returned HTTP {code}'
        return header(fields, 'set-cookie', '__Host-studio-session=').split(';', 1)[0]

    pref = '/guide-preference'
    values = {'alice': False, 'bob': True}
    for user, enabled in values.items():
        assert trial['http'](backends[user], FRONT, pref, body={'enabled': enabled})[0] == 204
    sessions = {user: login(user) for user in (*values, 'unassigned')}
    for user, enabled in values.items():
        status, _, body = call('GET', pref, sessions[user])
        assert status == 200 and json.loads(body) == {'enabled': enabled}
    status, _, body = call('GET', '/', sessions['unassigned'])
    assert status == 503 and 'data-entry-state="not_ready"' in body

    # Leave an actual Studio WebSocket upgrade open while another request signs Alice out.
    tunnel = subprocess.Popen(['runuser', '-u', GATEWAY, '--', *command('WS')],
                              stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
    with tunnel:
        try:
            tunnel.stdin.write(json.dumps(['/ws', headers(sessions['alice'])]))
            tunnel.stdin.close()
            assert select.select([tunnel.stdout], [], [], 5)[0], 'Alice: Studio hello timed out'
            receipt = tunnel.stdout.readline()
            assert receipt, 'Alice: Studio hello was not received'
            assert json.loads(receipt) == [alice_instance, 78], 'Alice: wrong Core instance or IPC'
            assert tunnel.poll() is None
            assert call('POST', '/_team/sign-out', sessions['alice'])[0] == 204
            assert tunnel.wait(timeout=5) == 0, 'Alice forward did not drain'
        finally:
            if tunnel.poll() is None:
                tunnel.kill()
    assert call('GET', pref, sessions['alice'])[0] == 401
    status, _, body = call('GET', pref, sessions['bob'])
    assert status == 200 and json.loads(body) == {'enabled': True}
    print('Studio OIDC: code + S256 verified, Alice reached her IPC 78 owner, Alice/Bob isolated, unknown Not ready, sign-out drained her forward', flush=True)


def main():
    with ExitStack() as stack:
        root = Path(stack.enter_context(tempfile.TemporaryDirectory(prefix='oidc-trial-', dir='/run')))
        root.chmod(0o755)
        model = stack.enter_context(ThreadingHTTPServer(('127.0.0.1', 0), trial['Model']))
        Thread(target=model.serve_forever, daemon=True).start()
        stack.callback(model.shutdown)
        backends = {}
        for name in ('alice', 'bob'):
            owner = trial['Owner'](name, model.server_port, stack)
            backends[name], _ = trial['start_studio_backend'](root, owner, stack)
            if name == 'alice':
                alice_instance = owner.instance_id
        verify_oidc(root, stack, backends, alice_instance)


if __name__ == '__main__':
    main()
