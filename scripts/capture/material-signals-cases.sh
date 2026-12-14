#!/usr/bin/env bash
# material-signals-cases.sh: opt-in capture-meta headless measurement lane for
# the 28 material-signals redraw-count cases (docs/materials/signals.md,
# docs/materials/captures.md).
#
# Usage:
#   CAPTURE_TASK=<task id> NIRI_MATERIAL_WORK_ROOT=<evidence root> \
#   OUT=<fresh dir> scripts/capture/material-signals-cases.sh pilot|matrix
#
# Modes:
#   pilot   7 representative cases covering every assertion shape (steady_zero,
#           toggle control/comparison, beam run, steady_about, idle-resume via
#           wlrctl, and done-pulse burst + tail)
#   matrix  all 28 named redraw-count cases in dependency order
#
# Optional:
#   CASES="<space/newline-separated case names>" narrows the mode's cases: each
#   must belong to the mode's set, and prerequisites of dependent cases must
#   appear earlier in CASES.
#
# Env: OUT (fresh artifact dir), NIRI_MATERIAL_WORK_ROOT (evidence root holding
# the retained Tracy 0.13.1 tools), CAPTURE_TASK (task id authorizing the run).
# Requires: weston, kitty, swaybg, jq, rg, flock, ss, ImageMagick (`magick` or
# `convert`), wlrctl (AUR; required when `idle-resume` is selected), cargo.
set -eu

ALL_CASES=(
    quiet-ring
    beam-off
    focused-settled
    focused-reduced
    focused-anim-off
    focus-none-beam
    other-focused
    toggle-control
    focus-none-toggle
    beam-run
    demand-pulse
    demand-pulse-focused
    demand-breathe
    demand-flash
    idle-pulse
    idle-resume
    dpms-off-pulse
    ten-breathe
    ten-flash
    inactive-workspace
    hidden-tab
    offscreen-column
    motion-off
    reduced-flash
    attention-none
    impulse-none
    done-pulse
    slowdown
)

PILOT_CASES=(
    quiet-ring
    toggle-control
    focus-none-toggle
    beam-run
    demand-pulse
    idle-resume
    done-pulse
)

case_prereq() {
    case $1 in
        focus-none-toggle) echo toggle-control ;;
        idle-resume|slowdown) echo demand-pulse ;;
        ten-breathe) echo demand-breathe ;;
        ten-flash) echo demand-flash ;;
        *) echo "" ;;
    esac
}

is_known_case() {
    local c
    for c in "${ALL_CASES[@]}"; do
        [ "$c" = "$1" ] && return 0
    done
    return 1
}

select_cases() {
    local mode=${1:-}
    case $mode in
        pilot)  SELECTED_CASES=("${PILOT_CASES[@]}") ;;
        matrix) SELECTED_CASES=("${ALL_CASES[@]}") ;;
        *)
            echo "FAIL: mode must be pilot or matrix, got '${mode}'" >&2
            exit 1
            ;;
    esac
    local mode_set=" ${SELECTED_CASES[*]} "
    if [ -n "${CASES+x}" ]; then
        local raw=()
        IFS=$' \t\r\n' read -r -d '' -a raw <<< "${CASES}"$'\0' || true
        [ "${#raw[@]}" -gt 0 ] || { echo "FAIL: CASES must name at least one case" >&2; exit 1; }
        SELECTED_CASES=("${raw[@]}")
    fi
    local seen=" " c req
    for c in "${SELECTED_CASES[@]}"; do
        is_known_case "$c" || { echo "FAIL: unknown case $c" >&2; exit 1; }
        case $mode_set in
            *" $c "*) ;;
            *) echo "FAIL: case $c is not in the $mode set; CASES narrows the mode" >&2; exit 1 ;;
        esac
        case $seen in
            *" $c "*) echo "FAIL: duplicate case $c" >&2; exit 1 ;;
        esac
        req=$(case_prereq "$c")
        if [ -n "$req" ]; then
            case $seen in
                *" $req "*) ;;
                *) echo "FAIL: case $c requires prerequisite $req earlier in CASES" >&2; exit 1 ;;
            esac
        fi
        seen+="$c "
    done
}

