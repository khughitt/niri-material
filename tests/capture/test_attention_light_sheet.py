"""Offline checks for the attention light's sheet: labels, clip stepping and still selection."""
import json
import tempfile
import unittest
from pathlib import Path

try:
    import numpy as np
    from PIL import Image

    from scripts.capture.attention_light_sheet import Row, describe, frame_index, right_end, stills
except ImportError as error:  # Pillow and numpy are capture-host packages
    MISSING = str(error)
else:
    MISSING = ''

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
    """A swing of a light on the pane's top edge: a soft blob, or a hard-ended bar."""
    folder = Path(root) / spec['name']
    folder.mkdir(parents=True)
    ys, xs = np.mgrid[0:SIZE[1], 0:SIZE[0]]
    for i in range(FRAMES):
        if hard:
            lit = ((xs >= PANE[0]) & (xs < blob_x(i) + 30) & (ys >= PANE[1]) & (ys < PANE[1] + 2)) * 200.0
        else:
            lit = 200.0 * np.exp(-((xs - blob_x(i)) ** 2 + (ys - PANE[1]) ** 2) / (2 * 20.0 ** 2))
        pixels = np.clip(20 + lit, 0, 255).astype(np.uint8)
        Image.fromarray(np.stack([pixels] * 3, axis=2)).save(folder / f'f{i:03d}.png')
    return Row(str(root), spec, hard)


@unittest.skipIf(MISSING, f'needs Pillow and numpy: {MISSING}')
class AttentionLightSheetTest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)

    def test_labels_decode_the_one_setting_a_row_changes(self):
        self.assertEqual(describe(row(), False), 'defaults: softness 48 px, intensity 1, travel 0.25, rate 1')
        self.assertEqual(describe(row(response='attention-softness 96'), False), 'softness 96 px')
        self.assertEqual(describe(row(response='attention-travel 0.5'), False), 'travel 0.5 of the perimeter')
        self.assertEqual(describe(row(accent=None), False), "no accent: the key light's white")
        self.assertEqual(describe(row(motion='Pulse'), False),
                         'defaults: softness 48 px, intensity 1, travel 0.25, rate 1; Pulse')
        self.assertEqual(describe(row(), True), "today's rim-orbit (Breathe), the control")

    def test_a_clip_steps_each_row_at_its_own_cadence(self):
        # 32 frames over 4 s hold 125 ms each; 96 frames hold about 42 ms.
        self.assertEqual([frame_index(t, 4000, 32) for t in (0, 124, 125, 3999, 4000)], [0, 0, 1, 31, 0])
        self.assertEqual([frame_index(t, 4000, 96) for t in (0, 41, 42, 3999)], [0, 0, 1, 95])
        # A clip opens each row on the frame where its light ends its swing, and wraps.
        self.assertEqual([frame_index(t, 4000, 32, start=30) for t in (0, 125, 250, 3999)], [30, 31, 0, 29])

    def test_the_light_is_followed_to_the_end_of_its_swing(self):
        soft = write_dump(self.root / 'new', row())
        cx, cy, total, moving = soft.light(PANE)
        end = soft.swing_end(PANE)
        self.assertEqual(end, FRAMES // 2)
        self.assertAlmostEqual(cx[end], blob_x(end), delta=6)
        # A soft light stops well past its centre; a hard bar stops at its last pixel.
        margin = 16
        soft_stop = PANE[0] - margin + right_end(moving[end], margin + 60)
        self.assertGreater(soft_stop, blob_x(end) + 20)
        hard = write_dump(self.root / 'old', row('control-breathe'), hard=True)
        _, _, _, moving = hard.light(PANE)
        hard_stop = PANE[0] - margin + right_end(moving[FRAMES // 2], margin + 60)
        self.assertEqual(hard_stop, blob_x(FRAMES // 2) + 29)

    def test_the_sheet_marks_the_control_and_gives_every_cell_an_id(self):
        control = write_dump(self.root / 'old', row('control-breathe'), hard=True)
        default = write_dump(self.root / 'new', row())
        control.id, default.id = 'A', 'B'
        out = self.root / 'out'
        out.mkdir()
        stills([control, default], PANE, SIZE, str(out))
        with Image.open(out / 'attention-light-sheet.png') as sheet:
            self.assertEqual(sheet.size, (170 + 2 * (440 + 8) + 8, 56 + 64 + 3 * (240 + 8) + 64))
            # The control's header is gold, the other's white.
            head = np.asarray(sheet.convert('RGB').crop((170, 56, 170 + 2 * 448, 56 + 64)), dtype=int)
        gold = (np.abs(head - [0xd4, 0xa6, 0x2a]).sum(axis=2) < 30)
        self.assertGreater(gold[:, :440].sum(), 50)
        self.assertEqual(gold[:, 448:].sum(), 0)
        self.assertEqual(json.dumps(sorted(p.name for p in out.iterdir())), '["attention-light-sheet.png"]')


if __name__ == '__main__':
    unittest.main()
