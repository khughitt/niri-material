"""Offline checks for the attention light's sheet: labels, clip stepping and still selection."""
import json
import tempfile
import unittest
from pathlib import Path

try:
    import numpy as np
    from PIL import Image
except ImportError as error:  # Pillow and numpy are capture-host packages
    MISSING = str(error)
else:
    MISSING = ''
    # Outside the guard: a name the script lacks is a failure, not a skip.
    from scripts.capture.attention_light_sheet import (Row, around, describe, describe_level, frame_index, levels,
                                                       stills, swing_box)

SIZE = (640, 360)
PANE = [60, 40, 520, 280]
FRAMES = 8


def row(name='default', response='', motion='Breathe', accent='#e5a33c'):
    return {'name': name, 'response': response, 'motion': motion, 'accent': accent,
            'period_ms': 4000, 'frames': FRAMES}


def blob_x(i):
    """The light's centre in frame `i`: out along the top edge and back."""
    return PANE[0] + 40 * min(i, FRAMES - i)


def write_dump(root, spec, hard=False):
    """A swing of a light on the pane's top edge: a soft blob, or a hard-ended dash."""
    folder = Path(root) / spec['name']
    folder.mkdir(parents=True)
    ys, xs = np.mgrid[0:SIZE[1], 0:SIZE[0]]
    for i in range(FRAMES):
        if hard:
            lit = ((xs >= blob_x(i)) & (xs < blob_x(i) + 30) & (ys >= PANE[1]) & (ys < PANE[1] + 2)) * 200.0
        else:
            lit = 200.0 * np.exp(-((xs - blob_x(i)) ** 2 + (ys - PANE[1]) ** 2) / (2 * 20.0 ** 2))
        pixels = np.clip(20 + lit, 0, 255).astype(np.uint8)
        Image.fromarray(np.stack([pixels] * 3, axis=2)).save(folder / f'f{i:03d}.png')
        if i == 0:  # the swing starts where the light rests
            Image.fromarray(np.stack([pixels] * 3, axis=2)).save(folder / 'rest.png')
    return Row(str(root), spec, hard)


