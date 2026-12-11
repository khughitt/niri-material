#!/usr/bin/env python3
"""The owner's sheet and clips for the attention light.

Usage: attention_light_sheet.py <ATTENTION_LIGHT_DUMP dir> <out dir> [--control <dump dir>]

Reads the frames and manifest.json that `sheet_frames` in
src/tests/attention_light.rs wrote (docs/materials/signals.md#attention-light)
and writes:

  attention-light-sheet.png   stills: one column per row of the dump, the light
                              at rest, at the end of its swing along the top
                              edge, and that end again at 2x
  attention-light-levels.png  stills: the light at rest at each signal level,
                              beside the unsignalled window, and a Demand over
                              an opaque window
  attention-light-compare.mp4 the control beside the default, 1:1, 24 fps
  attention-light-variants.mp4 the Breathe variants at half size, 24 fps
  attention-light-pulse.mp4   the Pulse rows, 1:1, 80 fps

`--control` names a dump of the control rows, rendered by the same test with
ATTENTION_LIGHT_ROWS=control on the revision the sheet compares against; its
rows lead each output and are marked. Every clip steps each row at the cadence
the compositor redraws it at, so a row that looks stepped is stepped, and opens
every row at the end of its swing along the top edge, so the rows move
together. Needs
Pillow, numpy, ffmpeg and the DejaVu fonts.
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
CELL = (440, 240)      # a still's crop, px at 1:1
HEAD_W, PAD = 170, 8
LEVELS_QUESTION = 'Attention light at rest: what does a window show at each signal level, and over an opaque window?'
QUESTION = 'Attention light: is a soft travelling light better than the edge-at-a-time glint, and at which softness, brightness, travel and rate?'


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
    """A row's label: what was set, decoded, with the defaults named."""
    if control:
        return f"today's rim-orbit ({row['motion']}), the control"
    keys = {'attention-softness': 'softness {} px', 'attention-intensity': 'intensity {}',
            'attention-travel': 'travel {} of the perimeter', 'attention-rate': 'rate {}'}
    parts = [fmt.format(row['response'].split()[1]) for key, fmt in keys.items()
             if row['response'].startswith(key)]
    if row['accent'] is None:
        parts.append("no accent: the key light's white")
    if not parts:
        parts = ['defaults: softness 48 px, intensity 1, travel 0.25, rate 1']
    if row['motion'] != 'Breathe':
        parts.append(row['motion'])
    return '; '.join(parts)


def describe_level(case):
    """A level still's label: the level, and what it does to the light."""
    if case['level'] is None:
        return 'no signal, the reference'
    if case['opaque']:
        return f"{case['level']}, opaque window: the bevel only"
    share = {'Active': 'a third of the brightness', 'Notice': 'two thirds', 'Demand': 'full'}
    return f"{case['level']}: {share[case['level']]}"


class Row:
    def __init__(self, dump, row, control):
        self.dir = os.path.join(dump, row['name'])
        self.name, self.control = row['name'], control
        self.period_ms, self.frames, self.motion = row['period_ms'], row['frames'], row['motion']
        self.label = describe(row, control)
        self.id = ''

    def frame(self, i):
        return Image.open(os.path.join(self.dir, f'f{i:03d}.png')).convert('RGB')

    def light(self, pane):
        """What moves over the swing: each frame less the darkest value every
        pixel takes, as a stack over the pane and its margin, with its
        brightness-weighted centre and its total per frame."""
        x, y, w, h = pane
        box = (x - MARGIN, y - MARGIN, x + w + MARGIN, y + h + MARGIN)
        stack = np.stack([np.asarray(self.frame(i).crop(box), dtype=np.float32).sum(axis=2)
                          for i in range(self.frames)])
        moving = stack - stack.min(axis=0)
        ys, xs = np.mgrid[0:moving.shape[1], 0:moving.shape[2]]
        total = moving.sum(axis=(1, 2))
        if not (total > 0).any():
            sys.exit(f'{self.name}: nothing moves over the swing')
        safe = np.where(total > 0, total, 1)
        cx = (moving * xs).sum(axis=(1, 2)) / safe + box[0]
        cy = (moving * ys).sum(axis=(1, 2)) / safe + box[1]
        return cx, cy, total, moving

    def swing_end(self, pane):
        """The frame in which the light is furthest along the top edge. Every
        window swings on its own phase, so clips open each row here."""
        cx, _, total, _ = self.light(pane)
        return int(np.argmax(np.where(total > 0.25 * total.max(), cx, -np.inf)))