MODE=${1:?usage: $0 pilot|matrix}
select_cases "$MODE"
for c in "${SELECTED_CASES[@]}"; do
    if [ "$c" = idle-resume ]; then
        command -v wlrctl >/dev/null || { echo "FAIL: requires wlrctl (AUR) for the idle-resume case" >&2; exit 1; }
        break
    fi
done

: "${CAPTURE_TASK:?task id authorizing this run}"
HERE=$(dirname "$(readlink -f "$0")")
. "$HERE/glass-optic-smoke-lib.sh"

# --- config fixtures --------------------------------------------------------
# Checkerboard backdrop gives refraction/distortion detail; translucent kitty
# runs with --config NONE, no cursor blink and no shell so only case actions
# cause client damage.
CHECKER=$OUT/checker.png
KITTY_OPTS='"--config" "NONE" "-o" "cursor_blink_interval=0" "-o" "cursor_stop_blinking_after=0" "-o" "background_opacity=0.6"'

write_checker() {
    if command -v magick >/dev/null; then
        magick -size 160x90 pattern:checkerboard -scale 800% "$CHECKER"
    else
        convert -size 160x90 pattern:checkerboard -scale 800% "$CHECKER"
    fi
}

# The nested compositor receives no input, so the base `signal` block disables
# the idle gate (`idle-after-ms 0;`). KDL allows one `signal` node, so extra
# `signal { ... }` lines fold into that block. Idle cases re-enable the gate
# through `write_idle_config`.
write_signal_config() {   # $1 = path, remaining args = extra KDL lines
    local f=$1 signal_body="idle-after-ms 0;" line
    shift
    {
        cat <<EOF
material "tg" { glass {}; response "default" { ring-beam-speed 0; }; }
window-rule { match app-id="^kitty$"; material "tg"; }
xwayland-satellite { off; }
spawn-at-startup "swaybg" "-i" "$CHECKER"
spawn-at-startup "kitty" $KITTY_OPTS "--hold" "true"
EOF
        for line in "$@"; do
            case $line in
                signal*) signal_body="$signal_body $(printf '%s' "$line" | sed -e 's/^signal *{ *//' -e 's/ *} *$//')" ;;
                *) printf '%s\n' "$line" ;;
            esac
        done
        printf 'signal { %s }\n' "$signal_body"
    } > "$f"
}

write_idle_config() {   # $1 = path, $2 = idle-after-ms, remaining = extra KDL lines
    local f=$1 ms=$2
    shift 2
    write_signal_config "$f" "$@"
    sed -i "s/idle-after-ms 0;/idle-after-ms $ms;/" "$f"
    grep -qF "idle-after-ms $ms;" "$f" || fail "$f: idle threshold not written"
}

write_no_material_config() {   # $1 = path
    cat > "$1" <<EOF
xwayland-satellite { off; }
spawn-at-startup "swaybg" "-i" "$CHECKER"
spawn-at-startup "kitty" $KITTY_OPTS "--hold" "true"
layout { focus-ring { off; }; }
EOF
}

write_all_configs() {
    write_signal_config "$OUT/base.kdl"
    write_signal_config "$OUT/motion-off.kdl"     'signal { motion "off"; }'
    write_signal_config "$OUT/reduced.kdl"        'signal { motion "reduced"; }'
    write_signal_config "$OUT/slowdown.kdl"       'animations { slowdown 3; }'
    write_signal_config "$OUT/narrow.kdl"         'layout { gaps 0; default-column-width { proportion 0.1; }; }'
    write_signal_config "$OUT/attention-none.kdl" \
        'material "tg2" { glass {}; response "default" { attention "none"; ring-beam-speed 0; }; }' \
        'window-rule { match app-id="^kitty$"; material "tg2"; }'
    write_signal_config "$OUT/impulse-none.kdl" \
        'material "tg2" { glass {}; response "default" { ping "none"; done "none"; error "none"; ring-beam-speed 0; }; }' \
        'window-rule { match app-id="^kitty$"; material "tg2"; }'
    write_signal_config "$OUT/beam.kdl" \
        'material "tg2" { glass {}; response "default" { ring-beam-speed 1200; ring-gap 8; }; }' \
        'window-rule { match app-id="^kitty$"; material "tg2"; }'
    write_signal_config "$OUT/beam-anim-off.kdl" \
        'material "tg2" { glass {}; response "default" { ring-beam-speed 1200; ring-gap 8; }; }' \
        'window-rule { match app-id="^kitty$"; material "tg2"; }' \
        'animations { off; }'
    write_signal_config "$OUT/beam-reduced.kdl" \
        'material "tg2" { glass {}; response "default" { ring-beam-speed 1200; ring-gap 8; }; }' \
        'window-rule { match app-id="^kitty$"; material "tg2"; }' \
        'signal { motion "reduced"; }'
    write_signal_config "$OUT/focus-none.kdl" \
        'material "tg2" { glass {}; response "default" { focus "none"; ring-beam-speed 1200; ring-gap 8; }; }' \
        'window-rule { match app-id="^kitty$"; material "tg2"; }' \
        'layout { focus-ring { off; }; }'
    write_no_material_config "$OUT/no-material.kdl"
    write_idle_config "$OUT/idle-5s.kdl" 5000
}

