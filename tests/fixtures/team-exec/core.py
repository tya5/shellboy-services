#!/usr/bin/env python3
import json
import sys
from pathlib import Path

protocol = int((Path(__file__).resolve().parents[3] / '.github/acp-core-protocol.txt').read_text())

ask = '00000000-0000-0000-0000-000000000003'
other = '00000000-0000-0000-0000-000000000007'
old = '00000000-0000-0000-0000-000000000008'
thread = '00000000-0000-0000-0000-000000000001'
destination = '00000000-0000-0000-0000-000000000004'
answer = '00000000-0000-0000-0000-000000000005'
body = 'A literal body: $(not-a-command); [two words]'
reply = 'A literal reply: $HOME; two words'
assert sys.argv[1] == '--data-dir'
data = Path(sys.argv[2])
args = sys.argv[3:]
result = {}
if data.name == 'alice':
    with (data / 'cli.jsonl').open('a') as log:
        log.write(json.dumps(args) + '\n')
    if args == ['message', 'list', '--awaiting', '--to', 'bridge-bob']:
        # This receipt is the only discovery page that may contain this ask.
        result['items'] = [] if (data / 'enumerated').exists() else [{'message_id': ask}]
        (data / 'enumerated').touch()
    elif args[:3] == ['message', 'get', '--message']:
        ident = args[3]
        assert ident in (ask, other, old), args
        state = 'replied' if ident == ask and (data / 'reply').exists() else 'pending'
        result = {'message_id': ident, 'reply': {'state': state}}
        if ident != old:
            result['named_recipient'] = 'bridge-alice' if ident == other else 'bridge-bob'
    elif args == ['history', 'read', '--node', ask, '--limit-bytes', '1024']:
        result['text'] = body
    elif args == ['message', 'reply', '--message', ask, '--text-stdin']:
        assert sys.stdin.read() == reply
        assert not (data / 'reply').exists()
        (data / 'reply').write_text(reply)
    else:
        raise AssertionError(args)
elif data.name == 'bob':
    if args == ['status', '--limit', '1']:
        result['operation_epoch'] = '00000000-0000-0000-0000-000000000002.0'
    elif args[:1] == ['--operation-id']:
        assert args[2:] == ['message', 'ask', '--thread', thread, '--sender-label',
                            'fixture/alice', '--text-stdin'], args
        assert sys.stdin.read() == body
        assert not (data / 'ask').exists()
        (data / 'ask').write_text(args[1])
        result['message_id'] = destination
    elif args[:3] == ['operation', 'get', '--operation']:
        assert args[3] == (data / 'ask').read_text()
        result = {'operation_id': args[3], 'result_expired': False, 'result_uncertain': False,
                  'outcome': {'result': {'message_id': destination}}}
    elif args == ['message', 'get', '--message', destination]:
        result['reply'] = {'state': 'replied', 'node_id': answer}
    elif args == ['history', 'read', '--node', answer, '--limit-bytes', '1024']:
        result['text'] = reply
    else:
        raise AssertionError(args)
else:
    raise AssertionError(data)
print(json.dumps({'ok': True, 'protocol_version': protocol, 'result': result}))
