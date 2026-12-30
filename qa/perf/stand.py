"""Isolated Xvfb driver for the fixed offline test adapter. No desktop fallback."""
from contextlib import contextmanager
from hashlib import sha256
import os
from pathlib import Path
from select import select
import signal
import struct
import subprocess
from tempfile import TemporaryDirectory
from time import monotonic, sleep

from PIL import ImageGrab

WIDTH, HEIGHT = 1340, 820
LAB = "Синтетический стенд"
HISTORY = (455, 110, 995, 675)
HEADING = (485, 34, 890, 85)
ROW_ONE = (174, 118)
ROW_TWO = (174, 188)
NULL = subprocess.DEVNULL


def environment(home, cache):
    """Deliberately omit proxy, token, session bus and host profile variables."""
    dirs = {
        "HOME": home, "XDG_CONFIG_HOME": home / "config", "XDG_DATA_HOME": home / "data",
        "XDG_RUNTIME_DIR": home / "run", "XDG_STATE_HOME": home / "state",
        "XDG_CACHE_HOME": cache, "TMPDIR": home / "tmp",
    }
    for folder in dirs.values():
        folder.mkdir(mode=0o700, exist_ok=True)
    return {
        **{key: str(path) for key, path in dirs.items()},
        **{key: os.environ[key] for key in ("PATH", "LD_LIBRARY_PATH") if key in os.environ},
        "DBUS_SESSION_BUS_ADDRESS": "unix:path=" + str(home / "no-bus"),
        "LANG": "C.UTF-8", "LC_ALL": "C.UTF-8", "TZ": "UTC",
    }


def stop(process):
    """Only signal a new session started by this runner."""
    if process.poll() is not None:
        return
    try:
        os.killpg(process.pid, signal.SIGTERM)
        process.wait(timeout=4)
    except subprocess.TimeoutExpired:
        os.killpg(process.pid, signal.SIGKILL)
        process.wait(timeout=4)
        raise


@contextmanager
def server(root):
    # Xauthority FamilyWild with no display number lets -displayfd choose a
    # free number atomically. This file lives only in a private temporary dir.
    auth = root / "authority"
    with auth.open("xb") as f:
        f.write(struct.pack(">HHH", 65535, 0, 0))
        for item in (b"MIT-MAGIC-COOKIE-1", os.urandom(16)):
            f.write(struct.pack(">H", len(item)) + item)
    auth.chmod(0o600)
    env = environment(root, root / "cache")
    read, write = os.pipe()
    old_auth = os.environ.get("XAUTHORITY")
    process = None
    try:
        try:
            process = subprocess.Popen(
                ["Xvfb", "-displayfd", str(write), "-screen", "0", "1920x1080x24",
                 "-dpi", "96", "-nolisten", "tcp", "-noreset", "-auth", str(auth)],
                pass_fds=(write,), env=env, cwd=root, start_new_session=True,
                stdin=NULL, stdout=NULL, stderr=NULL,
            )
        finally:
            os.close(write)
        if not select([read], [], [], 15)[0]:
            raise TimeoutError("Xvfb startup timed out")
        number = os.read(read, 32).strip()
        if not number.isdigit() or process.poll() is not None:
            raise RuntimeError("Xvfb startup failed")
        # Pillow reads the authority path from this process. Always provide
        # xdisplay explicitly, which also disables OS screenshot fallbacks.
        os.environ["XAUTHORITY"] = str(auth)
        yield {"DISPLAY": ":" + number.decode("ascii"), "XAUTHORITY": str(auth)}
    finally:
        os.close(read)
        if old_auth is None:
            os.environ.pop("XAUTHORITY", None)
        else:
            os.environ["XAUTHORITY"] = old_auth
        if process is not None:
            stop(process)


@contextmanager
def client(root, cache, display, binary, row):
    with TemporaryDirectory(dir=root) as folder:
        home = Path(folder)
        env = environment(home, cache or home / "cache") | display
        start = monotonic()
        proc = subprocess.Popen(
            [binary, "--lab"], env=env, cwd=home, start_new_session=True,
            stdin=NULL, stdout=NULL, stderr=NULL,
        )
        try:
            yield Window(proc, env, start, row)
            if proc.poll() is not None:
                raise ChildProcessError("Premature exit")
        finally:
            if proc.poll() is not None:
                row["early_exit"] = proc.returncode
            stop(proc)


