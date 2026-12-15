#!/usr/bin/env bash
# glass-optic-smoke-lib.sh: the helpers the per-optic smokes share
# (glass-iridescence-smoke.sh, glass-aurora-smoke.sh). Sourced, never run.
#
# A smoke nests niri under a headless Weston host, opens one transparent
# kitty (app-id gos-probe) over a pinned glass material on a flat warm
# backdrop, and compares decoded pixels of screen captures. Redraw counts
# and GPU cost come from Tracy: the `profile-with-tracy` build is captured
# for 30 s, `Niri::redraw` zones are counted in the final 20 s, and the
# `MaterialRenderElement::draw` GPU zone's median between 20 s and 28 s is
# the frame cost, following the retired material-signals-smoke.sh gpu mode.
#
# Env: OUT (artifact dir), NIRI_MATERIAL_WORK_ROOT (holds the retained Tracy
# 0.13.1 tools under material-roughness-b220152d/tools).
# Every run records provenance and machine quietness through scripts/capture/capture-meta
# (docs/materials/captures.md#capture-json). The entry script
# builds, waits out the build's load (await_load) and calls
# `capture_preflight headless` (or `pixels`, for static-pixel evidence:
# docs/materials/captures.md#lanes), then
# `capture_identity`; start_nested settles (or begins) before every launch and
# verifies the launch's renderer. This lib never preflights on its own: idle-budget sources it in a
# mode that must stay offline.
# Requires: weston, kitty, swaybg, jq, rg, flock, ss, ImageMagick 7 with
# Oklab, cargo.
set -eu
OUT=${OUT:?artifact directory}
EVIDENCE=${NIRI_MATERIAL_WORK_ROOT:?evidence root with the retained Tracy tools}
# A run owns its directory: traces are exported unconditionally and the
# GPU medians files accumulate one line per round, so a rerun into a used
# directory would mix measurements. Refuse anything but a fresh one.
if [ -e "$OUT" ] && [ -n "$(ls -A "$OUT")" ]; then
    echo "FAIL: OUT must be a fresh directory, $OUT is not empty" >&2; exit 1
