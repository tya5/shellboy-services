"""One disposable Core; deliberately withhold a committed append's reply."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

from run_core import await_line, fixture_pipe, running_owner


def supervise(root, argv):
    with (root / "handler.stderr").open("wb") as stderr:
        code = subprocess.call(argv, stderr=stderr)
    # Keep the outer Core-managed process alive until child cleanup has been checked.
    with (root / "handler-exit").open("wb", buffering=0) as notice:
        notice.write(f"{code}\n".encode())
    with (root / "release-outer").open("rb", buffering=0) as release:
        release.read(1)
    return code


def assert_gone(pid_path):
    try:
        os.kill(int(pid_path.read_text()), 0)
    except ProcessLookupError:
        return
    raise AssertionError(f"fixture process still exists: {pid_path.name}")


def test(core, handler, root):
    fixture = Path(__file__).resolve().parent
    relay = fixture / "stalled_relay.py"
    scenario = root / "agent.json"
    scenario.write_text(json.dumps({"matchPromptParagraph": True,
                                    "prompts": {"stall": [{"thread_identity": True}, {"quiet": True}]}}))
    agent = [sys.executable, "-c",
             "import os,runpy,sys; from pathlib import Path; "
             "Path(sys.argv[1]).write_text(str(os.getpid())); "
             "os.environ['SHELLBOY_FAKE_ACP_SCRIPT']=sys.argv[2]; "
             "runpy.run_path(sys.argv[3],run_name='__main__')",
             str(root / "agent-pid"), str(scenario), str(fixture / "fake_agent.py")]
    argv = [sys.executable, "-B", __file__, "supervise", str(root), str(handler), "--shellboy", str(relay), "--", *agent]
    config = root / "config.toml"
    config.write_text("default_connection='fixture'\n[connections.fixture]\nkind='agent'\n"
                      f"handler.command={json.dumps(argv)}\n")
    env = dict(PATH=os.pathsep.join((str(Path(sys.executable).parent), os.defpath)),
               HOME=str(root), TMPDIR=str(root), SHELLBOY_FIXTURE_CORE=str(core),
               SHELLBOY_FIXTURE_ROOT=str(root))
    base = [str(core), "--data-dir", str(root / "data")]

    def call(*args):
        result = subprocess.run([*base, *args], env=env, cwd=root, text=True,
                                capture_output=True, timeout=10, check=True)
        return json.loads(result.stdout)["result"]

    os.mkfifo(root / "append-ready")
    try:
        with fixture_pipe(root / "handler-exit") as exited, fixture_pipe(root / "release-outer") as release:
            with running_owner(root, base, config, env) as (owner, instance):
                thread = call("thread", "create")["thread_id"]
                call("message", "send", "--thread", thread, "--text", "stall")
                assert int(await_line(exited)) != 0
                assert (root / "pull-fault").is_file()
                assert_gone(root / "agent-pid")
                assert_gone(root / "relay-pid")
                assert len((root / "appends").read_text().splitlines()) == 1
                assert owner.poll() is None
                assert call("status")["instance_id"] == instance
                release.write(b"1")
                call("shutdown")
                assert owner.wait(timeout=10) == 0
    finally:
        if sys.exc_info()[0] and (root / "handler.stderr").exists():
            print((root / "handler.stderr").read_text(), file=sys.stderr)


if __name__ == "__main__":
    if sys.argv[1] == "supervise":
        sys.exit(supervise(Path(sys.argv[2]), sys.argv[3:]))
    with tempfile.TemporaryDirectory(prefix="shellboy-acp-stalled-", dir="/tmp") as tmp:
        test(Path(sys.argv[1]).resolve(), Path(sys.argv[2]).resolve(), Path(tmp))
    print("1 disposable Core stalled-exchange test passed")
