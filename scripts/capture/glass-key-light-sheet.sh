#!/usr/bin/env bash
# Key-light contact sheet, for judging by eye whether a coloured, directed key
# light gives a look worth keeping: the probe's top-left and bottom-right
# corners over a real wallpaper, for key-light-azimuth {315, 270, 90, 180}
# crossed with key-light-color {white, warm sun, lantern amber}, on two looks
# pinned from Prism's focused and unfocused terminal glass. White from 315 is
# today's light and the sheet's control (docs/materials/glass-optics.md#key-light).
#
# Env: OUT (fresh artifact dir), NIRI_MATERIAL_WORK_ROOT, CAPTURE_TASK (task id
# authorizing this run), SHEET_WALL (wallpaper image; the owner's current one),
# SHEET_PILOT=1 for the control and one lit cell to check the crops before the
# full run, SHEET_BASE_NIRI (optional: a niri built before the key light
# existed; its render of each look must equal the control cell byte for byte).
set -eu
: "${CAPTURE_TASK:?task id authorizing this run}"
: "${SHEET_WALL:?wallpaper image to put behind the glass}"
HERE=$(dirname "$(readlink -f "$0")")
. "$HERE/glass-optic-smoke-lib.sh"
[ -r "$SHEET_WALL" ] || fail "SHEET_WALL is not a readable file: $SHEET_WALL"
BASE_NIRI=${SHEET_BASE_NIRI:-}
[ -z "$BASE_NIRI" ] || [ -x "$BASE_NIRI" ] || fail "SHEET_BASE_NIRI is not executable: $BASE_NIRI"
build_binaries
capture_preflight pixels
capture_identity --input "$SHEET_WALL" ${BASE_NIRI:+--input "$BASE_NIRI"} \
    --config preset=glass-key-light-sheet --config output=1280x720 --config scale=1 --config vrr=off
calibrate_probe_rect "$NIRI" 0
WALL=$OUT/wall.png
magick "$SHEET_WALL" -resize 1280x720^ -gravity center -extent 1280x720 "$WALL"

# The looks, pinned from Prism's terminal glass on 2026-12-11, without grain,
# blur or the ring.
declare -A LOOK=(
    [focused]=$'ior 1.04\nthickness 82.9\nattenuation-color "#152F30"\nattenuation-distance 27\nchromatic-aberration 0.52\ndistortion 0 scale=0.03\nreflection 0.04\nedge-highlight 0.33\nbevel 14\nbevel-profile 1.4\noffset-x -4\noffset-y -8'
    [unfocused]=$'ior 1\nthickness 59.7\nattenuation-color "#0C1314"\nattenuation-distance 45\nchromatic-aberration 0.46\ndistortion 0 scale=0.62\nroughness 0.02\nreflection 0.02\nedge-highlight 0.18\nbevel 14\nbevel-profile 1.4\noffset-x -4\noffset-y -8'
)
# Colours by row, azimuths by column. The first of each is neutral.
COLOR_NAMES=("white (today)" "warm sun" "lantern amber")
COLORS=("#ffffff" "#ffd9a0" "#ff9a3c")
AZIMUTH_NAMES=("315: top left (today)" "135: bottom right" "270: from the left" "90: from the right" "180: from below")
AZIMUTHS=(315 135 270 90 180)
CROP=110; MARGIN=24; ZOOM=2
BG='#1b1b1f'; FG='#e6e6e6'

# Both corners of the probe window, side by side, each screen pixel drawn
# ZOOM x ZOOM: the lit line is one or two pixels wide.
corners() {   # $1 capture name, $2 cell id
    local tl br
    tl="${CROP}x${CROP}+$((PX > MARGIN ? PX - MARGIN : 0))+$((PY > MARGIN ? PY - MARGIN : 0))"
    br="${CROP}x${CROP}+$((PX + PW - CROP + MARGIN))+$((PY + PH - CROP + MARGIN))"
    magick \( "$OUT/$1.png" -crop "$tl" +repage -filter point -resize "$((ZOOM * 100))%" \) \
        \( -size "6x$((ZOOM * CROP))" "xc:$BG" \) \
        \( "$OUT/$1.png" -crop "$br" +repage -filter point -resize "$((ZOOM * 100))%" \) +append \
        -gravity southwest -pointsize 13 -fill white -undercolor '#000000a0' -annotate +4+3 " $2 " \
        "$OUT/cell-$1.png" || fail "crop $1 failed"
}
cell() {   # $1 name, $2 cell id, $3 glass lines, $4 niri
    GLASS_EXTRA=$3
    write_config "$OUT/$1.kdl"
    start_nested "$4" "$OUT/$1.kdl"
    spawn_probe "$4" "$IDLE"
    sleep 2
    probe_rect "$4"
    shot "$4" "$1"
    corners "$1" "$2"
    stop_nested
}
label() {   # $1 width, $2 height, $3 point size, $4 text, $5 file
    magick -size "${1}x${2}" -background "$BG" -fill "$FG" -gravity center -pointsize "$3" \
        caption:"$4" "$5" || fail "label $5 failed"
}