fi
mkdir -p "$OUT"
ROOT=$(git rev-parse --show-toplevel)
. "$ROOT/scripts/capture/niri-stop-lib.sh"
# One short, unique runtime dir per run: nested niri panics on long socket
# paths, and concurrent runs must never share or delete each other's sockets.
RT=$(mktemp -d "$XDG_RUNTIME_DIR/gos.XXXXXX")
RUN=$(basename "$RT")
HOST=$RUN-host; WESTON_PID=; NIRI_PID=; NIRI_IPC_BIN=; CAP_PID=; GPU_CLOCK_PID=; SUB_RUN=
CAPTURE_GPU_CLOCKS=${CAPTURE_GPU_CLOCKS:-0}
case "$CAPTURE_GPU_CLOCKS" in 0|1) ;; *) echo 'CAPTURE_GPU_CLOCKS must be 0 or 1' >&2; exit 2 ;; esac
fail() { echo "FAIL: $*" >&2; exit 1; }
remove_runtime_dir() {
    python3 - "$RT" <<'PY'
import shutil
import sys

shutil.rmtree(sys.argv[1])
PY
}
stop_weston() {
    if [ -n "$WESTON_PID" ]; then
        kill "$WESTON_PID" 2>/dev/null || true
        wait "$WESTON_PID" 2>/dev/null || true
        WESTON_PID=
    fi
    for _ in $(seq 50); do [ ! -e "$XDG_RUNTIME_DIR/$HOST" ] && break; sleep 0.1; done
    [ ! -e "$XDG_RUNTIME_DIR/$HOST" ] || fail "Weston socket $HOST still present"
}
cleanup() {
    local rc=$?
    if [ -n "$CAP_PID" ]; then kill "$CAP_PID" 2>/dev/null || true; wait "$CAP_PID" 2>/dev/null || true; fi
    if [ -n "$GPU_CLOCK_PID" ]; then kill "$GPU_CLOCK_PID" 2>/dev/null || true; wait "$GPU_CLOCK_PID" 2>/dev/null || true; fi
    if [ -n "$NIRI_PID" ]; then stop_niri_instance "$NIRI_PID" "${NIRI_IPC_BIN:-${NIRI:-}}" "${NIRI_SOCKET:-}"; NIRI_PID=; NIRI_SOCKET=; NIRI_IPC_BIN=; fi
    stop_weston || rc=1
    remove_runtime_dir || rc=1
    capture_meta release "$OUT" || rc=1
    # After the last release: it may have completed capture.json on a retry.
    [ -z "${SUMS:-}" ] || write_sums || rc=1
    exit "$rc"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

# --- capture record ---------------------------------------------------------
# CAPTURE_META lets a test substitute a recording stub; unset, it is the tool.
capture_meta() { ${CAPTURE_META:-python3 "$ROOT/scripts/capture/capture-meta"} "$@"; }
# Entry scripts call this after building. The fixture name is the calling
# script; the task id comes from CAPTURE_TASK, which every smoke sets.
# niri logs its GL renderer only with the GLES target at info; every launch
# needs the line for capture-meta's renderer check.
NIRI_RENDERER_LOG='niri=debug,smithay::backend::renderer::gles=info'
capture_preflight() {
    CAPTURE_LANE=$1
    capture_meta preflight "$OUT" --lane "$1" --task "${CAPTURE_TASK:?task id authorizing this run}" \
        --fixture "$(basename "$0")" --owner-pid $$ --tool weston --tool kitty --tool "tracy=0.13.1" \
        || fail "preflight refused; see $OUT/capture.json"
}
# Timing helpers refuse on the pixels lane, which claims no time or cost.
no_timing_on_pixels() {
    [ "${CAPTURE_LANE:-}" != pixels ] || fail "$1 records timing; the pixels lane claims none (docs/materials/captures.md#lanes)"
}
# After build_binaries: both binaries, this lib, and the calling script are the
# static inputs. Extra --input/--config arguments pass through.
capture_identity() {   # NIRI_TRACY is unset for fixtures that measure the installed binary only
    local clocks=()
    [ "$CAPTURE_GPU_CLOCKS" = 0 ] || clocks=(--config gpu-clock-sampling=100ms)
    capture_meta identity "$OUT" --source "$ROOT" --binary "$NIRI" ${NIRI_TRACY:+--binary "$NIRI_TRACY"} \
        --input "$ROOT/scripts/capture/glass-optic-smoke-lib.sh" \
        --input "$ROOT/scripts/capture/niri-stop-lib.sh" --input "$0" "${clocks[@]}" "$@" \
        || fail "identity refused"
}
# The previous launch's GPU work can hold P5 for a moment after its niri exits;
# settling straight away lands that tail in the window and refuses the run (the
# idle GPU holds P8). Wait for 3 s of
# consecutive P8 samples, at most 120 polls (60 s), before the settle. The
# settle gate itself is unchanged. Waits are logged to $OUT/cooldown.txt.
# Skipped when CAPTURE_META substitutes the tool (tests, rehearsals on a busy
# or non-NVIDIA host), which then settles nothing either.
gpu_cooldown() {   # $1 sub-run name
    no_timing_on_pixels gpu_cooldown
    local polls=0 run=0
    while [ "$run" -lt 6 ]; do
        [ "$polls" -lt 120 ] || fail "GPU not back at P8 within 120 polls before $1"
        if [ "$(nvidia-smi --query-gpu=pstate --format=csv,noheader)" = P8 ]; then run=$((run + 1)); else run=0; fi
        polls=$((polls + 1))
        sleep 0.5
    done
    echo "$1 $polls" >> "$OUT/cooldown.txt"
}
# Before every nested launch: the sub-run is named after its config unless the
# caller's observation is not its config (idle-budget reuses six configs).
# The settle starts the sub-run; finish_sub_run, when the host stops, ends it.
settle_before_launch() {
    local cfg=$1 name=${2:-}
    [ -n "$name" ] || name=$(basename "$cfg" .kdl)
    case ${CAPTURE_LANE:?capture_preflight has not run} in
        pixels)
            capture_meta begin "$OUT" --sub-run "$name" --input "$cfg" || fail "begin refused before $name; see $OUT/capture.json" ;;
        *)
            [ -n "${CAPTURE_META:-}" ] || gpu_cooldown "$name"
            capture_meta settle "$OUT" --sub-run "$name" --input "$cfg" || fail "settle refused before $name; see $OUT/capture.json" ;;
    esac
    SUB_RUN=$name
}
# A sub-run cut short by a failure is never finished: cleanup stops processes
# without stopping the host through here, so capture.json shows it open.
finish_sub_run() {
    [ -n "$SUB_RUN" ] || return 0
    capture_meta finish "$OUT" --sub-run "$SUB_RUN" || fail "finish refused for $SUB_RUN; see $OUT/capture.json"
    SUB_RUN=
}
log_size() { if [ -e "$1" ]; then wc -c < "$1"; else echo 0; fi; }
# One launch's renderer lines: the logs are appended across launches, so read
# from the offsets taken before this launch started
# (docs/materials/captures.md#evidence-gates).
verify_renderer() {   # $1 sub-run, $2 niri log, $3 its offset, [$4 weston log, $5 its offset]
    tail -c "+$(($3 + 1))" "$2" > "$OUT/$1.niri.renderer.log"
    local weston=()
    if [ $# -ge 5 ]; then
        tail -c "+$(($5 + 1))" "$4" > "$OUT/$1.weston.renderer.log"
        weston=(--weston-log "$OUT/$1.weston.renderer.log")
    fi
    capture_meta renderer "$OUT" --sub-run "$1" --niri-log "$OUT/$1.niri.renderer.log" "${weston[@]}" \
        || fail "$1: renderer check refused; see $OUT/capture.json"
}
# A build's tail refuses the first settle; measurement fixtures wait for it
# after building and before capture_preflight. Skipped under a CAPTURE_META stub.
await_load() {
    [ -z "${CAPTURE_META:-}" ] || return 0
    for _ in $(seq 60); do
        awk '{ exit !($1 < 1.0) }' /proc/loadavg && return 0
        sleep 5
    done
    fail 'load1 did not fall below 1.0 within 5 min of the build'
}

# --- binaries ---------------------------------------------------------------
# Two builds: the release build for captures and the Tracy build for counts
# and cost, snapshotted under $OUT so a concurrent build cannot replace the
# executable mid-run. The target dir is shared across worktrees; toggling the
# feature rebuilds the niri crate.
build_binaries() {
    local target
    target=$(cd "$ROOT" && cargo metadata --format-version 1 --no-deps | jq -r .target_directory)
    (cd "$ROOT" && cargo build --release)
    cp "$target/release/niri" "$OUT/niri"
    (cd "$ROOT" && cargo build --release --features profile-with-tracy)
    cp "$target/release/niri" "$OUT/niri-tracy"
    NIRI=$OUT/niri; NIRI_TRACY=$OUT/niri-tracy
}

# --- configs ----------------------------------------------------------------
WALL=$OUT/warm-mid.png
magick -size 1280x720 xc:'rgb(140,115,90)' "$WALL"
GEOM_COLOR='#ff00ff'
GLASS_EXTRA=; RESPONSE_EXTRA=; FOCUS_RESPONSE=none; TOP_EXTRA=
IDLE='printf "\033[?25l"; exec sleep 600'
TICK='printf "\033[?25l"; while :; do date +%s%N; sleep 0.1; done'
# The material is pinned rather than taken from a generated prism.kdl, which
# drifts. `animations { off }` is deliberately absent: it pins every optic
# clock through OpticFrame, which the aurora smoke measures. The response
# lights no filament and no accent so the probe is signal-free; two windows
# at proportion 0.4 both fit in view, so a second window can take focus
# without scrolling the probe.
#
# GLASS_EXTRA is newline-separated glass lines. A line whose node name
# matches a baseline line replaces it, as the sweep's emit_block does: KDL
# rejects a duplicate single node (`ior 1.5` then `ior 1.7` fails
# validation), so a preset body cannot simply be appended.
GLASS_BASELINE=(
    "ior 1.5"
    "thickness 20"
    "attenuation-color \"#dfe8ff\""
    "attenuation-distance 60"
    "chromatic-aberration 0"
    "distortion 0 scale=0.5"
    "anisotropic-blur 0"
    "roughness 0"
    "backdrop-blur false"
    "jelly-flex 0"
    "jelly-ripple 0"
    "bevel 12"
    "offset-x 6"
    "offset-y 6"
)
emit_glass() {
    local line key extra_keys=" "
    while IFS= read -r line; do
        line=${line#"${line%%[! ]*}"}
        [ -n "$line" ] && extra_keys+="${line%% *} "
    done <<< "$GLASS_EXTRA"
    for line in "${GLASS_BASELINE[@]}"; do
        key=${line%% *}
        case $extra_keys in *" $key "*) continue ;; esac
        printf '        %s\n' "$line"
    done
    while IFS= read -r line; do
        line=${line#"${line%%[! ]*}"}
        [ -n "$line" ] && printf '        %s\n' "$line"
    done <<< "$GLASS_EXTRA"
    return 0
}
write_config() {
    local glass; glass=$(emit_glass)
    cat > "$1" <<KDL
prefer-no-csd
layout {
    gaps 40
    background-color "transparent"
    default-column-width { proportion 0.4; }
    focus-ring { off; }
    border { off; }
    shadow { off; }
}
hotkey-overlay { skip-at-startup; }
config-notification { disable-failed; }
xwayland-satellite { off; }
spawn-at-startup "swaybg" "-m" "fill" "-i" "$WALL"
$TOP_EXTRA
material "gos-probe" {
    glass {
$glass
    }
    response "default" {
        focus "$FOCUS_RESPONSE"
        accent "none"
        ring-beam-speed 0
        $RESPONSE_EXTRA
    }
}
window-rule {
    match app-id="^gos-probe$"
    material "gos-probe"
    geometry-corner-radius 0
    background-effect {
        blur false
        noise 0
        saturation 1
    }
}
KDL
}
write_geometry_config() {
    cat > "$1" <<KDL
prefer-no-csd
layout {
    gaps 40
    background-color "transparent"
    default-column-width { proportion 0.4; }
    focus-ring { off; }
    border { off; }
    shadow { off; }
}
hotkey-overlay { skip-at-startup; }
config-notification { disable-failed; }
xwayland-satellite { off; }
spawn-at-startup "swaybg" "-m" "fill" "-i" "$WALL"
window-rule {
    match app-id="^gos-probe$"
    geometry-corner-radius 0
}
KDL
}

# --- nested host ------------------------------------------------------------
start_nested() {   # $1 niri, $2 config, $3 sub-run name (defaults to the config's basename)
    settle_before_launch "$2" "${3-}"
    local niri_from weston_from
    niri_from=$(log_size "$OUT/niri.log"); weston_from=$(log_size "$OUT/weston.log")
    weston --backend=headless --renderer=gl --shell=kiosk-shell.so \
        --width=1280 --height=720 --socket="$HOST" >> "$OUT/weston.log" 2>&1 &
    WESTON_PID=$!
    for _ in $(seq 100); do
        [ -S "$XDG_RUNTIME_DIR/$HOST" ] && break
        kill -0 "$WESTON_PID" 2>/dev/null || break
        sleep 0.1
    done
    [ -S "$XDG_RUNTIME_DIR/$HOST" ] || fail "no Weston socket (see $OUT/weston.log)"
    ln -sf "$XDG_RUNTIME_DIR/$HOST" "$RT/$HOST"
    "$1" validate -c "$2" || fail "config $2 does not validate with $1"
    XDG_RUNTIME_DIR=$RT WAYLAND_DISPLAY=$HOST RUST_LOG=$NIRI_RENDERER_LOG "$1" -c "$2" >> "$OUT/niri.log" 2>&1 &
    NIRI_PID=$!
    NIRI_IPC_BIN=${NIRI:-$1}
    for _ in $(seq 100); do ls "$RT"/niri.*.sock >/dev/null 2>&1 && break; sleep 0.1; done
    NIRI_SOCKET=$(ls -t "$RT"/niri.*.sock | head -1) || fail "no niri socket"
    export NIRI_SOCKET
    sleep 1
    verify_renderer "$SUB_RUN" "$OUT/niri.log" "$niri_from" "$OUT/weston.log" "$weston_from"
}
stop_nested() {
    stop_niri_instance "$NIRI_PID" "${NIRI_IPC_BIN:-${NIRI:-}}" "${NIRI_SOCKET:-}"
    NIRI_PID=; NIRI_SOCKET=; NIRI_IPC_BIN=
    stop_weston
    rm -f "$RT"/niri.*.sock "$RT/$HOST"; sleep 0.5
    finish_sub_run
}
msg() { "$1" msg "${@:2}"; }
windows_with() { msg "$1" -j windows | jq -r --arg id "$2" '[.[] | select(.app_id==$id)] | length'; }
spawn_probe() {
    msg "$1" action spawn -- kitty --config NONE --class gos-probe -o background_opacity=0 \
        -o cursor_blink_interval=0 sh -c "$2"
    for _ in $(seq 100); do [ "$(windows_with "$1" gos-probe)" -ge 1 ] && break; sleep 0.1; done
    [ "$(windows_with "$1" gos-probe)" -eq 1 ] || fail "expected exactly one probe window"
}
spawn_geometry_probe() {
    msg "$1" action spawn -- kitty --config NONE --class gos-probe \
        -o background="$GEOM_COLOR" -o background_opacity=1 -o cursor_blink_interval=0 sh -c "$IDLE"
    for _ in $(seq 100); do [ "$(windows_with "$1" gos-probe)" -ge 1 ] && break; sleep 0.1; done
    [ "$(windows_with "$1" gos-probe)" -eq 1 ] || fail "expected exactly one geometry probe window"
}
steal_focus() {
    msg "$1" action spawn -- kitty --config NONE --class gos-other -o cursor_blink_interval=0 \
        sh -c "$IDLE"
    for _ in $(seq 100); do [ "$(windows_with "$1" gos-other)" -ge 1 ] && break; sleep 0.1; done
    sleep 0.5
    [ "$(msg "$1" -j windows | jq -r '.[] | select(.app_id=="gos-probe") | .is_focused')" = false ] \
        || fail "the probe is still focused"
}
measure_rect() {
    local bbox
    bbox=$(magick "$1" -fuzz 12% +transparent "$GEOM_COLOR" -format '%@' info:) \
        || fail "bounding-box measurement failed on $1"
    [[ $bbox =~ ^([0-9]+)x([0-9]+)\+([0-9]+)\+([0-9]+)$ ]] \
        || fail "could not locate the geometry probe in $1 (got '$bbox')"
    printf '%s %s %s %s\n' "${BASH_REMATCH[3]}" "${BASH_REMATCH[4]}" \
        "${BASH_REMATCH[1]}" "${BASH_REMATCH[2]}"
}
# Measure each layout in screenshot pixel space. The headless output is
# transformed and IPC reports tile_pos_in_workspace_view as null, so logical
# positions cannot safely drive screenshot crops. The caller calibrates the
# one- or two-window layout before capturing material sessions.
calibrate_probe_rect() {
    local other=$2 name=geometry-$2
    [ "$other" = 0 ] || [ "$other" = 1 ] || fail "geometry focus thief must be 0 or 1"
    write_geometry_config "$OUT/$name.kdl"
    start_nested "$1" "$OUT/$name.kdl"
    spawn_geometry_probe "$1"
    [ "$other" = 1 ] && steal_focus "$1"
    sleep 2
    shot "$1" "$name"
    measure_rect "$OUT/$name.png" > "$OUT/probe-rect-$other.txt"
    stop_nested
}
probe_rect() {
    local other j iw ih
    other=$(windows_with "$1" gos-other)
    [ "$other" = 0 ] || [ "$other" = 1 ] || fail "expected zero or one focus thief, got $other"
    [ -s "$OUT/probe-rect-$other.txt" ] || fail "probe geometry for $other focus thieves was not calibrated"
    read -r PX PY PW PH < "$OUT/probe-rect-$other.txt"
    j=$(msg "$1" -j windows | jq -c '.[] | select(.app_id=="gos-probe") | .layout.window_size')
    iw=$(jq -r '.[0] | floor' <<< "$j"); ih=$(jq -r '.[1] | floor' <<< "$j")
    [ "$PW" -eq "$iw" ] && [ "$PH" -eq "$ih" ] \
        || fail "measured probe ${PW}x${PH}, current IPC size is ${iw}x${ih}"
    [ "$PW" -gt 200 ] && [ "$PH" -gt 400 ] || fail "probe rect too small: ${PW}x${PH}+$PX+$PY"
}
shot() {
    local png=$OUT/$2.png
    msg "$1" action screenshot-screen --write-to-disk true --show-pointer false --path "$png"
    for _ in $(seq 50); do [ -s "$png" ] && break; sleep 0.1; done
    [ -s "$png" ] || fail "capture $2 not written"
}
roi() {
    magick "$OUT/$1.png" -crop "$2" +repage -define png:color-type=2 "$OUT/$1-$3.png" \
        || fail "crop $1 $3 failed"
}
face_roi() { echo "200x400+$((PX + 60))+$((PY + 120))"; }
# This headless capture presents the visible chamfer at the measured window's
# left edge; the output transform makes a crop at the window's right band nearly flat.
chamfer_roi() { echo "20x400+$((PX - 4))+$((PY + 120))"; }

# --- comparison -------------------------------------------------------------
is_number() { [[ $1 =~ ^-?[0-9]+([.][0-9]+)?([eE][-+]?[0-9]+)?$ ]]; }
compare_metric() {
    local out status
    set +e
    out=$(magick compare -metric "$1" "$2" "$3" null: 2>&1 >/dev/null)
    status=$?
    set -e
    case $status in 0|1) ;; *) fail "magick compare $1 $2 $3 exited $status: $out" ;; esac
    out=${out%% *}
    is_number "$out" || fail "magick compare $1 $2 $3 returned a non-numeric metric: $out"
    METRIC=$out
}
ae() { compare_metric AE "$1" "$2"; }
rmse() { compare_metric RMSE "$1" "$2"; }
sd() {
    local out
    out=$(magick "$1" -colorspace Gray -format '%[fx:standard_deviation]' info:) || fail "magick info on $1 failed"
    is_number "$out" || fail "standard deviation of $1 is not numeric: $out"
    METRIC=$out
}
mean() {
    local out
    out=$(magick "$1" -colorspace Gray -format '%[fx:mean]' info:) || fail "magick mean on $1 failed"
    is_number "$out" || fail "mean of $1 is not numeric: $out"
    METRIC=$out
}
metric() { printf '%s=%s\n' "$1" "$2" >> "$OUT/metrics.txt"; }
# $1 - $2 + 0.5 as 16-bit gray: compose Mathematics computes
# A*Sc*Dc + B*Sc + C*Dc + D with Sc the second image, so B=-1, C=1.
signed_diff() {
    magick "$1" "$2" -compose Mathematics -define compose:args=0,-1,1,0.5 \
        -composite -colorspace Gray -depth 16 "$3" || fail "signed diff $3 failed"
}