validate_all_configs() {
    local f
    for f in "$OUT"/*.kdl; do
        "$NIRI" validate -c "$f" >/dev/null 2>&1 || { "$NIRI" validate -c "$f"; fail "$f does not validate"; }
    done
}

# --- IPC and window helpers -------------------------------------------------
# IPC calls use plain $NIRI so they avoid Tracy client timer calibration while
# the nested compositor under test is $NIRI_TRACY.
sig_msg() { msg "$NIRI" "$@"; }
kitty_ids() { sig_msg -j windows | jq -r '.[] | select(.app_id=="kitty") | .id'; }
kitty_count() { kitty_ids | wc -l; }
win() { sig_msg -j windows | jq -r --argjson id "$1" ".[] | select(.id==\$id) | $2"; }
assert_eq() { [ "$1" = "$2" ] || fail "$3: got '$1', want '$2'"; }
other_kitty() { kitty_ids | grep -vx "$WID" | head -1; }

wait_kitty() {   # $1 = count
    for _ in $(seq 100); do [ "$(kitty_count)" -ge "$1" ] && return; sleep 0.1; done
    fail "only $(kitty_count) kitty windows, wanted $1"
}

spawn_kitty_to() {   # $1 = total count wanted
    while [ "$(kitty_count)" -lt "$1" ]; do
        local before; before=$(kitty_count)
        sig_msg action spawn -- kitty --config NONE -o cursor_blink_interval=0 \
            -o cursor_stop_blinking_after=0 -o background_opacity=0.6 --hold true
        wait_kitty $((before + 1))
    done
}

set_demand() {   # $1 = id, $2 = motion, rest = extra flags
    local id=$1 motion=$2
    shift 2
    sig_msg set-window-signal --id "$id" --source demo --accent '#e5a33c' --level demand --motion "$motion" "$@"
}

# --- trace window helpers ---------------------------------------------------
ensure_cpu_csv() {   # $1 = case; exports and checks the 1 Hz heartbeat once
    [ -s "$OUT/$1.csv" ] || count_last20 "$1" >/dev/null
}

# Zones named exactly `Niri::redraw` with timestamps in [end - $2 s, end - $3 s).
count_window() {   # $1 = case, $2 = seconds-before-end start, $3 = seconds-before-end stop
    ensure_cpu_csv "$1"
    local end c; end=$(trace_end "$1"); c=$(col "$OUT/$1.csv" ns_since_start)
    awk -F, -v c="$c" -v end="$end" -v a="$2" -v b="$3" \
        'NR>1 && $1=="Niri::redraw" { t=$c+0; if (t>=end-a*1e9 && t<end-b*1e9) n++ } END { printf "%d", n+0 }' "$OUT/$1.csv"
}

# Redraws of the final 20 s taken as one burst measured from its own first and
# last zone. Prints "lead span n".
burst_in_steady() {   # $1 = case
    ensure_cpu_csv "$1"
    local end c; end=$(trace_end "$1"); c=$(col "$OUT/$1.csv" ns_since_start)
    awk -F, -v c="$c" -v end="$end" \
        'NR>1 && $1=="Niri::redraw" { t=$c+0; if (t>=end-20e9) { if (!n || t<first) first=t; if (t>last) last=t; n++ } }
         END { if (!n) { print "FAIL: no redraw in the final 20 s" > "/dev/stderr"; exit 1 }
               printf "%.2f %.2f %d", (first-(end-20e9))/1e9, (last-first)/1e9, n }' "$OUT/$1.csv"
}

count_steady() {   # $1 = case; validates heartbeat, logs rate, prints final-20s redraw count
    local n
    n=$(count_last20 "$1")
    printf '%s: %d zones in 20 s = %.1f/s\n' "$1" "$n" "$(awk -v n="$n" 'BEGIN { printf "%.1f", n/20 }')" | tee -a "$OUT/rates.txt" >&2
    echo "$n"
}

# --- case setups & stimuli --------------------------------------------------
run_case() {   # $1 name, $2 cfg, $3 setup, [$4 during]
    local name=$1 cfg=$2 setup=$3 during=${4:-true}
    start_nested "$NIRI_TRACY" "$cfg" "$name"
    wait_kitty 1
    WID=$(kitty_ids | head -1)
    $setup
    capture_bg "$name"
    capture_ready "$name"
    sleep 12
    $during
    capture_wait
    stop_nested
}

setup_quiet_ring() { sig_msg set-window-signal --id "$WID" --source demo --accent '#e5a33c'; assert_eq "$(win "$WID" .signal.level)" Quiet quiet-ring; }
setup_demand() {   # $1 = motion; signaled window unfocused, no until-focus
    spawn_kitty_to 2; OTHER=$(other_kitty)
    set_demand "$WID" "$1"; sig_msg action focus-window --id "$OTHER"
    assert_eq "$(win "$WID" .is_focused)" false "$1 unfocused"
}
setup_demand_focused() {   # until-focus set, then focused: demoted
    spawn_kitty_to 2; OTHER=$(other_kitty)
    set_demand "$WID" pulse --until-focus; sig_msg action focus-window --id "$OTHER"
    sig_msg action focus-window --id "$WID"
    assert_eq "$(win "$WID" .signal.level)" Quiet "until-focus demoted"
}
setup_ten() {   # $1 = motion, $2 = expected IPC motion; narrow columns so all ten are visible on 1280 px
    spawn_kitty_to 10
    local w; for w in $(kitty_ids); do set_demand "$w" "$1"; done
    local workspace view expected=1 x=0 col width
    workspace=$(win "$WID" .workspace_id)
    view=$(sig_msg -j workspaces | jq -r --argjson id "$workspace" '.[] | select(.id==$id) | .scrolling_view_pos')
    while read -r w col width; do
        assert_eq "$col" "$expected" "ten scrolling columns"
        assert_eq "$(win "$w" .signal.motion)" "$2" "ten $1"
        awk -v x="$x" -v view="$view" -v width="$width" 'BEGIN { x-=view; exit !(width>0 && width<=128 && x<1280 && x+width>0) }' \
            || fail "window $w is not narrow and visible (layout-x=$x view=$view width=$width)"
        x=$(awk -v x="$x" -v width="$width" 'BEGIN { print x+width }')
        expected=$((expected + 1))
    done < <(sig_msg -j windows | jq -r '[.[] | select(.app_id=="kitty")] | sort_by(.layout.pos_in_scrolling_layout[0]) | .[] | [.id, .layout.pos_in_scrolling_layout[0], .layout.tile_size[0]] | @tsv')
    assert_eq "$expected" 11 "ten scrolling windows"
}
setup_inactive_workspace() {
    spawn_kitty_to 2; OTHER=$(other_kitty)
    set_demand "$WID" pulse
    sig_msg action focus-window --id "$WID"
    sig_msg action move-window-to-workspace-down --focus false
    assert_eq "$(win "$WID" .signal.level)" Demand "still Demand after move"
    [ "$(win "$WID" .workspace_id)" != "$(win "$OTHER" .workspace_id)" ] || fail "same workspace"
    assert_eq "$(win "$OTHER" .is_focused)" true "focus stayed"
}
setup_hidden_tab() {
    spawn_kitty_to 2; OTHER=$(other_kitty)
    set_demand "$WID" pulse
    sig_msg action focus-window --id "$OTHER"
    sig_msg action consume-or-expel-window-left
    sig_msg action toggle-column-tabbed-display
    sig_msg action focus-window --id "$OTHER"
    assert_eq "$(win "$WID" '.layout.pos_in_scrolling_layout[0]')" "$(win "$OTHER" '.layout.pos_in_scrolling_layout[0]')" "same column"
    assert_eq "$(win "$WID" .is_focused)" false "hidden tab unfocused"
}
setup_offscreen_column() {
    spawn_kitty_to 4
    set_demand "$WID" pulse
    sig_msg action focus-column-last
    local col workspace view width
    col=$(win "$WID" '.layout.pos_in_scrolling_layout[0]'); assert_eq "$col" 1 "WID leftmost column"
    workspace=$(win "$WID" .workspace_id)
    view=$(sig_msg -j workspaces | jq -r --argjson id "$workspace" '.[] | select(.id==$id) | .scrolling_view_pos')
    width=$(win "$WID" '.layout.tile_size[0]')
    awk -v view="$view" -v width="$width" 'BEGIN { exit !(width-view <= 0) }' \
        || fail "WID still in view (view=$view width=$width)"
}
setup_motion_off() { set_demand "$WID" pulse; assert_eq "$(win "$WID" .signal.motion)" Pulse "stored motion"; }
setup_focused_quiet() { assert_eq "$(win "$WID" .is_focused)" true "focused"; }
setup_dpms_off_pulse() { setup_demand pulse; sig_msg action power-off-monitors; }
setup_other_focused() { spawn_kitty_to 2; OTHER=$(other_kitty); sig_msg action focus-window --id "$OTHER"; assert_eq "$(win "$WID" .is_focused)" false "WID unfocused"; }

during_pulses() { local k; for k in 1 2 3; do sig_msg pulse-window-signal --id "$WID" --source demo --kind done; done; }
during_one_done() { sig_msg pulse-window-signal --id "$WID" --source demo --kind done; }
during_idle_resume() { sig_msg action spawn -- wlrctl pointer move 1 0; }
during_focus_once() { sig_msg action focus-window --id "$WID"; }

TOGGLE_QUIET=1.0
TOGGLE_SPAN=
during_focus_toggles() {
    local k t0; t0=$(date +%s.%N)
    for k in 1 2 3; do
        sig_msg action focus-window --id "$OTHER"; sleep 0.5
        sig_msg action focus-window --id "$WID"; sleep 0.5
    done
    sleep "$TOGGLE_QUIET"
    TOGGLE_SPAN=$(awk -v a="$(date +%s.%N)" -v b="$t0" 'BEGIN { printf "%.1f", a - b }')
}

# --- case runners & assertions ----------------------------------------------
STEADY_N=
steady_zero()  { run_case "$1" "$2" "$3"; assert_zero "$1" "$(count_steady "$1")"; }
steady_about() { run_case "$1" "$2" "$3"; STEADY_N=$(count_steady "$1"); assert_about "$1" "$STEADY_N" "$4" 0.15; }

impulse_none_case() {   # $1 name, $2 cfg, $3 setup
    run_case "$1" "$2" "$3" during_pulses
    local total after; total=$(count_steady "$1"); after=$(count_window "$1" 14 0)
    [ "$total" -le 6 ] || fail "$1: $total redraws for three none-impulses (max 6)"
    assert_zero "$1 after" "$after"
}

toggle_control_case() {   # $1 name, $2 cfg
    run_case "$1" "$2" setup_other_focused during_focus_toggles
    # count_steady runs in a command substitution, where errexit is off: a failed
    # heartbeat check leaves no count rather than stopping the script.
    STEADY_N=$(count_steady "$1")
    is_number "$STEADY_N" || fail "$1: no redraw count (see the heartbeat check above)"
}

focus_toggle_case() {   # $1 name, $2 cfg, $3 control total
    is_number "$3" || fail "$1: control count is not numeric: '$3'"
    run_case "$1" "$2" setup_other_focused during_focus_toggles
    local total after quiet_tail bound
    total=$(count_steady "$1")
    is_number "$total" || fail "$1: no redraw count (see the heartbeat check above)"
    quiet_tail=$(awk -v s="$TOGGLE_SPAN" 'BEGIN { printf "%.1f", 18 - s }')
    awk -v t="$quiet_tail" 'BEGIN { exit !(t >= 2) }' \
        || fail "$1: toggles took $TOGGLE_SPAN s, leaving only $quiet_tail s of quiet tail to measure"
    after=$(count_window "$1" "$quiet_tail" 0)
    bound=$(( $3 + 6 ))
    [ "$total" -le "$bound" ] || fail "$1: $total redraws for six focus changes, control $3 plus 6 = $bound"
    printf '%s: %d redraws vs control %d, %d in the %s s after\n' "$1" "$total" "$3" "$after" "$quiet_tail" | tee -a "$OUT/rates.txt" >&2
    assert_zero "$1 after" "$after"
}

beam_run_case() {   # $1 name, $2 cfg, $3 expected run seconds
    run_case "$1" "$2" setup_other_focused during_focus_once
    local during after
    during=$(count_window "$1" 18 "$(awk -v r="$3" 'BEGIN { printf "%.1f", 18 - r - 0.5 }')")
    after=$(count_window "$1" 12 0)
    printf '%s: %d redraws during the %s s run, %d in the 12 s after\n' "$1" "$during" "$3" "$after" | tee -a "$OUT/rates.txt" >&2
    [ "$during" -ge $(( ${3%.*} * 20 )) ] || fail "$1: only $during redraws during a $3 s run"
    assert_zero "$1 after" "$after"
}

idle_case() {   # $1 name, $2 cfg, $3 setup, $4 pulse rate for a resumed window (per 20 s)
    run_case "$1" "$2" "$3" during_idle_resume
    local burst lead span resumed frozen
    burst=$(burst_in_steady "$1"); read -r lead span resumed <<< "$burst"
    frozen=$(count_window "$1" 11 0)
    printf '%s: %d redraws over %s s after input (%s s quiet before it), %d after the gate re-engaged\n' \
        "$1" "$resumed" "$span" "$lead" "$frozen" | tee -a "$OUT/rates.txt" >&2
    awk -v l="$lead" 'BEGIN { exit !(l >= 1) }' \
        || fail "$1: first redraw $lead s into the final 20 s; the gate was not holding before the input"
    awk -v s="$span" 'BEGIN { exit !(s >= 4.5 && s <= 5.5) }' \
        || fail "$1: resumed burst lasted $span s, want the 5 s threshold within 0.5 s"
    assert_about "$1 resumed" "$resumed" "$(( $4 * 5 / 20 ))" 0.25
    assert_zero "$1 frozen again" "$frozen"
}

done_pulse_case() {   # $1 name, $2 cfg
    run_case "$1" "$2" setup_quiet_ring during_one_done
    local burst after
    burst=$(count_window "$1" 18.5 15.5)
    after=$(count_window "$1" 14 0)
    [ "$burst" -ge 30 ] || fail "$1: only $burst redraws in the 3 s burst window (min 30)"
    assert_zero "$1 after" "$after"
    printf '%s: burst %d, after %d\n' "$1" "$burst" "$after" | tee -a "$OUT/rates.txt" >&2
}

PULSE_N=; BREATHE_N=; FLASH_N=; TOGGLE_N=
dispatch_case() {
    case $1 in
        quiet-ring)           steady_zero  quiet-ring           "$OUT/base.kdl"           setup_quiet_ring ;;
        beam-off)             steady_zero  beam-off             "$OUT/base.kdl"           setup_focused_quiet ;;
        focused-settled)      steady_zero  focused-settled      "$OUT/beam.kdl"           setup_focused_quiet ;;
        focused-reduced)      steady_zero  focused-reduced      "$OUT/beam-reduced.kdl"   setup_focused_quiet ;;
        focused-anim-off)     steady_zero  focused-anim-off     "$OUT/beam-anim-off.kdl"  setup_focused_quiet ;;
        focus-none-beam)      steady_zero  focus-none-beam      "$OUT/focus-none.kdl"     setup_focused_quiet ;;
        other-focused)        steady_zero  other-focused        "$OUT/beam.kdl"           setup_other_focused ;;
        toggle-control)       toggle_control_case toggle-control "$OUT/no-material.kdl"; TOGGLE_N=$STEADY_N ;;
        focus-none-toggle)    focus_toggle_case focus-none-toggle "$OUT/focus-none.kdl" "$TOGGLE_N" ;;
        beam-run)             beam_run_case beam-run "$OUT/beam.kdl" 3 ;;
        # The default response's attention light travels under pulse and breathe
        # (docs/materials/signals.md#attention-light): 96 steps per swing, so 80/s
        # under pulse, capped by the nested output's 60 Hz, and 24/s under breathe.
        # Both counts are derived from the code and not yet measured (material-ca017e);
        # flash blinks in place on the bucket clock, measured.
        demand-pulse)         steady_about demand-pulse         "$OUT/base.kdl"           "setup_demand pulse"   1200; PULSE_N=$STEADY_N ;;
        demand-pulse-focused) steady_zero  demand-pulse-focused "$OUT/base.kdl"           setup_demand_focused ;;
        demand-breathe)       steady_about demand-breathe       "$OUT/base.kdl"           "setup_demand breathe" 480; BREATHE_N=$STEADY_N ;;
        demand-flash)         steady_about demand-flash         "$OUT/base.kdl"           "setup_demand flash"   320; FLASH_N=$STEADY_N ;;
        idle-pulse)           steady_zero  idle-pulse           "$OUT/idle-5s.kdl"        "setup_demand pulse" ;;
        idle-resume)          idle_case    idle-resume          "$OUT/idle-5s.kdl"        "setup_demand pulse"   "$PULSE_N" ;;
        dpms-off-pulse)       steady_zero  dpms-off-pulse       "$OUT/base.kdl"           setup_dpms_off_pulse ;;
        ten-breathe)          steady_about ten-breathe          "$OUT/narrow.kdl"         "setup_ten breathe Breathe" "$BREATHE_N"; assert_about "ten-breathe vs one" "$STEADY_N" "$BREATHE_N" 0.10 ;;
        ten-flash)            steady_about ten-flash            "$OUT/narrow.kdl"         "setup_ten flash Flash"     "$FLASH_N";   assert_about "ten-flash vs one"   "$STEADY_N" "$FLASH_N"   0.10 ;;
        inactive-workspace)   steady_zero  inactive-workspace   "$OUT/base.kdl"           setup_inactive_workspace ;;
        hidden-tab)           steady_zero  hidden-tab           "$OUT/base.kdl"           setup_hidden_tab ;;
        offscreen-column)     steady_zero  offscreen-column     "$OUT/base.kdl"           setup_offscreen_column ;;
        motion-off)           impulse_none_case motion-off      "$OUT/motion-off.kdl"     setup_motion_off ;;
        # Reduced motion rests the default response's attention light, so no
        # motion is left to redraw: derived from the code, not yet measured
        # (material-ca017e).
        reduced-flash)        steady_zero  reduced-flash        "$OUT/reduced.kdl"        "setup_demand flash" ;;
        attention-none)       steady_zero  attention-none       "$OUT/attention-none.kdl" "setup_demand pulse" ;;
        impulse-none)         impulse_none_case impulse-none    "$OUT/impulse-none.kdl"   setup_quiet_ring ;;
        done-pulse)           done_pulse_case done-pulse        "$OUT/base.kdl" ;;
        slowdown)             steady_about slowdown             "$OUT/slowdown.kdl"       "setup_demand pulse"   "$PULSE_N"; assert_about "slowdown vs pulse" "$STEADY_N" "$PULSE_N" 0.10 ;;
        *) fail "unknown case $1" ;;
    esac
}

# --- main -------------------------------------------------------------------
build_binaries
await_load
capture_preflight headless
capture_identity --config "mode=$MODE" --config "cases=${SELECTED_CASES[*]}"
tools_ready
reserve_tracy_port
write_checker
write_all_configs
validate_all_configs
for name in "${SELECTED_CASES[@]}"; do
    dispatch_case "$name"
done
echo "cases: OK (${#SELECTED_CASES[@]} cases), rates in $OUT/rates.txt"
finish
