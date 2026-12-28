"""Run on a logged-in Mac. Opens two windows in sequence on an isolated socket."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import time


def smoke(app: Path, home: Path) -> None:
    env = {k: v for k, v in os.environ.items() if not k.startswith("AIBTERM_")}
    env.update(AIBTERM_HOME=str(home), SHELL="/bin/sh")

    def cli(*args: str) -> str:
        return subprocess.check_output(
            ["aibterm", *args], env=env, text=True, timeout=10, stderr=subprocess.PIPE
        )

    previous = None
    try:
        for _ in range(2):
            gui = subprocess.Popen([app / "Contents/MacOS/aibterm-gui"], env=env, cwd="/")
            try:
                deadline = time.monotonic() + 20
                while time.monotonic() < deadline:
                    if gui.poll() is not None:
                        raise RuntimeError(f"GUI exited during startup ({gui.returncode})")
                    if (home / "aibtermd.sock").exists():
                        try:
                            health = json.loads(cli("health", "--json"))
                            sessions = json.loads(cli("session", "list"))["sessions"]
                        except subprocess.CalledProcessError:
                            time.sleep(0.2)
                            continue
                        if health["connections_active"] >= 2 and sessions:
                            break
                    time.sleep(0.2)
                else:
                    raise RuntimeError("No connected GUI and shell after 20 seconds")
                assert health["healthy"] and len(sessions) == 1 and sessions[0]["alive"]
                assert Path(sessions[0]["cwd"]) == Path.home()
                identity = health["pid"], sessions[0]["id"]
                if previous is not None:
                    assert previous == identity, "reopening replaced the daemon or shell"
                previous = identity
            finally:
                if gui.poll() is None:
                    gui.terminate()
                gui.wait(timeout=10)
    finally:
        if (home / "aibtermd.sock").exists():
            cli("daemon", "stop", "-y")


if __name__ == "__main__":
    bundle = Path(__file__).resolve().parents[1] / "target/aibterm.app"
    subprocess.run(["codesign", "--verify", "--deep", "--strict", bundle], check=True)
    with tempfile.TemporaryDirectory(dir="/tmp") as directory:
        smoke(bundle, Path(directory))
    print("PASS macOS bundle startup and reconnect")