def load(dump, control):
    with open(os.path.join(dump, 'manifest.json')) as f:
        manifest = json.load(f)
    return manifest, [Row(dump, row, control) for row in manifest['rows']]


def clamp(v, lo, hi):
    return max(lo, min(hi, v))


def right_end(moving, band):
    """Where the light stops along the top edge: the rightmost column, in the
    stack's own pixels, still above a tenth of the brightest column of the top
    `band` rows."""
    columns = moving[:band].sum(axis=0)
    return int(np.flatnonzero(columns > 0.1 * columns.max())[-1])


def stills(rows, pane, size, out):
    x, y = pane[:2]
    cw, ch = CELL
    title_h, col_h, legend_h = 56, 64, 64
    sheet_w = HEAD_W + len(rows) * (cw + PAD) + PAD
    sheet_h = title_h + col_h + 3 * (ch + PAD) + legend_h
    sheet = Image.new('RGB', (sheet_w, sheet_h), BG)
    draw = ImageDraw.Draw(sheet)
    draw.text((sheet_w // 2, title_h // 2), QUESTION, font=font(19, True), fill=TEXT, anchor='mm')
    heads = ['at rest:\nthe corner the key\nlight strikes', 'at the end of its\nswing along the\ntop edge',
             'where it stops,\n2x: a hard end\nor a fade']
    for r, text in enumerate(heads):
        draw.multiline_text((HEAD_W // 2, title_h + col_h + r * (ch + PAD) + ch // 2), text,
                            font=font(14), fill=DIM, anchor='mm', align='center')
    for c, row in enumerate(rows):
        left = HEAD_W + c * (cw + PAD)
        colour = GOLD if row.control else TEXT
        draw.text((left + cw // 2, title_h + 18), f'{row.id}  {"CONTROL" if row.control else row.name}',
                  font=font(16, True), fill=colour, anchor='mm')
        draw.text((left + cw // 2, title_h + 44), row.label, font=font(12), fill=colour, anchor='mm')
        cx, cy, total, moving = row.light(pane)
        lit = total > 0.25 * total.max()
        rest = int(np.argmin(np.where(lit, np.hypot(cx - x, cy - y), np.inf)))
        end = row.swing_end(pane)
        corner = (x - MARGIN, y - MARGIN, x - MARGIN + cw, y - MARGIN + ch)
        ex = clamp(int(cx[end]) - cw // 2, x - MARGIN, size[0] - cw)
        along = (ex, y - MARGIN, ex + cw, y - MARGIN + ch)
        stop = x - MARGIN + right_end(moving[end], MARGIN + ch // 4)
        zx = clamp(stop - cw // 4, x - MARGIN, size[0] - cw // 2)
        zoom = (zx, y - MARGIN, zx + cw // 2, y - MARGIN + ch // 2)
        cells = [row.frame(rest).crop(corner), row.frame(end).crop(along),
                 row.frame(end).crop(zoom).resize((cw, ch), Image.Resampling.NEAREST)]
        for r, cell in enumerate(cells):
            top = title_h + col_h + r * (ch + PAD)
            sheet.paste(cell, (left, top))
            draw.text((left + 6, top + ch - 6), f'{row.id}{r + 1}', font=font(13, True), fill=TEXT,
                      anchor='ls', stroke_width=2, stroke_fill='#000000')
    legend = ('Look at how the light stops along the edge (row 3 enlarges the point where it falls to a tenth), how far it reaches into the '
              'glass, and whether its brightness suits a window asking for attention. Column A is the control, the '
              'build before this change. Every other column changes one setting from B, the proposed default. '
              'G, half the rate, is in the clips only, and so is how far the light travels: row 2 follows it. Rows 1 and 2 are 1:1; a Demand signal '
              'with an amber accent on Prism\'s unfocused terminal glass. Lower levels and an opaque window: attention-light-levels.png.')
    draw.multiline_text((sheet_w // 2, sheet_h - legend_h // 2), wrap(legend, 240), font=font(13), fill=DIM,
                        anchor='mm', align='center')
    sheet.save(os.path.join(out, 'attention-light-sheet.png'))


def levels(dump, cases, pane, out):
    """The standing light by level: the corner the key light strikes, one cell
    per still of the dump, the unsignalled window marked as the reference."""
    if not cases:
        return
    x, y = pane[:2]
    cw, ch = CELL
    title_h, col_h, legend_h = 56, 44, 64
    strip_w = len(cases) * (cw + PAD) + PAD
    strip = Image.new('RGB', (strip_w, title_h + col_h + ch + PAD + legend_h), BG)
    draw = ImageDraw.Draw(strip)
    draw.text((strip_w // 2, title_h // 2), LEVELS_QUESTION, font=font(17, True), fill=TEXT, anchor='mm')
    corner = (x - MARGIN, y - MARGIN, x - MARGIN + cw, y - MARGIN + ch)
    for c, case in enumerate(cases):
        left = PAD + c * (cw + PAD)
        colour = GOLD if case['level'] is None else TEXT
        draw.text((left + cw // 2, title_h + col_h // 2), f'L{c + 1}  {describe_level(case)}',
                  font=font(15, True), fill=colour, anchor='mm')
        with Image.open(os.path.join(dump, case['name'], 'f000.png')) as frame:
            strip.paste(frame.convert('RGB').crop(corner), (left, title_h + col_h))
    legend = ('A window whose signal holds still (a static motion, or any motion once input has been idle) keeps this '
              'glow at the corner the key light strikes, for as long as the signal lasts. Look at whether Active and '
              'Notice are welcome as a standing mark, and whether the bevel alone is enough over an opaque window. '
              '1:1, the proposed defaults, an amber accent, the sheet\'s terminal glass; the window is translucent in every cell but the last.')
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


def clip(rows, pane, out, name, fps, seconds, scale, columns, note):
    """One looping grid of the rows' panes, each stepped at its own cadence."""
    x, y, w, h = pane
    box = (x - MARGIN, y - MARGIN, x + w + MARGIN, y + h + MARGIN)
    tw, th = int((box[2] - box[0]) * scale), int((box[3] - box[1]) * scale)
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
        colour = GOLD if row.control else TEXT
        draw.text((left + tw // 2, top + label_h // 2), f'{row.id}  {row.label}', font=font(13, True),
                  fill=colour, anchor='mm')
    starts = {row.name: row.swing_end(pane) for row in rows}
    cache = {}

    def tile(row, i):
        if (row.name, i) not in cache:
            image = row.frame(i).crop(box)
            cache[row.name, i] = image if scale == 1 else image.resize((tw, th), Image.Resampling.LANCZOS)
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
    still_rows = [r for r in breathe if r.period_ms == 4000]
    stills(still_rows, pane, size, args.out)
    levels(args.dump, manifest.get('levels', []), pane, args.out)
    default = [r for r in breathe if r.name == 'default']
    controls = [r for r in breathe if r.control]
    clip(controls + default, pane, args.out, 'attention-light-compare.mp4', 24, 8, 1, 2,
         'Attention light, Breathe: the control beside the proposed default, 1:1, at each one\'s own redraw steps')
    clip([r for r in breathe if not r.control], pane, args.out, 'attention-light-variants.mp4', 24, 8, 0.5, 4,
         'Attention light, Breathe: one setting changed from the default per tile, half size')
    if pulse:
        clip(pulse, pane, args.out, 'attention-light-pulse.mp4', 80, 4.8, 1, 2,
             'Attention light, Pulse (1.2 s): 80 fps, each tile at its own redraw steps')
    print(f'sheet and clips in {args.out}')


if __name__ == '__main__':
    main()
