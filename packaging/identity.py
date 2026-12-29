"""Shared metadata and raster versions of the desktop crate's original window icon."""
from dataclasses import dataclass
from functools import lru_cache
import math
import re
import struct
import zlib

APP_ID = "io.github.folzy1092.Oblique"
REPOSITORY = "https://github.com/folzy1092/Oblique"
TARGETS = {
    "windows-x64": "x86_64-pc-windows-msvc",
    "macos-intel": "x86_64-apple-darwin",
    "macos-arm64": "aarch64-apple-darwin",
    "linux-x64": "x86_64-unknown-linux-gnu",
}


@dataclass(frozen=True)
class Build:
    version: str
    platform: str
    commit: str
    epoch: int

    def __post_init__(self):
        if self.platform not in TARGETS or not re.fullmatch("[0-9a-f]{40}", self.commit):
            raise ValueError("Unknown platform or Git commit")
        if not re.fullmatch(r"\d+\.\d+\.\d+-(alpha|beta|rc)\.[1-9]\d*", self.version):
            raise ValueError("Only prerelease builds are supported")
        major, minor, patch = map(int, self.numeric.split("."))
        if max(major, minor) > 255 or patch > 64 or self.revision > 255:
            raise ValueError("Version outside installer range")

    @property
    def target(self):
        return TARGETS[self.platform]

    @property
    def prefix(self):
        return f"Oblique-{self.version}-{self.platform}-{self.commit[:12]}-dev-unsigned"

    @property
    def numeric(self):
        return self.version.split("-")[0]

    @property
    def revision(self):
        return int(self.version.rsplit(".", 1)[1])

    @property
    def msi_version(self):
        major, minor, patch = map(int, self.numeric.split("."))
        stage = self.version.split("-")[1].split(".")[0]
        build = patch * 1000 + {"alpha": 0, "beta": 300, "rc": 600}[stage] + self.revision
        return f"{major}.{minor}.{build}"

    @property
    def deb_version(self):
        return f"{self.version.replace('-', '~')}+git{self.epoch}.{self.commit[:12]}-1"


def pixel(x, y):
    u, v = x - 63.5, y - 63.5
    if math.hypot(max(0, abs(u) - 32), max(0, abs(v) - 32)) > 27:
        return 0, 0, 0, 0
    if 20 <= math.hypot(u + 0.36 * v, v) < 34 or (abs(u + 0.36 * v) < 5 and abs(v) < 42):
        return 255, 246, 249, 255
    return 120 + int(x / 5), 73 + int(y / 4), 104 + int(x / 3), 255


@lru_cache(maxsize=20)
def png(size):
    def chunk(tag, data):
        return struct.pack(">I", len(data)) + tag + data + struct.pack(">I", zlib.crc32(tag + data))

    # Evaluate the same geometry at each resolution. No external image converters.
    samples = [(i + 0.5) * 128 / size - 0.5 for i in range(size)]
    rows = bytearray()
    for y in samples:
        rows.append(0)
        for x in samples:
            rows.extend(pixel(x, y))
    header = struct.pack(">IIBBBBB", size, size, 8, 6, 0, 0, 0)
    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header)
            + chunk(b"IDAT", zlib.compress(rows, 9)) + chunk(b"IEND", b""))


def ico():
    sizes = (16, 24, 32, 48, 64, 128, 256)
    index = bytearray(struct.pack("<HHH", 0, 1, len(sizes)))
    payload = bytearray()
    for size in sizes:
        frame = png(size)
        index.extend(struct.pack("<BBBBHHII", size % 256, size % 256, 0, 0, 1, 32,
                                 len(frame), 6 + 16 * len(sizes) + len(payload)))
        payload.extend(frame)
    return index + payload
