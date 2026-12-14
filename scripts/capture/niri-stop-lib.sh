#!/usr/bin/env bash
# niri-stop-lib.sh: side-effect-free helpers shared by capture harnesses to stop
# a launched niri instance cleanly (IPC quit -> SIGTERM -> SIGKILL) and remove
# any leaked /tmp/.X<n>-lock and /tmp/.X11-unix/X<n> owned by that dead PID.
# Sourced, never run.

# Remove any X11 lock and socket under $2 (default /tmp) whose recorded PID
# matches $1 AND whose PID is confirmed dead (ESRCH). Never removes a lock
# belonging to a live process or another PID, and never follows symlinks.
cleanup_niri_x11_lock() {   # $1 = niri pid, [$2 = tmp dir (default /tmp)]
    local pid=${1:-} tmp_dir=${2:-/tmp}
    [ -n "$pid" ] || return 0
    python3 - "$pid" "$tmp_dir" <<'PY' 2>/dev/null || true
import glob
import os
import stat
import sys

try:
    target_pid = int(sys.argv[1])
except ValueError:
    sys.exit(0)
tmp_dir = sys.argv[2]

def pid_is_dead(pid):
    try:
        os.kill(pid, 0)
        return False
    except ProcessLookupError:
        return True
    except PermissionError:
        return False

if target_pid <= 0 or not pid_is_dead(target_pid):
    sys.exit(0)

for lock_path in glob.glob(os.path.join(tmp_dir, '.X*-lock')):
    base = os.path.basename(lock_path)
    if not (base.startswith('.X') and base.endswith('-lock')):
        continue
    disp = base[2:-5]
    if not disp.isdigit():
        continue
    try:
        st = os.lstat(lock_path)
    except OSError:
        continue
    if not stat.S_ISREG(st.st_mode):
        continue
    try:
        with open(lock_path, 'rb') as f:
            raw = f.read(64)
        recorded = int(raw.decode('ascii').strip())
    except (OSError, ValueError):
        continue
    if recorded != target_pid or not pid_is_dead(recorded):
        continue
    try:
        os.unlink(lock_path)
    except OSError:
        pass
    sock_path = os.path.join(tmp_dir, '.X11-unix', f'X{disp}')
    try:
        os.unlink(sock_path)
    except OSError:
        pass
PY
}

_niri_pid_alive() {
    local state
    state=$(ps -o stat= -p "$1" 2>/dev/null) || return 1
    [[ $state != Z* ]]
}

# Stop a launched niri instance cleanly:
#   1. IPC `msg action quit --skip-confirmation` when a socket and binary exist
#   2. SIGTERM, bounded
#   3. SIGKILL, then wait
#   4. Fallback X11 lock/socket cleanup for the dead PID
# Usage: stop_niri_instance <pid> [ipc-bin] [niri-socket] [tmp-dir]
stop_niri_instance() {
    local pid=${1:-} ipc_bin=${2:-} sock=${3:-} tmp_dir=${4:-/tmp}
    local quit_polls=${NIRI_STOP_QUIT_POLLS:-30}
    local term_polls=${NIRI_STOP_TERM_POLLS:-50}
    [ -n "$pid" ] || return 0

    if [ -n "$ipc_bin" ] && [ -n "$sock" ] && [ -S "$sock" ] && _niri_pid_alive "$pid"; then
        timeout 2 env NIRI_SOCKET="$sock" "$ipc_bin" msg action quit --skip-confirmation >/dev/null 2>&1 || true
        for _ in $(seq "$quit_polls"); do _niri_pid_alive "$pid" || break; sleep 0.1; done
    fi
    if _niri_pid_alive "$pid"; then
        kill "$pid" 2>/dev/null || true
        for _ in $(seq "$term_polls"); do _niri_pid_alive "$pid" || break; sleep 0.1; done
    fi
    if _niri_pid_alive "$pid"; then
        kill -KILL "$pid" 2>/dev/null || true
    fi
    wait "$pid" 2>/dev/null || true
    cleanup_niri_x11_lock "$pid" "$tmp_dir"
}
