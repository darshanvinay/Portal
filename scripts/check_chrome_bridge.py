"""Starts Portal, then connects to it the way Chrome does.

Usage: python scripts/check_chrome_bridge.py <path to the Portal program>
"""

import json
import os
import subprocess
import sys
import threading
import time

ORIGIN = "chrome-extension://kghdmcmdlamelhhakckobjmalmlpkama/"


def ask(command):
    """Returns the first message from the app, or None if there isn't one."""
    bridge = subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE)
    # Stops the reads below from waiting forever.
    timer = threading.Timer(10, bridge.kill)
    timer.start()
    try:
        header = bridge.stdout.read(4)
        if len(header) < 4:
            return None
        return json.loads(bridge.stdout.read(int.from_bytes(header, sys.byteorder)))
    finally:
        timer.cancel()
        bridge.stdin.close()
        bridge.kill()


program = os.path.abspath(sys.argv[1])
app = subprocess.Popen([program])
try:
    ways = {"directly": [program, ORIGIN]}
    if os.name == "nt":
        # Chrome can also start the bridge through cmd.exe.
        ways["through cmd"] = f'cmd /d /s /c ""{program}" {ORIGIN}"'
    for name, command in ways.items():
        deadline = time.time() + 60
        while (message := ask(command)) is None:
            if app.poll() is not None:
                sys.exit(f"Portal stopped with code {app.returncode}")
            if time.time() > deadline:
                sys.exit(f"no answer when started {name}")
            time.sleep(1)
        print(f"started {name}: {message}")
        assert message["type"] == "devices"
finally:
    app.kill()
