"""Check real window creation, pixels and close in a dedicated Xvfb session."""
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "packaging"))
from common import ROOT, digest, require


def main():
    require(os.environ.get("DISPLAY"), "Run in a dedicated xvfb-run session")
    deb, = (ROOT / "dist").glob("*/*.deb")
    with tempfile.TemporaryDirectory() as root:
        home = Path(root)
        subprocess.run(["dpkg-deb", "--extract", deb, home], check=True)
        env = dict(os.environ, HOME=root, XDG_DATA_HOME=root, XDG_CONFIG_HOME=root,
                   XDG_CACHE_HOME=root, LIBGL_ALWAYS_SOFTWARE="1")
        env.pop("WAYLAND_DISPLAY", None)

        def command(*args):
            return subprocess.check_output(args, env=env, text=True, timeout=25).strip()

        wm = subprocess.Popen(["openbox", "--sm-disable"], env=env)
        proc = None
        try:
            for _ in range(100):
                require(wm.poll() is None, "Window manager failed to start")
                if subprocess.run(["wmctrl", "-m"], env=env, stdout=subprocess.DEVNULL,
                                  stderr=subprocess.DEVNULL).returncode == 0:
                    break
                time.sleep(0.1)
            else:
                raise RuntimeError("No window manager")
            proc = subprocess.Popen([home / "usr/bin/oblique"], cwd=home, env=env)
            window = command("xdotool", "search", "--all", "--sync", "--onlyvisible", "--pid",
                             str(proc.pid), "--name", "^Oblique").splitlines()[0]
            frame = home / "first-run.png"
            for _ in range(15):
                time.sleep(0.3)
                require(proc.poll() is None, "Oblique exited early")
                command("import", "-silent", "-window", window, "-strip", str(frame))
                colors = int(command("identify", "-format", "%k", str(frame)))
                if colors > 32:
                    break
            require(colors > 32, "Blank or incomplete window")
            print(f"X11 first-run frame SHA-256 {digest(frame)}, {colors} colors")
            command("wmctrl", "-ic", hex(int(window)))
            require(proc.wait(timeout=20) == 0, "Unexpected shutdown status")
        finally:
            for child in (proc, wm):
                if child and child.poll() is None:
                    child.terminate()
                    child.wait(timeout=10)


if __name__ == "__main__":
    main()
