"""Offline contract check: fake owner and ioreg, real stdin-to-file command."""
import contextlib
import datetime
import io
import json
import os
from pathlib import Path
import plistlib
import subprocess
import sys
import tempfile
import uuid
from unittest.mock import patch

import notice


class EndOfFixture(Exception):
    pass


class Fixture:
    def __init__(self, root):
        self.marked = root / "marked.json"
        self.sink = root / "spoken.txt"
        self.settings = dict(language="ja", idle_seconds=300, generic=False, quiet=[],
                             enabled=notice.KINDS, speak=[sys.executable, "-c",
                                 "import sys; open(sys.argv[1], 'ab').write(sys.stdin.buffer.read())", str(self.sink)])
        self.open = {}
        self.dropped = None
        self.lock_at_read = None
        self.locked, self.idle, self.uid, self.console, self.login = False, 0, os.getuid(), True, True
        self.clock = datetime.time(12)
        self.next_id = 0
        self.reads = 0
        self.titles = 0
        self.cursor_args = []
        self.events = iter(())
        self.denied = False
        self.broken = False
        self.timeouts = 0
        self.timed_out_at = []
        self.archived = set()
        self.recovery = {}
        self.elapsed = 0
        self.looks = []
        self.cap = False
        self.logs = io.StringIO()

    def add(self, kind, title):
        self.next_id += 1
        key = str(uuid.UUID(int=self.next_id))
        self.open[key] = kind, title
        return key

    def owner(self, _, *, stdout, stderr, timeout):
        args = _[3:]
        assert _[:3] == ['shellboy', '--data-dir', os.environ['SHELLBOY_DATA_DIR']]
        cmd = args[:2]
        if cmd == ['events', 'wait']:
            self.cursor_args.append(args[2:])
            if self.denied:
                self.denied = False
                return subprocess.CompletedProcess(_, 1, b'{"ok":false,"error":{"code":"cursor_expired"}}')
            try:
                event = next(self.events)
            except StopIteration:
                raise EndOfFixture from None
            if callable(event):
                event = event()
            result = event
        elif cmd == ['message', 'list']:
            assert '--awaiting' in args
            recipient = args[args.index('--to') + 1]
            if recipient == 'human' and '--cursor' not in args:
                self.looks.append(self.elapsed)
            if recipient == 'human':
                self.reads += 1
                if self.reads == self.lock_at_read:
                    self.locked = True
                if self.dropped and self.reads == 2:
                    del self.open[self.dropped]
            items = [dict(message_id=i, thread_id=i, excerpt='NEVER SPEAK OR LOG THIS')
                     for i, (kind, _) in self.open.items() if kind == recipient]
            if '--cursor' in args and self.timeouts:
                self.timeouts -= 1
                self.timed_out_at.append(self.elapsed)
                raise subprocess.TimeoutExpired(_, timeout)
            if '--cursor' in args and self.broken:
                self.broken = False
                return subprocess.CompletedProcess(_, 1, b'{"ok":false,"error":{"code":"app_not_running"}}')
            if recipient == 'human' and (self.cap is True or self.reads <= self.cap):
                result = dict(items=items[:1], next_cursor='more')
            else:
                # First page may be empty even when a continuation exists.
                result = dict(items=items) if '--cursor' in args else dict(items=[], next_cursor='page2')
        elif cmd == ['thread', 'list']:
            state = args[args.index('--state') + 1]
            exclude = args[args.index('--archived') + 1] == 'exclude'
            result = dict(items=[dict(thread_id=i) for i, (kind, _) in self.open.items()
                                 if kind == state and (not exclude or i not in self.archived)])
        elif cmd == ['thread', 'get']:
            self.titles += 1
            kind, title = self.open[args[3]]
            result = dict(title=title, archived_at='fixture' if args[3] in self.archived else None,
                          activity=dict(turn=dict(
                state=kind, turn_id=args[3], recovery_reason=json.dumps(self.recovery.get(args[3], {})))))
        else:
            raise AssertionError(args)
        return subprocess.CompletedProcess(_, 0, json.dumps(dict(ok=True, result=result)).encode())

    def run(self, *events):
        self.events = iter(events)
        real_run = subprocess.run

        def child(argv, **kwargs):
            if argv[0] == 'shellboy':
                return self.owner(argv, **kwargs)
            if argv[0] == '/usr/sbin/ioreg':
                assert argv[1:3] == ['-a', '-r'] and argv[-2:] == ['-d', '1']
                if argv[3:5] == ['-n', 'Root']:
                    session = dict(kCGSSessionUserIDKey=self.uid, kCGSSessionOnConsoleKey=self.console,
                                   kCGSessionLoginDoneKey=self.login)
                    if self.locked:
                        session['CGSSessionScreenIsLocked'] = True
                    result = [dict(IOConsoleUsers=[session])]
                else:
                    assert argv[3:5] == ['-c', 'IOHIDSystem']
                    result = [dict(HIDIdleTime=self.idle)]
                return subprocess.CompletedProcess(argv, 0, plistlib.dumps(result))
            return real_run(argv, **kwargs)

        combine = datetime.datetime.combine

        class Clock:
            @staticmethod
            def now():
                return combine(datetime.date(2026, 1, 1), self.clock)

        def sleep(seconds):
            self.elapsed += seconds

        seen = json.loads(self.marked.read_text()) if self.marked.exists() else {}
        with patch.dict(os.environ, {'SHELLBOY_DATA_DIR': str(self.marked.parent)}), \
                patch.object(notice.subprocess, 'run', child), patch.object(notice.dt, 'datetime', Clock), \
                patch.object(notice.time, 'sleep', sleep), contextlib.redirect_stderr(self.logs):
            try:
                notice.watch(self.settings, self.marked, seen)
            except EndOfFixture:
                pass
        return self.sink.read_text().splitlines() if self.sink.exists() else []


