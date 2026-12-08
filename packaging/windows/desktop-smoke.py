"""Launch the unpacked portable desktop and ask its real UI for rendered controls."""
import json
import os
import pathlib
import secrets
import socket
import subprocess
import sys
import tempfile
import time


def request(port, token, method):
    with socket.create_connection(("127.0.0.1", port), timeout=3) as conn:
        conn.sendall(json.dumps({"id": 1, "token": token, "method": method}).encode() + b"\n")
        with conn.makefile("rb") as messages:
            reply = messages.readline(4 * 1024 * 1024)
        if not reply:
            raise ConnectionError("the desktop closed its control connection")
        result = json.loads(reply)
        if not result.get("ok"):
            raise RuntimeError(result.get("error", "control request failed"))
        return result.get("result")


def test(app):
    subprocess.run([str(app / "filmcraft-cli.exe"), "--version"], cwd=app, check=True, timeout=15)
    with tempfile.TemporaryDirectory(prefix="filmcraft desktop smoke ") as data:
        with socket.socket() as reserve:
            reserve.bind(("127.0.0.1", 0))
            port = reserve.getsockname()[1]
        token = secrets.token_hex(32)
        env = dict(os.environ, FILMCRAFT_CONTROL_TOKEN=token)
        args = ["--empty", "--no-recover", "--graphics", "software", "--data-dir", data,
                "--control", str(port), "--control-input-only"]
        launch = subprocess.Popen([str(app / "filmcraft.exe"), *args], cwd=app, env=env)
        try:
            deadline = time.monotonic() + 90
            problem = "desktop did not draw any controls"
            while time.monotonic() < deadline:
                if launch.poll() is not None:
                    raise RuntimeError(f"packaged desktop exited before showing the editor ({launch.returncode})")
                try:
                    inspect = request(port, token, "ui.inspect")
                    elements = request(port, token, "ui.elements")
                    if not isinstance(inspect, dict) or not (inspect.get("control") or {}).get("listening"):
                        raise RuntimeError("desktop UI did not report its active control session")
                    if not isinstance(elements, list) or not any(
                            isinstance(el, dict) and str(el.get("id", "")).startswith("panel.")
                            for el in elements):
                        raise RuntimeError("desktop UI has not drawn a docked editing panel")
                except (OSError, RuntimeError, ValueError) as exc:
                    problem = str(exc)
                    time.sleep(0.35)
                    continue
                print("Unpacked Windows desktop launched and displayed editing panels")
                request(port, token, "app.quit")
                if launch.wait(timeout=15) != 0:
                    raise RuntimeError(f"packaged desktop exited with {launch.returncode}")
                return
            raise RuntimeError(f"packaged desktop not ready: {problem}")
        finally:
            if launch.poll() is None:
                launch.kill()
                launch.wait(timeout=10)


if __name__ == "__main__":
    test(pathlib.Path(sys.argv[1]).resolve(strict=True))
