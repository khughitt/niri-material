# tests/capture/test_niri_stop_lib.py
"""niri-stop-lib.sh: clean IPC quit with bounded TERM/KILL fallback and
PID-matched dead X11 lock/socket cleanup, plus harness integration checks."""

import os
import re
import signal
import socket
import subprocess
import tempfile
import time
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SCRIPTS = ROOT / 'scripts/capture'
LIB = SCRIPTS / 'niri-stop-lib.sh'


class NiriStopLibTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.dir = Path(temporary.name)
        self.tmp = self.dir / 'tmp'
        (self.tmp / '.X11-unix').mkdir(parents=True)
        self.env = dict(PATH=os.environ['PATH'], HOME=str(self.dir), TMP_SEAM=str(self.tmp))

    def bash(self, body, **env):
        script = f'set -eu\n. "{LIB}"\n{body}\n'
        return subprocess.run(['bash', '-c', script], env=dict(self.env, **env),
                              capture_output=True, text=True, timeout=30)

    def make_dead_pid(self):
        proc = subprocess.Popen(['/bin/true'])
        proc.wait()
        return proc.pid

    def test_cleanup_removes_only_dead_target_pid_lock_and_socket(self):
        dead = self.make_dead_pid()
        other_dead = self.make_dead_pid()
        live = os.getpid()

        target_lock = self.tmp / '.X7-lock'
        target_sock = self.tmp / '.X11-unix/X7'
        other_dead_lock = self.tmp / '.X8-lock'
        other_dead_sock = self.tmp / '.X11-unix/X8'
        live_lock = self.tmp / '.X9-lock'
        live_sock = self.tmp / '.X11-unix/X9'

        target_lock.write_text(f'{dead:>10}\n')
        target_sock.write_text('')
        other_dead_lock.write_text(f'{other_dead:>10}\n')
        other_dead_sock.write_text('')
        live_lock.write_text(f'{live:>10}\n')
        live_sock.write_text('')

        res = self.bash(f'cleanup_niri_x11_lock {dead} "$TMP_SEAM"')
        self.assertEqual(res.returncode, 0, res.stderr)
        self.assertFalse(target_lock.exists(), 'dead target lock must be removed')
        self.assertFalse(target_sock.exists(), 'dead target socket must be removed')
        self.assertTrue(other_dead_lock.exists(), 'other PID lock must stay untouched')
        self.assertTrue(other_dead_sock.exists(), 'other PID socket must stay untouched')
        self.assertTrue(live_lock.exists(), 'live PID lock must stay untouched')
        self.assertTrue(live_sock.exists(), 'live PID socket must stay untouched')

    def test_cleanup_never_removes_lock_for_live_pid(self):
        live = os.getpid()
        lock = self.tmp / '.X3-lock'
        sock = self.tmp / '.X11-unix/X3'
        lock.write_text(f'{live:>10}\n')
        sock.write_text('')

        res = self.bash(f'cleanup_niri_x11_lock {live} "$TMP_SEAM"')
        self.assertEqual(res.returncode, 0, res.stderr)
        self.assertTrue(lock.exists(), 'lock for live PID must never be removed')
        self.assertTrue(sock.exists(), 'socket for live PID must never be removed')

    def test_cleanup_never_follows_symlink_lock(self):
        dead = self.make_dead_pid()
        victim = self.tmp / 'victim'
        victim.write_text(f'{dead:>10}\n')
        link = self.tmp / '.X4-lock'
        os.symlink(victim, link)

        res = self.bash(f'cleanup_niri_x11_lock {dead} "$TMP_SEAM"')
        self.assertEqual(res.returncode, 0, res.stderr)
        self.assertTrue(link.is_symlink(), 'symlink lock must not be unlinked')
        self.assertTrue(victim.exists(), 'symlink target must not be touched')

    def test_stop_niri_instance_prefers_ipc_quit(self):
        events = self.dir / 'events'
        sock_path = self.dir / 'niri.stub.sock'
        srv = socket.socket(socket.AF_UNIX)
        srv.bind(str(sock_path))
        self.addCleanup(srv.close)

        child_script = self.dir / 'fake-niri.py'
        ready = self.dir / 'ready'
        child_script.write_text(
            'import os, pathlib, signal, sys, time\n'
            'def on_usr1(*_):\n'
            '    with open(sys.argv[1], "a") as f: f.write("clean-quit\\n")\n'
            '    sys.exit(0)\n'
            'def on_term(*_):\n'
            '    with open(sys.argv[1], "a") as f: f.write("sigterm\\n")\n'
            '    sys.exit(0)\n'
            'signal.signal(signal.SIGUSR1, on_usr1)\n'
            'signal.signal(signal.SIGTERM, on_term)\n'
            'pathlib.Path(sys.argv[2]).touch()\n'
            'while True: time.sleep(1)\n'
        )
        ipc_bin = self.dir / 'fake-niri-msg'
        ipc_bin.write_text(
            '#!/bin/sh\n'
            'echo "ipc:$*" >> "$EVENTS"\n'
            'kill -USR1 "$TARGET_PID"\n'
        )
        ipc_bin.chmod(0o755)

        res = self.bash(
            f'python3 "{child_script}" "{events}" "{ready}" &\n'
            'pid=$!\n'
            f'for _ in $(seq 50); do [ -e "{ready}" ] && break; sleep 0.05; done\n'
            'export TARGET_PID=$pid\n'
            f'stop_niri_instance "$pid" "{ipc_bin}" "{sock_path}" "$TMP_SEAM"\n',
            EVENTS=str(events),
        )
        self.assertEqual(res.returncode, 0, res.stderr)
        lines = events.read_text().splitlines()
        self.assertEqual(lines, ['ipc:msg action quit --skip-confirmation', 'clean-quit'])

    def test_stop_niri_instance_escalates_to_kill_and_cleans_leaked_x11_lock(self):
        # Child ignores SIGTERM and leaves a lock/socket behind when SIGKILLed.
        child_script = self.dir / 'stubborn-niri.py'
        child_script.write_text(
            'import os, pathlib, signal, sys, time\n'
            'tmp = pathlib.Path(sys.argv[1])\n'
            'signal.signal(signal.SIGTERM, signal.SIG_IGN)\n'
            '(tmp / ".X12-lock").write_text(f"{os.getpid():>10}\\n")\n'
            '(tmp / ".X11-unix/X12").write_text("")\n'
            'pathlib.Path(sys.argv[2]).touch()\n'
            'while True: time.sleep(1)\n'
        )
        ready = self.dir / 'ready'
        res = self.bash(
            f'python3 "{child_script}" "$TMP_SEAM" "{ready}" &\n'
            'pid=$!\n'
            f'for _ in $(seq 50); do [ -e "{ready}" ] && break; sleep 0.05; done\n'
            'NIRI_STOP_QUIT_POLLS=1 NIRI_STOP_TERM_POLLS=2 stop_niri_instance "$pid" "" "" "$TMP_SEAM"\n'
            'kill -0 "$pid" 2>/dev/null && echo alive || echo dead\n',
        )
        self.assertEqual(res.returncode, 0, res.stderr)
        self.assertEqual(res.stdout.strip(), 'dead')
        self.assertFalse((self.tmp / '.X12-lock').exists(), 'leaked lock must be cleaned on SIGKILL path')
        self.assertFalse((self.tmp / '.X11-unix/X12').exists(), 'leaked socket must be cleaned on SIGKILL path')

    def test_all_capture_config_generators_disable_xwayland_satellite(self):
        config_files = [
            'glass-optic-smoke-lib.sh',
            'glass-noise-site-smoke.sh',
            'glass-parameter-sweep.sh',
            'hidden-window-attribution.sh',
            'material-signals-cases.sh',
            'noctalia-surfaces.sh',
            'drag-lag-clips.sh',
            'focus-swap-clips.sh',
            'ring-motion-clips.sh',
        ]
        for name in config_files:
            with self.subTest(script=name):
                text = (SCRIPTS / name).read_text()
                self.assertIn('xwayland-satellite { off; }', text, f'{name} must disable xwayland-satellite')

    def test_all_capture_harnesses_use_stop_niri_instance(self):
        harness_files = [
            'glass-optic-smoke-lib.sh',
            'optic-settling-smoke.sh',
            'glass-parameter-sweep.sh',
            'noctalia-surfaces.sh',
            'drag-lag-clips.sh',
            'focus-swap-clips.sh',
            'ring-motion-clips.sh',
        ]
        for name in harness_files:
            with self.subTest(script=name):
                text = (SCRIPTS / name).read_text()
                self.assertIn('stop_niri_instance', text, f'{name} must stop niri through stop_niri_instance')


if __name__ == '__main__':
    unittest.main()
