"""Build and deploy the ll1 checkout on native Windows over the existing SSH connection.

Run on Windows with Python 3.10+:
  python deploy_windows.py --host ll1 --source /home/nvidia/ping/system_monitor
      --destination C:\\Users\\hpisj\\webcodex-desktop-test\\vital-deploy
      --ssh "C:\\Program Files\\Git\\usr\\bin\\ssh.exe"

All source edits remain in the source repository. The destination is a disposable
build directory; its source/ directory is replaced on each deployment.
"""

from __future__ import annotations

import argparse
import ctypes
from pathlib import Path
import os
import shlex
import shutil
import subprocess
import sys
import tempfile


def known_folder(identifier: int) -> Path:
    buffer = ctypes.create_unicode_buffer(260)
    result = ctypes.windll.shell32.SHGetFolderPathW(None, identifier, None, 0, buffer)
    if result:
        raise OSError(f"Cannot read Windows folder {identifier}: {result}")
    return Path(buffer.value)


def run(arguments, **kwargs):
    subprocess.run([str(value) for value in arguments], check=True, **kwargs)


def main() -> int:
    parser = argparse.ArgumentParser(description="Deploy the source checkout to the Windows desktop.")
    parser.add_argument("--host", default="ll1")
    parser.add_argument("--source", default="/home/nvidia/ping/system_monitor")
    parser.add_argument("--destination", type=Path, required=True)
    parser.add_argument("--ssh", default="ssh")
    parser.add_argument("--ssh-config", type=Path)
    parser.add_argument("--prepare-only", action="store_true", help="Sync source and install build dependencies.")
    parser.add_argument("--no-launch", action="store_true", help="Install the desktop executable without opening it.")
    args = parser.parse_args()
    if sys.platform != "win32":
        parser.error("Run this command on native Windows.")
    profile = known_folder(0x28)
    for key, value in (("USERPROFILE", profile), ("APPDATA", profile / "AppData/Roaming"),
                       ("LOCALAPPDATA", profile / "AppData/Local")):
        os.environ.setdefault(key, str(value))
    destination = args.destination.resolve()
    source = destination / "source"
    python = destination / ".venv-windows/Scripts/python.exe"
    destination.mkdir(parents=True, exist_ok=True)
    ssh = [args.ssh, "-o", "BatchMode=yes", "-o", "ConnectTimeout=15"]
    if args.ssh_config:
        ssh += ["-F", str(args.ssh_config)]
    remote = shlex.quote(args.source)
    print(f"Syncing {args.host}:{args.source}", flush=True)
    with tempfile.TemporaryFile() as archive:
        command = f"cd -- {remote} && git ls-files -z --cached --others --exclude-standard | tar --dereference --null -T - -cf -"
        run([*ssh, args.host, command], stdout=archive)
        archive.seek(0)
        if source.exists():
            shutil.rmtree(source)
        source.mkdir()
        run(["tar", "-xf", "-", "-C", source], stdin=archive)
    if not python.exists():
        run([sys.executable, "-m", "venv", python.parent.parent])
    run([python, "-m", "pip", "--disable-pip-version-check", "install", "-e", source, "pyinstaller>=6,<7"])
    if args.prepare_only:
        print(f"Prepared {source}\nPython: {python}", flush=True)
        return 0
    run([python, "-m", "unittest", "discover", "-s", "tests", "-v"], cwd=source)
    run(["powershell.exe", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File",
         source / "scripts/build_windows.ps1", "-Python", python], cwd=source)
    executable = source / "dist/vital.exe"
    run([executable, "--version"])
    desktop = known_folder(0x10) / "vital.exe"
    stop = """import os,psutil,sys
target=os.path.normcase(os.path.abspath(sys.argv[1]))
processes={}
for p in psutil.process_iter(['exe','cmdline']):
    try:
        if p.info['exe'] and os.path.normcase(os.path.abspath(p.info['exe']))==target:
            processes[p.pid]=p
            for child in p.children(recursive=True):
                if child.name().casefold()=='ssh.exe':
                    processes[child.pid]=child
    except psutil.Error:
        pass
for p in reversed(list(processes.values())):
    try:
        p.terminate()
    except psutil.NoSuchProcess:
        pass
psutil.wait_procs(list(processes.values()),timeout=5)
"""
    run([python, "-c", stop, desktop])
    shutil.copy2(executable, desktop)
    with executable.open("rb") as stream:
        run([*ssh, args.host, f"mkdir -p {remote}/dist && cat > {remote}/dist/vital.exe"], stdin=stream)
    print(f"Installed {desktop}", flush=True)
    if not args.no_launch:
        terminal = shutil.which("wt.exe")
        if terminal:
            # Start inside Terminal directly; automatic console handoff can fail from automation.
            run([terminal, "-w", "new", "new-tab", "--title", "Vital",
                 "--startingDirectory", desktop.parent, desktop])
        else:
            subprocess.Popen([str(desktop)], cwd=desktop.parent, creationflags=subprocess.CREATE_NEW_CONSOLE)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