@unittest.skipIf(MISSING, f'needs Pillow and numpy: {MISSING}')
class AttentionLightSheetTest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)

    def test_labels_decode_the_one_setting_a_row_changes(self):
        self.assertEqual(describe(row(), False),
                         'defaults: width 3 px, softness 24 px, intensity 1, travel 0.25, rate 1')
        self.assertEqual(describe(row(response='attention-softness 96'), False), 'softness 96 px')
        self.assertEqual(describe(row(response='attention-width 0; attention-softness 96'), False),
                         'no width, softness 96 px')
        self.assertEqual(describe(row(response='attention-width 2; attention-softness 2'), False),
                         'width 2 px, softness 2 px')
        self.assertEqual(describe(row(response='attention-travel 0.5'), False), 'travel 0.5 of the perimeter')
        self.assertEqual(describe(row(accent=None), False), "no accent: the key light's colour")
        self.assertEqual(describe(row(motion='Pulse'), False),
                         'defaults: width 3 px, softness 24 px, intensity 1, travel 0.25, rate 1; Pulse')
        self.assertEqual(describe(row(), True), "today's rim-orbit (Breathe), the control")

    def test_a_clip_steps_each_row_at_its_own_cadence(self):
        # 96 steps over 4 s at 24 fps, and over 1.2 s at 80 fps: one step per clip frame, none held or skipped.
        self.assertEqual([frame_index(n, 24, 4000, 96) for n in range(96)], list(range(96)))
        self.assertEqual([frame_index(n, 80, 1200, 96) for n in range(96)], list(range(96)))
        # 32 steps over 4 s hold three clip frames each; half the rate holds two.
        self.assertEqual([frame_index(n, 24, 4000, 32) for n in (0, 2, 3, 95, 96)], [0, 0, 1, 31, 0])
        self.assertEqual([frame_index(n, 24, 8000, 96) for n in (0, 1, 2, 191, 192)], [0, 0, 1, 95, 0])
        # A clip opens each row on the frame where its light ends its swing, and wraps.
        self.assertEqual([frame_index(n, 24, 4000, 32, start=30) for n in (0, 3, 6, 95)], [30, 31, 0, 29])

    def test_the_light_is_followed_to_the_end_of_its_swing(self):
        soft = write_dump(self.root / 'new', row())
        cx, cy, total, _ = soft.light(PANE)
        end = soft.swing_end(PANE)
        self.assertEqual(end, FRAMES // 2)
        self.assertAlmostEqual(cx[end], blob_x(end), delta=6)
        # The fixture's blob sits on the pane's corner, where the crop's margin cuts it.
        rx, ry = soft.rest_point(PANE)
        self.assertAlmostEqual(rx, PANE[0], delta=10)
        self.assertAlmostEqual(ry, PANE[1], delta=10)
        # A crop keeps its size and stays on the image, wherever the light is.
        self.assertEqual(around((PANE[0], PANE[1]), 432, 240, SIZE), (0, 0, 432, 240))
        self.assertEqual(around((630, 350), 144, 80, SIZE), (496, 280, 640, 360))
        self.assertEqual(around((320, 180), 144, 80, SIZE), (248, 140, 392, 220))
        # The clips' crop holds the whole swing and its rest point, with room around them.
        left, top, right, bottom = swing_box([soft], PANE, SIZE)
        self.assertLessEqual(left, PANE[0] - 40)
        self.assertGreaterEqual(right, blob_x(FRAMES // 2) + 40)
        self.assertLessEqual(top, max(PANE[1] - 48, 0))
        self.assertGreaterEqual(bottom, PANE[1] + 40)
        self.assertLess(bottom, SIZE[1])

    def test_the_sheet_marks_the_control_and_gives_every_cell_an_id(self):
        control = write_dump(self.root / 'old', row('control-breathe'), hard=True)
        default = write_dump(self.root / 'new', row())
        control.id, default.id = 'A', 'B'
        out = self.root / 'out'
        out.mkdir()
        stills([control, default], PANE, SIZE, str(out))
        with Image.open(out / 'attention-light-sheet.png') as sheet:
            self.assertEqual(sheet.size, (170 + 2 * (432 + 8) + 8, 56 + 64 + 4 * (240 + 8) + 64))
            # The control's header is gold, the other's white.
            head = np.asarray(sheet.convert('RGB').crop((170, 56, 170 + 2 * 440, 56 + 64)), dtype=int)
        gold = (np.abs(head - [0xd4, 0xa6, 0x2a]).sum(axis=2) < 30)
        self.assertGreater(gold[:, :432].sum(), 50)
        self.assertEqual(gold[:, 440:].sum(), 0)
        self.assertEqual(json.dumps(sorted(p.name for p in out.iterdir())), '["attention-light-sheet.png"]')
        # Without a control the default is the baseline, and is marked as one.
        default.baseline = True
        stills([default], PANE, SIZE, str(out))
        with Image.open(out / 'attention-light-sheet.png') as sheet:
            head = np.asarray(sheet.convert('RGB').crop((170, 56, 170 + 440, 56 + 64)), dtype=int)
        self.assertGreater((np.abs(head - [0xd4, 0xa6, 0x2a]).sum(axis=2) < 30).sum(), 50)

    def test_the_levels_strip_marks_the_unsignalled_reference(self):
        self.assertEqual(describe_level({'level': None, 'opaque': False}), 'no signal, the reference')
        self.assertEqual(describe_level({'level': 'Active', 'opaque': False}), 'Active: a third of the brightness')
        self.assertEqual(describe_level({'level': 'Notice', 'opaque': False}), 'Notice: two thirds')
        self.assertEqual(describe_level({'level': 'Demand', 'opaque': False}), 'Demand: full')
        self.assertEqual(describe_level({'level': 'Demand', 'opaque': True}),
                         'Demand, opaque window: what the window leaves')
        cases = [{'name': 'level-none', 'level': None, 'opaque': False},
                 {'name': 'level-demand', 'level': 'Demand', 'opaque': False}]
        for case in cases:
            folder = self.root / 'new' / case['name']
            folder.mkdir(parents=True)
            Image.new('RGB', SIZE, '#203040').save(folder / 'f000.png')
        out = self.root / 'out'
        out.mkdir()
        levels(str(self.root / 'new'), cases, (PANE[0], PANE[1]), SIZE, str(out))
        with Image.open(out / 'attention-light-levels.png') as strip:
            self.assertEqual(strip.size, (2 * (432 + 8) + 8, 56 + 44 + 240 + 8 + 64))
            head = np.asarray(strip.convert('RGB').crop((8, 56, 8 + 2 * 440, 56 + 44)), dtype=int)
            cell = strip.convert('RGB').getpixel((8 + 440 + 216, 56 + 44 + 120))
        gold = (np.abs(head - [0xd4, 0xa6, 0x2a]).sum(axis=2) < 30)
        self.assertGreater(gold[:, :432].sum(), 50)
        self.assertEqual(gold[:, 440:].sum(), 0)
        self.assertEqual(cell, (0x20, 0x30, 0x40))
        # A dump with no stills, such as the control's, writes no strip.
        levels(str(self.root / 'new'), [], (PANE[0], PANE[1]), SIZE, str(self.root))
        self.assertFalse((self.root / 'attention-light-levels.png').exists())


if __name__ == '__main__':
    unittest.main()