class Window:
    def __init__(self, proc, env, start, row):
        self.proc = proc
        self.env = env
        self.start = start
        self.row = row
        self.origin = (0, 0)

    def alive(self):
        if self.proc.poll() is not None:
            raise ChildProcessError("Premature exit")

    def xdo(self, *args):
        self.alive()
        return subprocess.check_output(
            ["xdotool", *map(str, args)], env=self.env, timeout=15,
            encoding="utf-8", stderr=NULL, stdin=NULL,
        ).strip()

    def grab(self, region):
        self.alive()
        x, y = self.origin
        l, t, r, b = region
        return ImageGrab.grab(bbox=(x + l, y + t, x + r, y + b),
                              xdisplay=self.env["DISPLAY"])

    def digest(self, region):
        return sha256(self.grab(region).tobytes()).digest()

    def await_frame(self, predicate):
        limit = monotonic() + 10
        while monotonic() < limit:
            if predicate():
                return
            sleep(0.005)
        raise TimeoutError("No matching rendered frame")

    def first_content(self):
        self.row["phase"] = "map"
        limit = monotonic() + 15
        while True:
            try:
                found = self.xdo("search", "--onlyvisible", "--pid", self.proc.pid).splitlines()
                break
            except subprocess.CalledProcessError as error:
                if error.returncode != 1:
                    raise
                if monotonic() > limit:
                    raise TimeoutError("Awaiting lab window") from None
                sleep(0.01)
        self.row["metrics"]["mapped_ms"] = 1000 * (monotonic() - self.start)
        if len(found) != 1 or not found[0].isdigit():
            raise RuntimeError("Ambiguous fixture window")
        self.window = found[0]
        # xdotool regex matching can lose non-ASCII titles. Read UTF-8 directly.
        if LAB not in self.xdo("getwindowname", self.window):
            raise RuntimeError("Wrong fixture window")
        self.row["phase"] = "geometry"
        geometry = dict(line.split("=", 1) for line in
                        self.xdo("getwindowgeometry", "--shell", self.window).splitlines())
        if (int(geometry["WIDTH"]), int(geometry["HEIGHT"])) != (WIDTH, HEIGHT):
            raise RuntimeError("Unmatched viewport")
        self.origin = int(geometry["X"]), int(geometry["Y"])
        self.xdo("windowfocus", self.window)
        self.row["phase"] = "first_content"

        def populated():
            frame = self.grab((0, 0, WIDTH, HEIGHT))
            return all(frame.crop(box).getcolors(32) is None
                       for box in ((80, 90, 370, 575), HEADING, HISTORY))

        self.await_frame(populated)
        self.row["metrics"]["content_ms"] = 1000 * (monotonic() - self.start)

    def click_row(self, row):
        self.xdo("mousemove", "--window", self.window, *row, "click", "--delay", 0, 1)

    def stable_heading(self, exclude=None):
        """Calibration only. A stalled read alone cannot establish stability."""
        previous = None
        count = 0
        since = 0

        def stable():
            nonlocal previous, count, since
            current = self.digest(HEADING)
            now = monotonic()
            if previous != current:
                previous, count, since = current, 1, now
            else:
                count += 1
            return current != exclude and count >= 3 and now - since >= 0.35

        self.await_frame(stable)
        return previous

    def calibrate(self):
        """Learn two reproducible headings in a separate, unmeasured process."""
        self.first_content()
        self.row["phase"] = "calibrate_first"
        first = self.stable_heading()
        self.row["phase"] = "calibrate_second"
        self.click_row(ROW_TWO)
        second = self.stable_heading(exclude=first)
        for row, expected in ((ROW_ONE, first), (ROW_TWO, second), (ROW_ONE, first)):
            self.row["phase"] = "verify_first" if row == ROW_ONE else "verify_second"
            self.click_row(row)
            prior = second if row == ROW_ONE else first
            if self.stable_heading(exclude=prior) != expected:
                raise RuntimeError("Unrepeatable dialog heading")
        return first, second

    def launch(self, headings, settle=False):
        self.first_content()
        if settle:
            sleep(1)
        first, second = headings
        self.row["phase"] = "open_second_chat"
        changed = self.open_chat(ROW_TWO, first, second)
        self.row["metrics"]["interactive_ms"] = 1000 * (monotonic() - self.start)
        self.row["metrics"]["open_chat_ms"] = changed
        self.row["phase"] = "return_first_chat"
        self.row["metrics"]["return_chat_ms"] = self.open_chat(ROW_ONE, second, first)
        self.xdo("mousemove", "--window", self.window, 696, 385)

    def open_chat(self, row, previous, target):
        if previous == target:
            raise RuntimeError("Indistinguishable dialogs")
        # Layout or animation frames are neither the starting state nor a result.
        self.row["heading_check"] = "before_click"
        self.await_frame(lambda: self.digest(HEADING) == previous)
        self.row["heading_check"] = "after_click"
        start = monotonic()
        self.click_row(row)
        self.await_frame(lambda: self.digest(HEADING) == target)
        elapsed = (monotonic() - start) * 1000
        del self.row["heading_check"]
        return elapsed
