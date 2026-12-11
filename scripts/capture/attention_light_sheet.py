#!/usr/bin/env python3
"""The owner's sheet and clips for the attention light.

Usage: attention_light_sheet.py <ATTENTION_LIGHT_DUMP dir> <out dir> [--control <dump dir>]

Reads the frames, rest stills and manifest.json that `sheet_frames` in
src/tests/attention_light.rs wrote (docs/materials/signals.md#attention-light)
and writes:

  attention-light-sheet.png    stills: one column per Breathe row of the dump,
                               the light at rest and at the end of its swing,
                               each at real size and enlarged 3x
  attention-light-levels.png   stills: the light at rest at each signal level,
                               beside the unsignalled window, and a Demand over
                               an opaque window
  attention-light-variants.mp4 every Breathe row, 1:1, cropped to the stretch
                               of rim the light travels, 24 fps
  attention-light-compare.mp4  with --control: the control beside the default,
                               the whole pane, 1:1, 24 fps
  attention-light-pulse.mp4    the Pulse rows, the whole pane, 1:1, 80 fps

`--control` names a dump of the control rows, rendered by the same test with
ATTENTION_LIGHT_ROWS=control on the revision the sheet compares against; its
rows lead each output and are marked. Without one, the dump's `default` row is
the marked baseline. Every crop follows the light, wherever the key light
rests it. Every clip steps each row at the cadence the compositor redraws it
at, so a row that looks stepped is stepped, and opens every row at the same
end of its swing, so the rows move together. Needs Pillow, numpy, ffmpeg and
the DejaVu fonts.
"""
import argparse
import json
import os
import string
import subprocess
import sys
import tempfile

import numpy as np
from PIL import Image, ImageDraw, ImageFont

FONTS = '/usr/share/fonts/TTF'
GOLD, TEXT, DIM, BG = '#d4a62a', '#ffffff', '#cccccc', '#1e1e1e'
MARGIN = 16            # backdrop kept around the pane in a crop, px
CELL = (432, 240)      # a still's cell, px: a 1:1 crop, or a third of it enlarged 3x
HEAD_W, PAD = 170, 8
LEVELS_QUESTION = 'Attention light at rest: what does a window show at each signal level, and over an opaque window?'
QUESTION = 'Attention light: which light should mark a window that asks for attention, how long along the rim and how wide across it?'
DEFAULTS = 'defaults: width 3 px, softness 24 px, intensity 1, travel 0.25, rate 1'


def font(size, bold=False):
    name = 'DejaVuSans-Bold.ttf' if bold else 'DejaVuSans.ttf'
    return ImageFont.truetype(os.path.join(FONTS, name), size)


