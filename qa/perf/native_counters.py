# SPDX-License-Identifier: GPL-3.0-or-later
"""Read-only counters for the launched native lab tree. No arbitrary-PID CLI."""

from collections import defaultdict
import ctypes as C
from dataclasses import dataclass
import os
import sys
from time import process_time_ns

U32, U64, PTR = C.c_uint32, C.c_uint64, C.c_void_p
WINDOWS = "x86_64-pc-windows-msvc"
MAC = "aarch64-apple-darwin"


@dataclass(frozen=True)
class Reading:
    born: int
    cpu_ns: int
    memory: dict[str, int]


def tree(root, read, children):
    """Keep identity counters private. Report sums for the tree and helpers."""
    times, totals = {}, defaultdict(int)
    pending = [(root, 0)]
    seen = set()
    while pending:
        pid, parent_born = pending.pop()
        if pid <= 0 or pid in seen:
            raise ValueError("Ambiguous process tree")
        seen.add(pid)
        item = read(pid)
        # A reused parent PID can leave older children in a Windows snapshot.
        if not item.born or item.born < parent_born or item.cpu_ns < 0:
            raise ValueError("Invalid process identity")
        if pid == root and not any(item.memory.values()):
            raise ValueError("Empty lab counters")
        times[pid, item.born] = item.cpu_ns
        for key, value in item.memory.items():
            totals["tree_" + key] += value
            totals["helpers_" + key] += value if pid != root else 0
        pending.extend((child, item.born) for child in children(pid))
    return times, dict(totals, processes=len(times))


class Rusage(C.Structure):
    # Darwin sys/resource.h, rusage_info_v0. Opaque UUID bytes are never read.
    _fields_ = [("_unused", C.c_ubyte * 16)] + [(key, U64) for key in (
        "user", "system", "idle_wakeups", "interrupt_wakeups", "pageins",
        "wired", "resident", "footprint", "born", "exited")]


class Mac:
    target = MAC

    def __init__(self):
        self.os_build = [int(n) for n in os.uname().release.split(".")]
        lib = C.CDLL("/usr/lib/libproc.dylib", use_errno=True)
        self.usage = lib.proc_pid_rusage
        self.usage.argtypes = [C.c_int, C.c_int, C.POINTER(Rusage)]
        self.list_children = lib.proc_listchildpids
        self.list_children.argtypes = [C.c_int, PTR, C.c_int]
        # Verify the timebase on this OS using only the collector itself. ARM
        # Mach ticks can differ substantially from nanoseconds.
        timebase = (U32 * 2)()
        system = C.CDLL("/usr/lib/libSystem.B.dylib")
        self.m5_family = m5_family(system.sysctlbyname)
        get_base = system.mach_timebase_info
        get_base.argtypes = [C.POINTER(U32)]
        if get_base(timebase) or not all(timebase):
            raise OSError("Mach timebase unavailable")
        self.numer, self.denom = timebase
        start = process_time_ns()
        before = self.raw(os.getpid())
        while process_time_ns() - start < 100_000_000:
            pass
        after = self.raw(os.getpid())
        elapsed = process_time_ns() - start
        ticks = after.user + after.system - before.user - before.system
        self.numer, self.denom = cpu_units(ticks, elapsed, self.numer, self.denom)

    def raw(self, pid):
        info = Rusage()
        if self.usage(pid, 0, C.byref(info)) or info.exited:
            raise OSError("No live resource counters")
        return info

    def read(self, pid):
        info = self.raw(pid)
        return Reading(info.born, (info.user + info.system) * self.numer // self.denom,
                       dict(footprint_bytes=info.footprint, rss_bytes=info.resident))

    def children(self, pid):
        # proc_listchildpids returns the number of pid_t entries.
        buf = (C.c_int * 4096)()
        C.set_errno(0)
        count = self.list_children(pid, buf, C.sizeof(buf))
        if not 0 <= count < len(buf) or (not count and C.get_errno()):
            raise OSError("Incomplete child list")
        return buf[:count]

    def snapshot(self, pid):
        return tree(pid, self.read, self.children)


def m5_family(sysctl):
    """Only return a coarse family match. Never report the raw CPU string."""
    sysctl.argtypes = [C.c_char_p, PTR, PTR, PTR, C.c_size_t]
    buf = C.create_string_buffer(128)
    size = C.c_size_t(C.sizeof(buf))
    if sysctl(b"machdep.cpu.brand_string", buf, C.byref(size), None, 0):
        return None
    return buf.value in (b"Apple M5", b"Apple M5 Pro", b"Apple M5 Max", b"Apple M5 Ultra")


