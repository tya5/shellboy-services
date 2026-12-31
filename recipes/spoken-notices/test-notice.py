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
        self.locked, self.idle, self.uid, self.console, self.login = False, 0, os.getuid(), True, True
        self.clock = datetime.time(12)
        self.next_id = 0
        self.reads = 0
        self.titles = 0
        self.cursor_args = []
        self.events = iter(())
        self.denied = False
        self.broken = False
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
            assert args[2:4] == ['--awaiting', '--to']
            if args[4] == 'human':
                self.reads += 1
                if self.dropped and self.reads == 2:
                    del self.open[self.dropped]
            items = [dict(message_id=i, thread_id=i, excerpt='NEVER SPEAK OR LOG THIS')
                     for i, (kind, _) in self.open.items() if kind == args[4]]
            if '--cursor' in args and self.broken:
                self.broken = False
                return subprocess.CompletedProcess(_, 1, b'{"ok":false,"error":{"code":"app_not_running"}}')
            if self.cap and args[4] == 'human':
                result = dict(items=items[:1], next_cursor='more')
            else:
                # First page may be empty even when a continuation exists.
                result = dict(items=items) if '--cursor' in args else dict(items=[], next_cursor='page2')
        elif cmd == ['thread', 'list']:
            assert args[2:6] in (['--archived', 'include', '--state', 'failed'],
                                 ['--archived', 'include', '--state', 'recovery_wait'])
            result = dict(items=[dict(thread_id=i) for i, (kind, _) in self.open.items() if kind == args[5]])
        elif cmd == ['thread', 'get']:
            self.titles += 1
            kind, title = self.open[args[3]]
            result = dict(title=title, activity=dict(turn=dict(state=kind, turn_id=args[3])))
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

        seen = json.loads(self.marked.read_text()) if self.marked.exists() else {}
        with patch.dict(os.environ, {'SHELLBOY_DATA_DIR': str(self.marked.parent)}), \
                patch.object(notice.subprocess, 'run', child), patch.object(notice.dt, 'datetime', Clock), \
                patch.object(notice.time, 'sleep'), contextlib.redirect_stderr(self.logs):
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
    assert actual == expected, (label, actual, expected)
    print(f"{label}: {' | '.join(actual) or '(no line)'}")


def main(root):
    def fixture(label):
        folder = root / label
        folder.mkdir()
        return Fixture(folder)

    f = fixture('single')
    report('question / near', f.run(event(), set_then(lambda: f.add('human', '予約の確認画面'))),
           ['お知らせです。予約の確認画面から質問が1件あります。'])
    f = fixture('done')
    report('requested completion', f.run(event(), set_then(lambda: f.add('voice', '昨夜のテスト'))),
           ['お知らせです。昨夜のテストが終わりました。'])
    for state in ('recovery_wait', 'failed'):
        f = fixture(state)
        report(state, f.run(event(), set_then(lambda: f.add(state, '週次の予定'))),
               ['お知らせです。週次の予定が止まっています。'])

    def three(f):
        for kind in ('human', 'voice', 'recovery_wait'):
            f.add(kind, 'fixture')

    f = fixture('batch')
    report('several', f.run(event(), set_then(lambda: three(f))), ['お知らせが3件あります。'])
    f = fixture('first')
    f.add('human', 'fixture')
    report('first start', f.run(event()), ['お知らせが1件あります。'])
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
               ['お知らせが3件あります。'])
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
    assert f.logs.getvalue() == 'spoken-notices: speak command failed; notice not retried\n'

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
           ['お知らせが1件あります。', 'お知らせです。再起動後のテストが終わりました。'])
    def refuse():
        f.denied = True
        return event('timeout')
    report('refused cursor (no additional line)', f.run(event(), refuse, event(), event()),
           ['お知らせが1件あります。', 'お知らせです。再起動後のテストが終わりました。'])
    assert f.cursor_args[-3] == []

    f = fixture('prune')
    old = f.add('human', 'fixture')
    failed = f.add('recovery_wait', 'fixture')
    report('journal seed', f.run(event()), ['お知らせが2件あります。'])
    del f.open[old]
    f.broken = True
    report('broken list; no new output', f.run(event()), ['お知らせが2件あります。'])
    assert set(json.loads(f.marked.read_text())) == {old, failed}
    # A refusal must not prune before a fresh baseline has been read.
    f.locked = True
    report('refused cursor alone; no new output', f.run(refuse), ['お知らせが2件あります。'])
    f.locked = False
    assert set(json.loads(f.marked.read_text())) == {old, failed}
    report('complete list prunes closed ID; no new output', f.run(event()), ['お知らせが2件あります。'])
    assert set(json.loads(f.marked.read_text())) == {failed}

    f = fixture('overflow')
    f.add('human', 'first')
    f.add('human', 'beyond page budget')
    f.cap = True
    report('page cap; no exact count or repeat', f.run(event(), event()), ['お知らせは1件より多くあります。'])
    assert len(json.loads(f.marked.read_text())) == 1

    f = fixture('privacy')
    f.settings.update(generic=True, language='en')
    report('generic English', f.run(event(), set_then(lambda: f.add('human', 'not spoken'))),
           ['There is a notice.'])
    assert f.titles == 0


if __name__ == '__main__':
    with tempfile.TemporaryDirectory(prefix='spoken-notices-test-') as directory:
        main(Path(directory))