def frame_index(n, fps, period_ms, frames, start=0):
    """The frame a row shows in clip frame `n` at `fps`: its swing repeats
    every `period_ms` and is recorded as `frames` equal steps, of which the
    clip opens on `start`. Whole-number arithmetic: a clip time rounded to the
    millisecond holds one step and skips another."""
    return (start + n * 1000 * frames // (fps * period_ms)) % frames


def describe(row, control):
    """A row's label: each key it sets, decoded, with the defaults named."""
    if control:
        return f"today's rim-orbit ({row['motion']}), the control"
    keys = {'attention-width': 'width {} px', 'attention-softness': 'softness {} px',
            'attention-intensity': 'intensity {}', 'attention-travel': 'travel {} of the perimeter',
            'attention-rate': 'rate {}'}
    sets = dict(line.split() for line in row['response'].split(';') if line.strip())
    parts = [fmt.format(sets[key]) for key, fmt in keys.items() if key in sets]
    if sets.get('attention-width') == '0':
        parts[0] = 'no width'
    if row['accent'] is None:
        parts.append("no accent: the key light's colour")
    text = ', '.join(parts) or DEFAULTS
    return text if row['motion'] == 'Breathe' else f"{text}; {row['motion']}"


def describe_level(case):
    """A level still's label: the level, and what it does to the light."""
    if case['level'] is None:
        return 'no signal, the reference'
    if case['opaque']:
        return f"{case['level']}, opaque window: what the window leaves"
    share = {'Active': 'a third of the brightness', 'Notice': 'two thirds', 'Demand': 'full'}
    return f"{case['level']}: {share[case['level']]}"


class Row:
    def __init__(self, dump, row, control):
        self.dir = os.path.join(dump, row['name'])
        self.name, self.control = row['name'], control
        self.baseline = control
        self.period_ms, self.frames, self.motion = row['period_ms'], row['frames'], row['motion']
        self.label = describe(row, control)
        self.id = ''

    def frame(self, i):
        return Image.open(os.path.join(self.dir, f'f{i:03d}.png')).convert('RGB')

    def rest(self):
        """The same window with its signal holding still."""
        return Image.open(os.path.join(self.dir, 'rest.png')).convert('RGB')

    def _stack(self, pane):
        x, y, w, h = pane
        box = (x - MARGIN, y - MARGIN, x + w + MARGIN, y + h + MARGIN)
        stack = np.stack([np.asarray(self.frame(i).crop(box), dtype=np.float32).sum(axis=2)
                          for i in range(self.frames)])
        return box, stack

    def light(self, pane):
        """What moves over the swing: each frame less the darkest value every
        pixel takes, as a stack over the pane and its margin, with its
        brightness-weighted centre and its total per frame."""
        box, stack = self._stack(pane)
        moving = stack - stack.min(axis=0)
        cx, cy, total = centroids(moving, box)
        if not (total > 0).any():
            sys.exit(f'{self.name}: nothing moves over the swing')
        return cx, cy, total, moving

    def rest_point(self, pane):
        """Where the light rests: the centre of what the still shows over the
        darkest value every pixel takes during the swing."""
        box, stack = self._stack(pane)
        still = np.asarray(self.rest().crop(box), dtype=np.float32).sum(axis=2)
        cx, cy, total = centroids(np.clip(still - stack.min(axis=0), 0, None)[None], box)
        if total[0] <= 0:
            sys.exit(f'{self.name}: the rest still shows no light')
        return float(cx[0]), float(cy[0])

    def swing_end(self, pane):
        """The frame in which the light is furthest toward the top right. Every
        window swings on its own phase, so clips open each row here."""
        cx, cy, total, _ = self.light(pane)
        return int(np.argmax(np.where(total > 0.25 * total.max(), cx - cy, -np.inf)))


def centroids(moving, box):
    """The brightness-weighted centre of each layer of `moving`, in image
    pixels, and each layer's total."""
    ys, xs = np.mgrid[0:moving.shape[1], 0:moving.shape[2]]
    total = moving.sum(axis=(1, 2))
    safe = np.where(total > 0, total, 1)
    return (moving * xs).sum(axis=(1, 2)) / safe + box[0], (moving * ys).sum(axis=(1, 2)) / safe + box[1], total


def load(dump, control):
    with open(os.path.join(dump, 'manifest.json')) as f:
        manifest = json.load(f)
    return manifest, [Row(dump, row, control) for row in manifest['rows']]


def around(point, w, h, size):
    """A `w` by `h` box centred on `point`, moved to stay on an image of `size`."""
    left = max(0, min(size[0] - w, int(round(point[0])) - w // 2))
    top = max(0, min(size[1] - h, int(round(point[1])) - h // 2))
    return left, top, left + w, top + h


def swing_box(rows, pane, size, pad=48):
    """The stretch of rim the rows' lights travel, with `pad` around it: one
    box for every row, so a clip's tiles line up."""
    xs, ys = [], []
    for row in rows:
        cx, cy, total, _ = row.light(pane)
        lit = total > 0.25 * total.max()
        rx, ry = row.rest_point(pane)
        xs += [cx[lit].min(), cx[lit].max(), rx]
        ys += [cy[lit].min(), cy[lit].max(), ry]
    return (max(0, int(min(xs)) - pad), max(0, int(min(ys)) - pad),
            min(size[0], int(max(xs)) + pad), min(size[1], int(max(ys)) + pad))


def stills(rows, pane, size, out):
    cw, ch = CELL
    title_h, col_h, legend_h = 56, 64, 64
    heads = ['at rest, real size:\nwhere the key light\nstrikes the rim', 'at rest, 3x',
             'at the end of its\nswing, real size', 'at the end of its\nswing, 3x']
    sheet_w = HEAD_W + len(rows) * (cw + PAD) + PAD
    sheet_h = title_h + col_h + len(heads) * (ch + PAD) + legend_h
    sheet = Image.new('RGB', (sheet_w, sheet_h), BG)
    draw = ImageDraw.Draw(sheet)
    draw.text((sheet_w // 2, title_h // 2), QUESTION, font=font(19, True), fill=TEXT, anchor='mm')
    for r, text in enumerate(heads):
        draw.multiline_text((HEAD_W // 2, title_h + col_h + r * (ch + PAD) + ch // 2), text,
                            font=font(14), fill=DIM, anchor='mm', align='center')
    for c, row in enumerate(rows):
        left = HEAD_W + c * (cw + PAD)
        colour = GOLD if row.baseline else TEXT
        name = 'CONTROL' if row.control else f'{row.name}, the BASELINE' if row.baseline else row.name
        draw.text((left + cw // 2, title_h + 18), f'{row.id}  {name}', font=font(16, True), fill=colour, anchor='mm')
        draw.text((left + cw // 2, title_h + 44), row.label, font=font(12), fill=colour, anchor='mm')
        cx, cy, _, _ = row.light(pane)
        end = row.swing_end(pane)
        cells = []
        for image, point in ((row.rest(), row.rest_point(pane)), (row.frame(end), (cx[end], cy[end]))):
            cells.append(image.crop(around(point, cw, ch, size)))
            cells.append(image.crop(around(point, cw // 3, ch // 3, size)).resize((cw, ch), Image.Resampling.NEAREST))
        for r, cell in enumerate(cells):
            top = title_h + col_h + r * (ch + PAD)
            sheet.paste(cell, (left, top))
            draw.text((left + 6, top + ch - 6), f'{row.id}{r + 1}', font=font(13, True), fill=TEXT,
                      anchor='ls', stroke_width=2, stroke_fill='#000000')
    legend = ('Softness is the light\'s radius along the rim. Width is its radius across the rim, centred on the rim\'s middle and never more than '
              'a sixth of the rim (2.33 px on this sheet\'s 14 px rim, whatever a label asks beyond that), so the light touches neither the outer edge nor the glass face; "no width" is full across the rim and is '
              'cut at the outer edge. Look at whether the light reads as soft at real size, and whether any edge of it is cut. The gold column is '
              'the baseline; every other column sets only what its label names. A Demand signal with an amber accent on Prism\'s unfocused '
              'terminal glass; rows 1 and 3 are 1:1. How it moves: attention-light-variants.mp4.')
    draw.multiline_text((sheet_w // 2, sheet_h - legend_h // 2), wrap(legend, 240), font=font(13), fill=DIM,
                        anchor='mm', align='center')
    sheet.save(os.path.join(out, 'attention-light-sheet.png'))


def levels(dump, cases, centre, size, out):
    """The standing light by level: a 1:1 crop about `centre`, where the light
    rests, one cell per still of the dump, the unsignalled window marked as the
    reference."""
    if not cases:
        return
    cw, ch = CELL
    title_h, col_h, legend_h = 56, 44, 64
    strip_w = len(cases) * (cw + PAD) + PAD
    strip = Image.new('RGB', (strip_w, title_h + col_h + ch + PAD + legend_h), BG)
    draw = ImageDraw.Draw(strip)
    draw.text((strip_w // 2, title_h // 2), LEVELS_QUESTION, font=font(17, True), fill=TEXT, anchor='mm')
    corner = around(centre, cw, ch, size)
    for c, case in enumerate(cases):
        left = PAD + c * (cw + PAD)
        colour = GOLD if case['level'] is None else TEXT
        draw.text((left + cw // 2, title_h + col_h // 2), f'L{c + 1}  {describe_level(case)}',
                  font=font(15, True), fill=colour, anchor='mm')
        with Image.open(os.path.join(dump, case['name'], 'f000.png')) as frame:
            strip.paste(frame.convert('RGB').crop(corner), (left, title_h + col_h))
    legend = ('A window whose signal holds still (a static motion, or any motion once input has been idle) keeps this '
              'light where the key light strikes the rim, for as long as the signal lasts. Look at whether Active and '
              'Notice are welcome as a standing mark, and at how much of the light an opaque window leaves where it covers the rim. '
              '1:1, the defaults, an amber accent, the sheet\'s terminal glass; the window is translucent in every cell but the last.')
    draw.multiline_text((strip_w // 2, strip.height - legend_h // 2), wrap(legend, strip_w // 8), font=font(13),
                        fill=DIM, anchor='mm', align='center')
    strip.save(os.path.join(out, 'attention-light-levels.png'))


def wrap(text, width):
    lines, line = [], ''
    for word in text.split():
        if len(line) + len(word) + 1 > width:
            lines.append(line)
            line = word
        else:
            line = f'{line} {word}'.strip()
    return '\n'.join(lines + [line])


def clip(rows, pane, box, out, name, fps, seconds, columns, note):
    """One looping grid of the rows' `box`, 1:1, each stepped at its own cadence."""
    tw, th = box[2] - box[0], box[3] - box[1]
    label_h, title_h = 40, 44
    lines = -(-len(rows) // columns)
    gw = columns * (tw + PAD) + PAD
    gh = title_h + lines * (th + label_h + PAD)
    gw, gh = gw + gw % 2, gh + gh % 2
    base = Image.new('RGB', (gw, gh), BG)
    draw = ImageDraw.Draw(base)
    draw.text((gw // 2, title_h // 2), note, font=font(15, True), fill=TEXT, anchor='mm')
    for k, row in enumerate(rows):
        left, top = PAD + (k % columns) * (tw + PAD), title_h + (k // columns) * (th + label_h + PAD)
        colour = GOLD if row.baseline else TEXT
        text = f'{row.id}  {row.label}'
        size = next(n for n in (13, 12, 11, 10, 9) if n == 9 or draw.textlength(text, font=font(n, True)) <= tw)
        draw.text((left + tw // 2, top + label_h // 2), text, font=font(size, True), fill=colour, anchor='mm')
    starts = {row.name: row.swing_end(pane) for row in rows}
    cache = {}

    def tile(row, i):
        if (row.name, i) not in cache:
            cache[row.name, i] = row.frame(i).crop(box)
        return cache[row.name, i]

    with tempfile.TemporaryDirectory() as tmp:
        for n in range(int(fps * seconds)):
            grid = base.copy()
            for k, row in enumerate(rows):
                left, top = PAD + (k % columns) * (tw + PAD), title_h + (k // columns) * (th + label_h + PAD)
                step = frame_index(n, fps, row.period_ms, row.frames, starts[row.name])
                grid.paste(tile(row, step), (left, top + label_h))
            grid.save(os.path.join(tmp, f'{n:05d}.png'))
        subprocess.run(['ffmpeg', '-loglevel', 'error', '-y', '-framerate', str(fps),
                        '-i', os.path.join(tmp, '%05d.png'), '-c:v', 'libx264', '-preset', 'slow',
                        '-crf', '12', '-pix_fmt', 'yuv420p', os.path.join(out, name)], check=True)


def main():
    parser = argparse.ArgumentParser(description=(__doc__ or '').split('\n')[0])
    parser.add_argument('dump')
    parser.add_argument('out')
    parser.add_argument('--control')
    args = parser.parse_args()
    manifest, rows = load(args.dump, False)
    if args.control:
        control_manifest, control_rows = load(args.control, True)
        if control_manifest['pane'] != manifest['pane'] or control_manifest['size'] != manifest['size']:
            sys.exit('the control dump renders a different pane')
        rows = control_rows + rows
    pane, size = manifest['pane'], manifest['size']
    os.makedirs(args.out, exist_ok=True)
    breathe = [r for r in rows if r.motion == 'Breathe']
    pulse = [r for r in rows if r.motion == 'Pulse']
    for row, letter in zip(breathe + pulse, string.ascii_uppercase):
        row.id = letter
    default = [r for r in breathe if r.name == 'default']
    controls = [r for r in breathe if r.control]
    if not args.control:
        for row in default:
            row.baseline = True
    stills([r for r in breathe if r.period_ms == 4000], pane, size, args.out)
    resting = (default or breathe)[0].rest_point(pane)
    levels(args.dump, manifest.get('levels', []), resting, size, args.out)
    whole = (pane[0] - MARGIN, pane[1] - MARGIN, pane[0] + pane[2] + MARGIN, pane[1] + pane[3] + MARGIN)
    ours = [r for r in breathe if not r.control]
    clip(ours, pane, swing_box(ours, pane, size), args.out, 'attention-light-variants.mp4', 24, 8, 4,
         'Attention light, Breathe: one tile per column of the sheet, 1:1, the stretch of rim the light travels')
    if controls:
        clip(controls + default, pane, whole, args.out, 'attention-light-compare.mp4', 24, 8, 2,
             'Attention light, Breathe: the control beside the default, 1:1, at each one\'s own redraw steps')
    if pulse:
        clip(pulse, pane, whole, args.out, 'attention-light-pulse.mp4', 80, 4.8, 2,
             'Attention light, Pulse (1.2 s): 80 fps, each tile at its own redraw steps')
    print(f'sheet and clips in {args.out}')


if __name__ == '__main__':
    main()
