"""Capture the native offline fixture in an isolated X server. Requires xdotool and ImageMagick."""
from __future__ import annotations
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
import tempfile
import time

def run(*args):
    return subprocess.check_output(args, text=True, timeout=20).strip()

def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("binary", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("--full", action="store_true")
    args = parser.parse_args()
    binary = args.binary.resolve(strict=True)
    out = args.output.resolve()
    out.mkdir(parents=True,exist_ok=True)
    if not os.getenv("DISPLAY"):
        raise SystemExit("Run inside a dedicated xvfb-run session")
    files = {}
    with tempfile.TemporaryDirectory() as isolated:
        env = dict(os.environ, HOME=isolated, XDG_DATA_HOME=isolated,
                   XDG_CONFIG_HOME=isolated, XDG_CACHE_HOME=isolated)
        env.pop("WAYLAND_DISPLAY",None)
        proc = subprocess.Popen([binary,"--lab"],env=env,stdout=subprocess.DEVNULL)
        try:
            window = run("xdotool","search","--sync","--onlyvisible","--pid",str(proc.pid),
                         "--name","Oblique").splitlines()[0]
            run("xdotool","windowfocus",window)
            time.sleep(0.9)
            def key(name):
                run("xdotool","key","--clearmodifiers",name)
                time.sleep(0.35)
            def capture(name):
                if proc.poll() is not None:
                    raise RuntimeError("Native application closed unexpectedly")
                path=out/(name+".png")
                run("import","-silent","-window",window,"-strip",str(path))
                dimensions=run("identify","-format","%wx%h",str(path))
                pixels=run("convert",str(path),"-depth","8","-format","%#","info:")
                if len(set(path.read_bytes()))<160 or len(path.read_bytes())<4000:
                    raise RuntimeError("Blank or unreadable frame")
                files[name]={"size":dimensions,"pixel_digest":pixels}
            sizes=[(1340,820)]
            if args.full: sizes += [(490,700),(1280,720),(1440,900),(1920,1080),(1340,1240)]
            for width,height in sizes:
                run("xdotool","windowsize",window,str(width),str(height))
                for theme,shade in [("F5","dark"),("F6","light")]:
                    key(theme)
                    for i,name in enumerate(["glass","md3e","base","telegram"],1):
                        key(f"F{i}")
                        capture(f"{width}x{height}-{shade}-{name}")
            key("F2")
            key("F8")
            capture("split")
            if len({f["pixel_digest"] for f in files.values()})!=len(files):
                raise RuntimeError("Duplicate capture across distinct cases")
            (out/"frames.json").write_text(json.dumps(files,indent=2)+"\n")
            print(f"{len(files)} native captures from {hashlib.sha256(binary.read_bytes()).hexdigest()}")
        finally:
            if proc.poll() is None:
                proc.terminate()
                proc.wait(timeout=15)

if __name__=="__main__":
    main()