# Every cell is captured twice in its session and the two must be identical;
# the second capture is kept as <name>-again.png.
shot_twice() {   # $1 binary, $2 name
    shot "$1" "$2"
    sleep 1
    shot "$1" "$2-again"
    ae "$OUT/$2.png" "$OUT/$2-again.png"
    assert_zero "$2 determinism" "$METRIC"
    printf '%s_determinism_ae=%s\n' "$2" "$METRIC" >> "$OUT/metrics.txt"
}

oklab_ab() {
    magick "$1" -colorspace Oklab -channel R -evaluate set 50% +channel -set colorspace sRGB -depth 16 "$2" \
        || fail "oklab ab $2 failed"
}
one_code() { magick xc: -format '%[fx:quantumrange/255]' info: || fail "magick quantum range failed"; }
assert_zero() {
    is_number "$2" || fail "$1 is not numeric: $2"
    awk -v v="$2" 'BEGIN { exit !(v == 0) }' || fail "$1 expected 0, got $2"
}
assert_positive() {
    is_number "$2" || fail "$1 is not numeric: $2"
    awk -v v="$2" 'BEGIN { exit !(v > 0) }' || fail "$1 expected > 0, got $2"
}
assert_greater() {
    is_number "$2" && is_number "$3" || fail "$1 is not numeric: $2 vs $3"
    awk -v a="$2" -v b="$3" 'BEGIN { exit !(a > b) }' || fail "$1 expected $2 > $3"
}
assert_less() {
    is_number "$2" && is_number "$3" || fail "$1 is not numeric: $2 vs $3"
    awk -v a="$2" -v b="$3" 'BEGIN { exit !(a < b) }' || fail "$1 expected $2 < $3"
}
assert_about() {
    is_number "$2" && is_number "$3" && is_number "$4" || fail "$1 is not numeric: $2 vs $3 (tol $4)"
    awk -v g="$2" -v w="$3" -v t="$4" 'BEGIN { exit !(g >= w*(1-t) && g <= w*(1+t)) }' \
        || fail "$1 expected $2 within $(awk -v t="$4" 'BEGIN { printf "%d%%", t*100 }') of $3"
}