def event(status='changed', cursor='c'):
    return dict(status=status, change_cursor=cursor)


def set_then(f, status='changed'):
    def mutate():
        f()
        return event(status)
    return mutate


def report(label, actual, expected):
    assert len(actual) == len(expected), (label, actual, expected)
    assert all(all(part in line for part in signal.split('|')) for line, signal in zip(actual, expected)), (label, actual, expected)
    assert all('NEVER SPEAK OR LOG THIS' not in line for line in actual)
    print(f"{label}: {' | '.join(actual) or '(no line)'}")


def main(root):
    def fixture(label):
        folder = root / label
        folder.mkdir()
        return Fixture(folder)

    f = fixture('single')
    report('question / near', f.run(event(), set_then(lambda: f.add('human', '予約の確認画面'))),
           ['予約の確認画面|質問'])
    f = fixture('done')
    report('requested completion', f.run(event(), set_then(lambda: f.add('voice', '昨夜のテスト'))),
           ['昨夜のテスト|終わり'])
    for state in ('recovery_wait', 'failed'):
        f = fixture(state)
        report(state, f.run(event(), set_then(lambda: f.add(state, '週次の予定'))),
               ['週次の予定|止まっ'])

    def three(f):
        for kind in ('human', 'voice', 'recovery_wait'):
            f.add(kind, 'fixture')

    f = fixture('batch')
    report('several', f.run(event(), set_then(lambda: three(f))), ['3件'])
    f = fixture('first')
    f.add('human', 'fixture')
    report('first start', f.run(event()), ['1件'])
    for mode in ('locked', 'away', 'quiet', 'other user', 'not logged in'):
        f = fixture(mode)
        if mode == 'locked':
            attr, blocked, returned = 'locked', True, False
        elif mode == 'away':
            attr, blocked, returned = 'idle', 301 * 10**9, 0
        elif mode == 'quiet':
            f.settings['quiet'] = [datetime.time(22), datetime.time(7)]
            attr, blocked, returned = 'clock', datetime.time(1), datetime.time(7)
        elif mode == 'other user':
            attr, blocked, returned = 'uid', os.getuid() + 1, os.getuid()
        else:
            attr, blocked, returned = 'login', False, True
        setattr(f, attr, blocked)
        three(f)
        report(mode + ' (held)', f.run(event()), [])
        report(mode + ' (returned once)', f.run(event(), set_then(lambda: setattr(f, attr, returned), 'timeout'), event()),
               ['3件'])
    f = fixture('empty return')
    f.locked = True
    saved = f.add('human', 'fixture')
    report('closed while locked; return empty', f.run(event(), set_then(lambda: f.open.pop(saved)),
           set_then(lambda: setattr(f, 'locked', False), 'timeout')), [])

    f = fixture('closed')
    f.dropped = f.add('human', 'fixture')
    report('answered at final read', f.run(event()), [])
    f = fixture('failure')
    f.add('voice', 'private title')
    f.settings['speak'] = [sys.executable, '-c', 'import sys; sys.stderr.write(sys.stdin.read()); sys.exit(7)']
    report('speak failure; no retry', f.run(event(), event()), [])
    assert len(f.logs.getvalue().splitlines()) == 1 and 'private title' not in f.logs.getvalue()

    f = fixture('mark then stop')
    i = f.add('human', 'fixture')
    proof = f.marked.with_name('observed-before-output')
    f.settings['speak'] = [sys.executable, '-c',
                          'import json, os, pathlib, sys; assert sys.argv[3] in json.loads(pathlib.Path(sys.argv[1]).read_text()); pathlib.Path(sys.argv[2]).touch(); os._exit(75)',
                          str(f.marked), str(proof), i]
    report('stopped after marking', f.run(event()), [])
    assert proof.exists()
    assert i in notice.read_json(f.marked, 4096)
    f.settings['speak'] = [sys.executable, '-c',
                          'import sys; open(sys.argv[1], "ab").write(sys.stdin.buffer.read())', str(f.sink)]
    report('mark survives service restart', f.run(event()), [])

    f = fixture('resync')
    f.add('human', 'fixture')
    def restart():
        f.add('voice', '再起動後のテスト')
        return event('resync_required', 'replacement')
    report('owner resync (old once, new once)', f.run(event(), restart, event(), event()),
           ['1件', '再起動後のテスト|終わり'])
    def refuse():
        f.denied = True
        return event('timeout')
    report('refused cursor (no additional line)', f.run(event(), refuse, event(), event()),
           ['1件', '再起動後のテスト|終わり'])

    f = fixture('prune')
    old = f.add('human', 'fixture')
    failed = f.add('recovery_wait', 'fixture')
    report('journal seed', f.run(event()), ['2件'])
    del f.open[old]
    f.broken = True
    report('broken list; no new output', f.run(event()), ['2件'])
    assert set(json.loads(f.marked.read_text())) == {old, failed}
    # A refusal must not prune before a fresh baseline has been read.
    f.locked = True
    report('refused cursor alone; no new output', f.run(refuse), ['2件'])
    f.locked = False
    assert set(json.loads(f.marked.read_text())) == {old, failed}
    report('complete list prunes closed ID; no new output', f.run(event()), ['2件'])
    assert set(json.loads(f.marked.read_text())) == {failed}

    f = fixture('overflow')
    f.add('human', 'first')
    f.add('human', 'beyond page budget')
    f.cap = True
    report('page cap; no exact count or repeat', f.run(event(), event()), ['1件以上'])
    assert len(json.loads(f.marked.read_text())) == 1

    f = fixture('overflow resolves during final read')
    first = f.add('human', 'first')
    second = f.add('human', 'final read only')
    f.cap = notice.PAGES
    report('capped candidates, complete final list', f.run(event()), ['1件以上'])
    assert set(json.loads(f.marked.read_text())) == {first}
    report('final-only notice delivered next look', f.run(event()), ['1件以上', '1件'])
    assert set(json.loads(f.marked.read_text())) == {first, second}

    f = fixture('scheduled')
    automatic = f.add('recovery_wait', '自動で再開する会話')
    manual = f.add('recovery_wait', '確認が必要な会話')
    details = {"usage_limit": {"kind": "usage_limit_reached", "resets_at": 1798725600}}
    f.recovery[automatic] = dict(details=details, hint=(
        'An eligible wait retries once at the reported reset. To change the selection, use /model.'))
    f.recovery[manual] = dict(details=details, hint='No automatic switch or resume.')
    for reset in ({}, {'resets_at': 1}):
        i = f.add('recovery_wait', 'delegated quota')
        f.recovery[i] = dict(details={'agent_failure_reason': {'usage_limit': reset}})
    failed = f.add('failed', 'failed with quota details')
    f.recovery[failed] = dict(details={'agent_failure_reason': {'usage_limit': {}}})
    other = f.add('recovery_wait', '別の理由')
    report('quota recovery waits silent; other recovery and failed counted', f.run(event()), ['2件'])
    assert json.loads(f.marked.read_text()) == {other: 'stopped', failed: 'stopped'}

    f = fixture('busy')
    report('busy owner checks at most once per pause', f.run(event(), event(), event(), event()), [])
    assert len(f.looks) > 1 and all(b - a >= 5 for a, b in zip(f.looks, f.looks[1:]))

    f = fixture('outage')
    closed = f.add('human', 'old')
    report('outage seed', f.run(event()), ['1件'])
    del f.open[closed]
    new = f.add('human', 'new')
    f.timeouts = 2
    def check_no_changes():
        assert json.loads(f.marked.read_text()) == {closed: 'human'}
        return event()
    report('two timed out reads, then recovery', f.run(event(), check_no_changes, check_no_changes),
           ['1件', '1件'])
    assert len(f.logs.getvalue().splitlines()) == 1 and 'NEVER SPEAK OR LOG THIS' not in f.logs.getvalue()
    assert json.loads(f.marked.read_text()) == {new: 'human'}
    first_timeout, last_timeout = f.timed_out_at
    assert last_timeout - first_timeout >= 5 and max(f.looks) - last_timeout >= 5

    f = fixture('archive')
    failure = f.add('failed', 'hidden failure')
    question = f.add('human', 'visible question')
    f.archived.update((failure, question))
    report('archived failure excluded; archived question counted', f.run(event()), ['1件'])
    assert json.loads(f.marked.read_text()) == {question: 'human'}

    f = fixture('final presence')
    f.add('human', 'private title')
    f.lock_at_read = 3  # Initial empty look, candidate look, then final recheck.
    report('lock during final read', f.run(event(), event()), [])
    assert not f.marked.exists()
    report('return after final-read lock', f.run(event(), set_then(lambda: setattr(f, 'locked', False), 'timeout')), ['1件'])
    assert 'private title' not in f.sink.read_text()

    f = fixture('returning stopped work')
    tid = f.add('failed', 'returning fixture')
    report('failure announced once', f.run(event(), event()), ['1件'])
    f.archived.add(tid)
    report('archive retires mark', f.run(event()), ['1件'])
    assert tid not in json.loads(f.marked.read_text())
    f.archived.clear()
    report('unarchive announces again once', f.run(event(), event()), ['1件', '1件'])
    f.open[tid] = 'running', 'returning fixture'
    report('running again retires mark', f.run(event()), ['1件', '1件'])
    assert tid not in json.loads(f.marked.read_text())
    f.open[tid] = 'recovery_wait', 'returning fixture'
    report('new stop on same Turn announces once', f.run(event(), event()), ['1件', '1件', '1件'])

    f = fixture('privacy')
    f.settings.update(generic=True, language='en')
    report('generic English', f.run(event(), set_then(lambda: f.add('human', 'not spoken'))),
           ['notice'])
    assert f.titles == 0 and "not spoken" not in f.sink.read_text()


if __name__ == '__main__':
    with tempfile.TemporaryDirectory(prefix='spoken-notices-test-') as directory:
        main(Path(directory))
