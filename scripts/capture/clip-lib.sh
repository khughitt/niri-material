#!/usr/bin/env bash
# clip-lib.sh: the side-effect-free helpers the three clip fixtures share
# (focus-swap-clips.sh, drag-lag-clips.sh, ring-motion-clips.sh). Sourcing
# defines functions only: no top-level variables, traps, directories or
# capture-record writes, so a fixture can source it anywhere in its own
# setup. The sourcing script keeps the lifecycle (preflight, identity,
# launch, teardown, release) and owns `capture_meta` and `fail`, which the
# helpers below call at use time.

. "$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/niri-stop-lib.sh"

# $1 = log path; prints its size in bytes, 0 when absent. Both niri.log and
# weston.log are appended across launches, so a launch records its offsets
# before starting the compositor.
clip_log_size() {
    [ -e "$1" ] && wc -c < "$1" || echo 0
}

# $1 = run dir, $2 = sub-run, $3/$4 = niri log and its pre-launch byte
# offset, $5/$6 = weston log and its pre-launch byte offset. Slices only the
# bytes appended since this launch's offsets into per-launch renderer logs
# and hands both to the real capture_meta renderer check; a refusal fails
# the launch. Call strictly after the launch's client readiness wait, so the
# renderer lines exist to slice.
clip_verify_renderer() {
    tail -c "+$(($4 + 1))" "$3" > "$1/$2.niri.renderer.log"
    tail -c "+$(($6 + 1))" "$5" > "$1/$2.weston.renderer.log"
    capture_meta renderer "$1" --sub-run "$2" --niri-log "$1/$2.niri.renderer.log" \
        --weston-log "$1/$2.weston.renderer.log" || fail "$2: renderer check refused; see $1/capture.json"
}

# A build's tail refuses the first settle: wait for load1 to fall below 1.0
# before the preflight (docs/materials/captures.md#exchange). Call after any
# conditional build and the binary snapshot and hash, before
# capture_meta preflight.
clip_await_load() {
    for _ in $(seq 60); do awk '{ exit !($1 < 1.0) }' /proc/loadavg && break; sleep 5; done
    awk '{ exit !($1 < 1.0) }' /proc/loadavg || fail 'load1 did not fall below 1.0 within 5 min of the build'
}