# --- Tracy ------------------------------------------------------------------
reserve_tracy_port() {
    local port listeners
    for port in $(seq 20000 39999); do
        exec {TRACY_LOCK_FD}>"$XDG_RUNTIME_DIR/niri-material-tracy-$port.lock"
        if flock -n "$TRACY_LOCK_FD" \
            && listeners=$(ss -H -ltn "sport = :$port") && [ -z "$listeners" ]; then
            TRACY_PORT=$port; export TRACY_PORT
            return
        fi
        exec {TRACY_LOCK_FD}>&-
    done
    fail "no free Tracy port in 20000-39999"
}
tools_ready() {
    local retained=$EVIDENCE/material-roughness-b220152d/tools
    TOOLS=$retained
    sha256sum -c --quiet - <<EOF 2>/dev/null || fail "retained Tracy 0.13.1 tools missing or altered under $retained; see docs/materials/capture-host-setup.md to rebuild and update the hash pins"
957db02d917aaf217021ff04c59fbe196415ddb5e8b9615d9e0f91ff25d75ca6  $retained/tracy-capture
588642902b24282d831cf4f4088ba7c3f28e59f0c506da3fa8f02288ec3efc30  $retained/tracy-csvexport
EOF
}
capture_bg() {
    no_timing_on_pixels capture_bg
    if [ "$CAPTURE_GPU_CLOCKS" = 1 ]; then
        # Opt-in: polling can change power state, so unsampled baselines stay available.
        TZ=UTC nvidia-smi --query-gpu=timestamp,clocks.gr,clocks.mem,pstate,power.draw --format=csv -lms 100 \
            > "$OUT/$1.gpu-clocks.csv" 2> "$OUT/$1.gpu-clocks.log" & GPU_CLOCK_PID=$!
        local ready=0
        for _ in $(seq 50); do
            kill -0 "$GPU_CLOCK_PID" 2>/dev/null || break
            if [ "$(wc -l < "$OUT/$1.gpu-clocks.csv")" -ge 2 ]; then ready=1; break; fi
            sleep 0.1
        done
        [ "$ready" = 1 ] || fail "GPU clock sampler produced no samples; see $OUT/$1.gpu-clocks.log"
    fi
    : > "$OUT/$1.capture.log"
    timeout 90 "$TOOLS/tracy-capture" -o "$OUT/$1.tracy" -a 127.0.0.1 -p "$TRACY_PORT" -s "${CAPTURE_SECONDS:-30}" \
        > "$OUT/$1.capture.log" 2>&1 & CAP_PID=$!
}
capture_ready() {
    local _; for _ in $(seq 300); do
        [ -n "$(ss -H -tn state established "( sport = :$TRACY_PORT or dport = :$TRACY_PORT )")" ] && return
        kill -0 "$CAP_PID" 2>/dev/null || break
        sleep 0.1
    done
    fail "tracy-capture never reported a connection (see $OUT/$1.capture.log)"
}
capture_wait() {
    local rc=0 died=; wait "$CAP_PID" || rc=$?; CAP_PID=
    if [ -n "$GPU_CLOCK_PID" ]; then
        kill -0 "$GPU_CLOCK_PID" 2>/dev/null || died='; the GPU clock sampler had also exited'
        # The sampler can exit between the check and the kill: the check decides.
        kill "$GPU_CLOCK_PID" 2>/dev/null || true; wait "$GPU_CLOCK_PID" 2>/dev/null || true; GPU_CLOCK_PID=
    fi
    [ "$rc" -eq 0 ] || fail "tracy-capture exited $rc (no client connected, or timed out)$died"
    [ -z "$died" ] || fail 'GPU clock sampler exited before Tracy finished'
}
col() {
    local idx; idx=$(head -1 "$1" | tr ',' '\n' | grep -nx "$2" | cut -d: -f1)
    [ -n "$idx" ] || fail "column '$2' not in $(head -1 "$1")"
    echo "$idx"
}
# Some traces send tracy-csvexport into an endless loop (view-tilt-smoke
# gpu-deep-3, 2026-09-24: reproducible; siblings export in under a second),
# so every export is bounded and a hang fails the run instead of stalling it.
csvexport() {   # flag, tracy file, csv out
    timeout 120 "$TOOLS/tracy-csvexport" "$1" "$2" > "$3" \
        || fail "tracy-csvexport $1 ${2##*/} failed or ran past 120 s"
}
export_cpu() { csvexport --unwrap "$OUT/$1.tracy" "$OUT/$1.csv"; }
trace_end() {
    local c; c=$(col "$OUT/$1.csv" ns_since_start)
    awk -F, -v c="$c" 'NR>1 { t=$c+0; if (t>end) end=t } END { printf "%d", end }' "$OUT/$1.csv"
}
count_last20() {
    export_cpu "$1"
    local end c; end=$(trace_end "$1"); c=$(col "$OUT/$1.csv" ns_since_start)
    # Idle-inhibit refresh is a one-second heartbeat even without damage.
    # An empty/truncated/stalled trace must not masquerade as zero redraws.
    awk -F, -v c="$c" -v end="$end" '
        NR>1 && $1=="Niri::refresh_idle_inhibit" {
            t=$c+0
            if (t>=end-20e9) {
                if (last && t-last>1.5e9) bad=1
                if (!first) first=t
                last=t; beats++
            }
        }
        END { exit !(end>=30e9 && beats>=19 && last-first>=18e9 && !bad) }
    ' "$OUT/$1.csv" || fail "$1: incomplete or stalled final 20 s trace"
    awk -F, -v c="$c" -v end="$end" \
        'NR>1 && $1=="Niri::redraw" { t=$c+0; if (t>=end-20e9) n++ } END { printf "%d", n+0 }' "$OUT/$1.csv"
}
gpu_median_ns() {
    no_timing_on_pixels gpu_median_ns
    local csv=${1%.tracy}.gpu.csv
    csvexport --gpu "$1" "$csv"
    local ct ce; ct=$(col "$csv" "Time from start of program"); ce=$(col "$csv" "GPU execution time")
    awk -F, -v ct="$ct" -v ce="$ce" 'NR>1 && $1=="MaterialRenderElement::draw" && $ct+0>=20e9 && $ct+0<28e9 { print $ce+0 }' "$csv" \
        | head -14 | sort -n | awk '{ a[NR]=$1 } END { if (NR!=14) { print "FAIL: " NR " MaterialRenderElement::draw samples in 20-28 s, need 14" > "/dev/stderr"; exit 1 }
              printf "%d\n", (a[7]+a[8])/2 }'
}
median3() {
    awk 'NF != 1 || $1 !~ /^[0-9]+$/ || $1 <= 0 { bad=1 } END { exit (bad || NR != 3) }' "$1" \
        || fail "$1 must contain exactly three positive integer medians"
    sort -n "$1" | sed -n 2p
}
trace_run() {
    no_timing_on_pixels trace_run
    write_config "$OUT/$1.kdl"
    start_nested "$NIRI_TRACY" "$OUT/$1.kdl"
    # IPC goes through the plain binary: niri-tracy's msg client spends about
    # 0.5 s per call calibrating Tracy's timer. The compositor is still niri-tracy.
    spawn_probe "$NIRI" "$2"
    [ "$3" = 1 ] && steal_focus "$NIRI"
    sleep 2
    capture_bg "$1"; capture_ready "$1"; capture_wait
    stop_nested
}
ns_to_ms() { awk -v n="$1" 'BEGIN { printf "%.3f", n/1e6 }'; }
pct_delta() { awk -v a="$1" -v b="$2" 'BEGIN { printf "%+.1f", (b-a)/a*100 }'; }