def cpu_units(ticks, elapsed_ns, numer, denom):
    """Only accept a documented scale, never fit a multiplier to the data."""
    def error(scale):
        return abs(ticks * scale[0] / (scale[1] * elapsed_ns) - 1)
    closest = min(((numer, denom), (1, 1)), key=error)
    if error(closest) > 0.1:
        raise ValueError("CPU clock verification failed")
    return closest


class Entry(C.Structure):
    # Win64 PROCESSENTRY32W. Do not decode the executable name.
    _fields_ = [("size", U32), ("usage", U32), ("pid", U32), ("heap", U64),
                ("module", U32), ("threads", U32), ("parent", U32),
                ("priority", C.c_int32), ("flags", U32), ("_unused", C.c_uint16 * 260)]


class Memory(C.Structure):
    # Win64 PROCESS_MEMORY_COUNTERS_EX
    _fields_ = [("size", U32), ("faults", U32), ("peak_ws", U64), ("ws", U64),
                ("quotas", U64 * 4), ("pagefile", U64), ("peak_pagefile", U64),
                ("private", U64)]


class Windows:
    target = WINDOWS
    numer, denom = 100, 1

    def __init__(self):
        self.os_build = list(sys.getwindowsversion()[:3])
        dll = C.WinDLL("kernel32.dll", use_last_error=True)

        def bind(name, result, *args):
            fn = getattr(dll, name)
            fn.restype, fn.argtypes = result, args
            return fn

        bool32 = C.c_int
        machine, native = C.c_uint16(), C.c_uint16()
        check = bind("IsWow64Process2", bool32, PTR, PTR, PTR)
        if (not check(bind("GetCurrentProcess", PTR)(), C.byref(machine), C.byref(native))
                or machine.value or native.value != 0x8664):
            raise OSError("Requires native Windows x64")
        self.capture = bind("CreateToolhelp32Snapshot", PTR, U32, U32)
        self.first = bind("Process32FirstW", bool32, PTR, C.POINTER(Entry))
        self.next = bind("Process32NextW", bool32, PTR, C.POINTER(Entry))
        self.open = bind("OpenProcess", PTR, U32, bool32, U32)
        self.times = bind("GetProcessTimes", bool32, PTR, PTR, PTR, PTR, PTR)
        self.exit_code = bind("GetExitCodeProcess", bool32, PTR, PTR)
        self.memory = bind("K32GetProcessMemoryInfo", bool32, PTR, C.POINTER(Memory), U32)
        self.close = bind("CloseHandle", bool32, PTR)

    def read(self, pid):
        # PROCESS_QUERY_LIMITED_INFORMATION, no debug privileges or VM reads.
        handle = self.open(0x1000, False, pid)
        if not handle:
            raise OSError("Process query denied")
        try:
            born, exited, system, user = U64(), U64(), U64(), U64()
            mem, state = Memory(C.sizeof(Memory)), U32()
            if (not self.memory(handle, C.byref(mem), mem.size)
                    or not self.times(handle, C.byref(born), C.byref(exited),
                                      C.byref(system), C.byref(user))
                    or not self.exit_code(handle, C.byref(state)) or state.value != 259):
                raise OSError("No live resource counters")
            return Reading(born.value, (system.value + user.value) * self.numer,
                           dict(private_bytes=mem.private, working_set_bytes=mem.ws))
        finally:
            self.close(handle)

    def snapshot(self, pid):
        handle = self.capture(2, 0)  # TH32CS_SNAPPROCESS
        if handle in (None, PTR(-1).value):
            raise OSError("No process snapshot")
        children = defaultdict(list)
        try:
            entry = Entry(C.sizeof(Entry))
            if not self.first(handle, C.byref(entry)):
                raise OSError("Empty process snapshot")
            while True:
                children[entry.parent].append(entry.pid)
                if not self.next(handle, C.byref(entry)):
                    if C.get_last_error() != 18:  # ERROR_NO_MORE_FILES
                        raise OSError("Incomplete process snapshot")
                    break
        finally:
            self.close(handle)
        return tree(pid, self.read, children.__getitem__)


def counters():
    if C.sizeof(PTR) == 8:
        if sys.platform == "darwin" and os.uname().machine == "arm64":
            return Mac()
        if sys.platform == "win32":
            return Windows()
    raise OSError("Native macOS arm64 or Windows x64 Python required")