if [ "${SHEET_PILOT:-0}" = 1 ]; then
    LOOKS=(focused); ROWS_USED=(0 2); COLS_USED=(0 3)
else
    LOOKS=(focused unfocused); ROWS_USED=(0 1 2); COLS_USED=(0 1 2 3 4)
fi
CELL_W=$((2 * ZOOM * CROP + 6)); CELL_H=$((ZOOM * CROP)); HEAD_W=210
header=("$OUT/corner.png")
label "$HEAD_W" 44 13 "rows: colour, columns: azimuth" "$OUT/corner.png"
for c in "${COLS_USED[@]}"; do
    label "$CELL_W" 44 15 "$((c + 1))   ${AZIMUTH_NAMES[$c]}" "$OUT/col-$c.png"
    header+=("$OUT/col-$c.png")
done
magick "${header[@]}" +append "$OUT/row-header.png"
rows=("$OUT/row-header.png")
letter=0
for look in "${LOOKS[@]}"; do
    for r in "${ROWS_USED[@]}"; do
        id=$(printf "\\x$(printf %x $((65 + letter)))"); letter=$((letter + 1))
        label "$HEAD_W" "$CELL_H" 15 "$id   $look glass\n${COLOR_NAMES[$r]}\n${COLORS[$r]}" "$OUT/head-$look-$r.png"
        row=("$OUT/head-$look-$r.png")
        for c in "${COLS_USED[@]}"; do
            name="$look-c$r-a${AZIMUTHS[$c]}"
            glass=${LOOK[$look]}
            # The control omits both nodes, so a build from before them can render it too.
            if [ "$r" != 0 ] || [ "$c" != 0 ]; then
                glass+=$'\n'"key-light-color \"${COLORS[$r]}\""$'\n'"key-light-azimuth ${AZIMUTHS[$c]}"
            fi
            tag="$id$((c + 1))"
            [ "$r" = 0 ] && [ "$c" = 0 ] && tag+=" control"
            cell "$name" "$tag" "$glass" "$NIRI"
            row+=("$OUT/cell-$name.png")
        done
        magick "${row[@]}" +append "$OUT/row-$look-$r.png"
        rows+=("$OUT/row-$look-$r.png")
    done
    if [ -n "$BASE_NIRI" ]; then
        cell "$look-base" base "${LOOK[$look]}" "$BASE_NIRI"
        ae "$OUT/$look-base.png" "$OUT/$look-c0-a315.png"
        assert_zero "$look control against the base build" "$METRIC"
        metric "$look-control-vs-base-ae" "$METRIC"
    fi
done
SHEET_W=$((HEAD_W + ${#COLS_USED[@]} * CELL_W))
label "$SHEET_W" 56 20 "Key light ($CAPTURE_TASK): does a coloured light from another side give a look worth keeping?" "$OUT/title.png"
label "$SHEET_W" 104 14 "Each cell shows the window's top-left corner (left half) and bottom-right corner (right half), enlarged 2x without smoothing. Look at which side carries the bevel's bright line and highlight, and at its colour. A light square to an edge (270, 90, 180) draws a hard line along that whole edge. A diagonal one (315, 135) lights only its corner, and the line is already gone about 10 degrees off square. A1 and D1 are today's light, the control: white, from the top left. Rows are the light's colour on each glass, columns the side it comes from in degrees clockwise from up. Glass pinned from Prism's terminal materials on 2026-12-11, without grain, blur or ring." "$OUT/legend.png"
magick "$OUT/title.png" "${rows[@]}" "$OUT/legend.png" -background "$BG" -append "$OUT/glass-key-light-sheet.png"
echo "sheet: $OUT/glass-key-light-sheet.png"
finish