write_sums() {
    (cd "$OUT" && find . -type f ! -name SHA256SUMS -print0 | LC_ALL=C sort -z | xargs -0 sha256sum > SHA256SUMS)
}
finish() {
    # Release here to fail a disturbed run before PASS; cleanup's second release changes nothing
    # (or retries a failed restore) and then writes SHA256SUMS over the finished capture.json.
    SUMS=1
    local released=0
    capture_meta release "$OUT" || released=$?
    [ "$released" = 0 ] || fail "capture release reported $released (a disturbed run or an unrestored hold); see $OUT/capture.json"
    if rg -n 'material.*(error|fallback)|error compiling material shader|panic' "$OUT/niri.log"; then
        fail "material error, fallback or panic in niri.log"
    fi
    echo "PASS: artifacts in $OUT"
}

# --- wallpaper damage -------------------------------------------------------
WALL_PIDS=()
# Every IPC call uses the plain binary as its client: niri-tracy's client
# calibrates Tracy's timer at startup (about 0.5 s per call), which stretched
# the 100 ms drag and 1 s damage steps past the 30 s trace. The compositor
# under test is still niri-tracy and still records every span.
wall_count() { msg "$NIRI" -j layers | jq 'length'; }
start_wall() {
    local display pid
    [ "$(wall_count)" -eq 0 ] || fail "old wallpaper layer remains before replacement"
    display=$(cd "$RT" && ls -t wayland-* 2>/dev/null | grep -v '\.lock$' | head -1)
    [ -n "$display" ] || fail "no nested wayland display in $RT"
    XDG_RUNTIME_DIR=$RT WAYLAND_DISPLAY=$display swaybg -m fill -i "$1" >> "$OUT/swaybg.log" 2>&1 &
    pid=$!; WALL_PIDS+=("$pid")
    for _ in $(seq 100); do
        kill -0 "$pid" 2>/dev/null || fail "wallpaper exited before mapping: $1"
        [ "$(wall_count)" -eq 1 ] && return
        sleep 0.05
    done
    fail "wallpaper did not publish a layer: $1"
}
stop_walls() {
    local pid
    for pid in "${WALL_PIDS[@]}"; do
        kill "$pid" 2>/dev/null || true
        wait "$pid" 2>/dev/null || true
    done
    WALL_PIDS=()
}
wait_for_wall_removal() {
    for _ in $(seq 100); do
        [ "$(wall_count)" -eq 0 ] && return
        sleep 0.05
    done
    fail "old wallpaper layer did not disappear"
}
cleanup_cost() {
    local rc=$?
    stop_walls
    # The conditional preserves rc for cleanup without errexit aborting it.
    if (exit "$rc"); then cleanup; else cleanup; fi
}

reload_marker() { msg "$NIRI" action load-config-file --path "$1"; }
# Sleep to an absolute monotonic deadline: image work and IPC consume part
# of the specified one-second / 100 ms period, rather than extending it.
now_ns() { python3 -c 'import time; print(time.monotonic_ns())'; }
# A step that overruns its deadline by more than $2 ns fails the run, so the
# pilot shows a stimulus slower than its period before a full run would
# outlast the trace.
sleep_until() {
    python3 - "$1" "$2" <<'PYTIME' || fail "stimulus step overran its deadline by more than half a period"
import sys, time
late = time.monotonic_ns() - int(sys.argv[1])
sys.exit(1 if late > int(sys.argv[2]) else time.sleep(max(0, -late / 1e9)))
PYTIME
}
