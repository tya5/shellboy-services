"""Exercise CLI negotiation with a loopback Streamable HTTP fixture."""
import http.server
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import threading


class Mcp(http.server.BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def reply(self, status, body=None, **headers):
        payload = b'' if body is None else json.dumps(body).encode()
        self.send_response(status)
        self.send_header('Content-Type', 'application/json')
        self.send_header('Content-Length', str(len(payload)))
        for name, value in headers.items():
            self.send_header(name.replace('_', '-'), value)
        self.end_headers()
        self.wfile.write(payload)

    def do_POST(self):
        request = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
        method = request['method']
        version = self.headers.get('MCP-Protocol-Version')
        if method == 'initialize':
            self.server.observed.append((method, version, request['params']['protocolVersion']))
            return self.reply(200, dict(jsonrpc='2.0', id=request['id'], result=dict(
                protocolVersion=self.server.selected, capabilities={'tools': {}})),
                MCP_Session_Id='fixture')
        self.server.observed.append((method, version, self.headers.get('MCP-Session-Id')))
        if method == 'notifications/initialized':
            return self.reply(202)
        self.reply(200, dict(jsonrpc='2.0', id=request['id'], result=TOOL_RESULT))

    def do_DELETE(self):
        self.server.observed.append(('DELETE', self.headers.get('MCP-Protocol-Version'),
                                     self.headers.get('MCP-Session-Id')))
        self.reply(204)


TOOL_RESULT = dict(content=[dict(type='text', text='fixture')], structuredContent={'value': 17})
PREFERRED = '2025-11-25'

with tempfile.TemporaryDirectory() as temp, http.server.HTTPServer(('127.0.0.1', 0), Mcp) as server:
    port = server.server_address[1]
    config = Path(temp) / 'mcp.json'
    config.write_text(json.dumps({'servers': [dict(name='fixture', type='http',
                                                  url=f'http://127.0.0.1:{port}/mcp')]}))
    worker = threading.Thread(target=server.serve_forever, daemon=True)
    worker.start()
    try:
        for selected in [PREFERRED, '2025-06-18', '2025-03-26', '2024-11-05', '2026-01-01']:
            server.selected = selected
            server.observed = []
            output = subprocess.run([sys.argv[1], '--config', str(config),
                                     'call', 'fixture', 'check', '{}'],
                                    capture_output=True, text=True, timeout=10)
            initialize = ('initialize', None, PREFERRED)
            if selected == '2026-01-01':
                assert output.returncode != 0 and not output.stdout, output
                for token in ['mcp_unsupported_protocol_version', PREFERRED, selected]:
                    assert token in output.stderr, output
                assert server.observed == [initialize, ('DELETE', None, 'fixture')], server.observed
            else:
                assert output.returncode == 0, output
                assert json.loads(output.stdout) == TOOL_RESULT, output
                assert server.observed == [initialize, *[
                    (method, selected, 'fixture')
                    for method in ['notifications/initialized', 'tools/call', 'DELETE']
                ]], server.observed
    finally:
        server.shutdown()
        worker.join()
