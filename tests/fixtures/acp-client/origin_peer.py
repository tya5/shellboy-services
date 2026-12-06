"""Synthetic side channel for testing ordinary CLI calls from an idle ACP peer."""
import json
import os
from pathlib import Path
import socket
import subprocess
import threading


def start(root, core):
    root = Path(root)
    marker = root / "origin-probe"
    if not marker.exists() or os.environ.get("SHELLBOY_THREAD_ID") != marker.read_text():
        return
    marker.unlink()  # Only the original process participates; not its replacement.

    def serve():
        with socket.socket(socket.AF_UNIX) as channel:
            channel.connect(str(root / "origin.sock"))
            with channel.makefile("rwb", buffering=0) as stream:
                # Retain the synthetic launch environment in harness memory only.
                env = {key: value for key, value in os.environ.items() if key.startswith("SHELLBOY_")}
                stream.write(json.dumps(env).encode() + b"\n")
                for line in stream:
                    message = json.loads(line)
                    if message is None:
                        os._exit(0)
                    reply = subprocess.run([core, "message", "reply", "--message", message,
                                            "--text", "native peer reply"], capture_output=True, timeout=10)
                    stream.write(reply.stdout)

    threading.Thread(target=serve, daemon=True).start()
