"""Synthetic side channel for testing ordinary CLI calls from an ACP peer."""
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

    def serve():
        with socket.socket(socket.AF_UNIX) as channel:
            channel.connect(str(root / "origin.sock"))
            with channel.makefile("rwb", buffering=0) as stream:
                for line in stream:
                    message = json.loads(line)
                    reply = subprocess.run([core, "message", "reply", "--message", message,
                                            "--text", "native peer reply"], capture_output=True, timeout=10)
                    stream.write(reply.stdout)

    threading.Thread(target=serve, daemon=True).start()
