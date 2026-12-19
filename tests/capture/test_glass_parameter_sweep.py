"""Offline stimulus routing and retained provenance for the glass sweep."""
import hashlib
import json
import os
from pathlib import Path
import shutil
import signal
import struct
import subprocess
import sys
import tempfile
import unittest
import zlib

from scripts.testing.hermetic_git import isolate
from scripts.testing.tooling_tests import OPTIONAL_SKIPS

isolate(os.environ)

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / 'scripts/capture/glass-parameter-sweep.sh'


class GlassParameterSweepTest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)
        self.home = self.root / 'home'
        self.xdg = self.root / 'xdg'
        self.bin = self.root / 'bin'
        for directory in (self.home, self.xdg, self.bin):
            directory.mkdir()
        # Stop at the first compositor boundary; generation and metadata are real.
        for name, body in (
            ('niri', 'echo offline-test'),
            ('weston', 'echo compositor-boundary >&2; exit 1'),
        ):
            path = self.bin / name
            path.write_text('#!/bin/sh\n' + body + '\n')
            path.chmod(0o755)
        # Keep the actual generator CLI and noise algorithm; a full field takes
        # ~90 s. Reduced dimensions keep this routing check in the tooling budget.
        python = self.bin / 'python3'
        python.write_text(f'#!{sys.executable}\n' + '''import os, runpy, sys
if sys.argv[1].endswith('/warp-calibration.py'):
    module = runpy.run_path(sys.argv[1])
    module['backdrop'].__defaults__ = (8, 4)
    sys.exit(module['main'](sys.argv[2:]))
os.execv(sys.executable, [sys.executable, *sys.argv[1:]])
''')
        python.chmod(0o755)

    def base_env(self):
        env = {
            'PATH': str(self.bin) + os.pathsep + os.environ.get('PATH', '/usr/local/bin:/usr/bin:/bin'),
            'HOME': str(self.home),
            'XDG_CONFIG_HOME': str(self.xdg),
            'XDG_RUNTIME_DIR': str(self.root),
            'TMPDIR': str(self.root),
        }
        isolate(env)
        return env

    def run_sweep(self, out, **overrides):
        env = self.base_env()
        env.update(
            OUT=str(out),
            BLOCK='glass',
            KEY='thickness',
            VALUES='0 20',
            NIRI=str(self.bin / 'niri'),
        )
        env.update(overrides)
        isolate(env)
        with subprocess.Popen(['bash', str(SCRIPT)], env=env, text=True,
                              stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                              start_new_session=True) as process:
            try:
                stdout, stderr = process.communicate(timeout=20)
            except BaseException:
                os.killpg(process.pid, signal.SIGKILL)
                process.communicate()
                raise
            return subprocess.CompletedProcess(process.args, process.returncode, stdout, stderr)

    def capture_backdrop(self, name, **env):
        out = self.root / name
        result = self.run_sweep(out, **env)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn('compositor-boundary', (out / 'weston.log').read_text())
        self.assertTrue((out / 'backdrop.json').is_file(), 'capture must retain backdrop identity')
        return out

    @unittest.skipUnless(shutil.which('magick'), 'ImageMagick 7 required')
    def test_default_and_explicit_grid_keep_the_colored_stimulus(self):
        default = self.capture_backdrop('default')
        explicit = self.capture_backdrop('explicit', BACKDROP='grid20')
        for out in (default, explicit):
            record = json.loads((out / 'backdrop.json').read_text())
            self.assertEqual(record['name'], 'grid20')
            self.assertIsNone(record['seed'])
            self.assertEqual(record['generator'], 'scripts/capture/glass-parameter-sweep.sh')
            self.assertEqual(record['generator_sha256'], hashlib.sha256(SCRIPT.read_bytes()).hexdigest())
            pixels = subprocess.check_output(
                ['magick', str(out / 'backdrop.png'), '-depth', '8', 'rgb:-'],
                env=self.base_env(),
            )
            # Interior samples in the original four quadrant colors, off grid lines.
            for x, y, rgb in ((10, 10, (150, 60, 52)), (650, 10, (120, 96, 40)),
                              (10, 370, (38, 44, 62)), (650, 370, (48, 120, 80))):
                offset = (y * 1280 + x) * 3
                self.assertEqual(tuple(pixels[offset:offset + 3]), rgb)

    def test_aperiodic_routes_to_the_calibrated_deterministic_gray_field(self):
        images = []
        for name in ('first', 'repeat'):
            out = self.capture_backdrop(name, BACKDROP='aperiodic-s20260929')
            data = (out / 'backdrop.png').read_bytes()
            record = json.loads((out / 'backdrop.json').read_text())
            self.assertEqual(record['name'], 'aperiodic-s20260929')
            self.assertEqual(record['seed'], 20260929)
            generator = 'scripts/capture/warp-calibration.py'
            self.assertEqual(record['generator'], generator)
            self.assertEqual(record['generator_sha256'],
                             hashlib.sha256((ROOT / generator).read_bytes()).hexdigest())
            self.assertEqual(record['png_sha256'], hashlib.sha256(data).hexdigest())
            self.assertEqual(struct.unpack('>II', data[16:24]), (8, 4))
            self.assertIn(b'backdrop aperiodic-s20260929', data)
            chunks = []
            pos = 8
            while pos < len(data):
                size = int.from_bytes(data[pos:pos + 4], 'big')
                if data[pos + 4:pos + 8] == b'IDAT':
                    chunks.append(data[pos + 8:pos + 8 + size])
                pos += size + 12
            raw = zlib.decompress(b''.join(chunks))
            for y in range(4):
                row = raw[y * 25:(y + 1) * 25]
                self.assertEqual(row[0], 0)
                self.assertEqual(row[1::3], row[2::3])
                self.assertEqual(row[1::3], row[3::3])
            images.append(data)
        self.assertEqual(*images)

    def test_invalid_name_and_gray_saturation_refuse_before_capture(self):
        for name, env in (
            ('unknown', dict(BACKDROP='unknown')),
            ('glass', dict(BACKDROP='aperiodic-s20260929', KEY='saturation')),
            ('blur', dict(BACKDROP='aperiodic-s20260929', KEY='saturation', BLOCK='blur')),
        ):
            with self.subTest(name=name):
                out = self.root / name
                result = self.run_sweep(out, **env)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn('BACKDROP', result.stderr)
                self.assertFalse((out / 'niri.version').exists())
                self.assertFalse((out / 'weston.log').exists())

    def swept_config(self, block, key, value):
        writer = SCRIPT.read_text().split(' config writing\n', 1)[1].split('\n# ----', 1)[0]
        script = ('set -eu\nfail() { echo "FAIL: $*" >&2; exit 1; }\n' + writer +
                  '\nBLOCK=$1; KEY=$2; BACKDROP_BLUR=false; [ "$BLOCK" != blur ] || BACKDROP_BLUR=true\n'
                  'write_config "$4" wall.png "$3" 1\n')
        path = self.root / f'{block}-{key}.kdl'
        result = subprocess.run(['bash', '-c', script, 'test', block, key, value, str(path)],
                                env=self.base_env(), text=True, capture_output=True)
        self.assertEqual(result.returncode, 0, result.stderr)
        config = path.read_text()
        blur = config.split('\nblur {\n', 1)[1].split('\n}\n', 1)[0]
        glass = config.split('    glass {\n', 1)[1].split('\n    }\n', 1)[0]
        return ([line.strip() for line in blur.splitlines()],
                [line.strip() for line in glass.splitlines()])

    def test_glass_colour_sweeps_write_a_transmit_chain_and_blur_sweeps_keep_the_blur_block(self):
        for key, value, chain in (
                ('noise', '0.5', 'transmit { saturation 1; noise 0.5; tint; }'),
                ('saturation', '2', 'transmit { saturation 2; noise 0; tint; }')):
            with self.subTest(block='glass', key=key):
                blur, glass = self.swept_config('glass', key, value)
                self.assertEqual(glass.count(chain), 1)
                self.assertEqual([line for line in glass if line.split()[0] in ('noise', 'saturation', 'transmit')],
                                 [chain])
                self.assertEqual(blur, ['passes 1', 'offset 8', 'noise 0', 'saturation 1'])
            with self.subTest(block='blur', key=key):
                blur, glass = self.swept_config('blur', key, value)
                self.assertEqual(blur[-1], f'{key} {value}')
                self.assertEqual(sorted(line.split()[0] for line in blur),
                                 ['noise', 'offset', 'passes', 'saturation'])
                self.assertFalse([line for line in glass
                                  if line.split()[0] in ('noise', 'saturation', 'transmit')])
        blur, glass = self.swept_config('glass', 'ior', '1.7')
        self.assertIn('ior 1.7', glass)
        self.assertFalse([line for line in glass if line.split()[0] in ('noise', 'saturation', 'transmit')])

    def prepared_captures(self):
        out = self.root / 'retained'
        out.mkdir()
        (out / 'values.txt').write_text('0\n20\n')
        (out / 'roi.txt').write_text('bevel\t2x2+0+0\nface\t2x2+2+2\n')
        for i in range(2):
            subprocess.run(
                ['magick', '-size', '4x4', 'xc:gray', str(out / f'cap-{i:03d}.png')],
                env=self.base_env(),
                check=True,
            )
        return out

    @unittest.skipUnless(shutil.which('magick'), 'ImageMagick 7 required')
    def test_table_only_uses_retained_identity_and_preserves_columns(self):
        out = self.prepared_captures()
        record = dict(name='aperiodic-s20260929', seed=20260929,
                      generator='retained-generator', generator_sha256='a' * 64,
                      png_sha256='b' * 64)
        path = out / 'backdrop.json'
        path.write_text(json.dumps(record))
        before = path.read_bytes()
        result = self.run_sweep(out, TABLE_ONLY='1', BACKDROP='invalid-current-env')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn('aperiodic-s20260929', result.stdout)
        self.assertIn('retained-generator', result.stdout)
        self.assertNotIn('invalid-current-env', result.stdout)
        self.assertEqual(path.read_bytes(), before)
        self.assertFalse((out / 'backdrop.png').exists())
        self.assertEqual((out / 'sweep.tsv').read_text().splitlines(), [
            'key\tvalue\tstep\tbevel_neighbor\tbevel_per_step\tbevel_cumulative'
            '\tbevel_normalized\tface_neighbor\tface_per_step\tface_cumulative\tface_normalized',
            'thickness\t0\t-\t-\t-\t0\t-\t-\t-\t0\t-',
            'thickness\t20\t20\t0\t0\t0\t0.0000\t0\t0\t0\t0.0000',
        ])

    @unittest.skipUnless(shutil.which('magick'), 'ImageMagick 7 required')
    def test_older_table_reports_unrecorded_without_inventing_metadata(self):
        out = self.prepared_captures()
        result = self.run_sweep(out, TABLE_ONLY='1', BACKDROP='aperiodic-s20260929')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn('Backdrop: unrecorded', result.stdout)
        self.assertFalse((out / 'backdrop.json').exists())
        self.assertFalse((out / 'backdrop.png').exists())

    @unittest.skipUnless(shutil.which('magick'), 'ImageMagick 7 required')
    def test_capture_refuses_to_relabel_retained_captures(self):
        out = self.prepared_captures()
        (out / 'backdrop.json').write_text('{"name":"aperiodic-s20260929"}')
        (out / 'backdrop.png').write_bytes(b'retained backdrop')
        before = {path.name: path.read_bytes() for path in out.iterdir()}
        result = self.run_sweep(out, BACKDROP='grid20')
        self.assertNotEqual(result.returncode, 0)
        self.assertIn('already contains captures', result.stderr)
        self.assertEqual({path.name: path.read_bytes() for path in out.iterdir()}, before)


class GlassParameterSweepSkipTest(unittest.TestCase):
    MAGICK_CASES = {
        'tests.capture.test_glass_parameter_sweep.GlassParameterSweepTest.test_default_and_explicit_grid_keep_the_colored_stimulus',
        'tests.capture.test_glass_parameter_sweep.GlassParameterSweepTest.test_table_only_uses_retained_identity_and_preserves_columns',
        'tests.capture.test_glass_parameter_sweep.GlassParameterSweepTest.test_older_table_reports_unrecorded_without_inventing_metadata',
        'tests.capture.test_glass_parameter_sweep.GlassParameterSweepTest.test_capture_refuses_to_relabel_retained_captures',
    }

    def test_without_magick_skips_four_cases_and_passes_three_offline_cases(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            home = root / 'home'
            xdg = root / 'xdg'
            no_magick_bin = root / 'no-magick-bin'
            for path in (home, xdg, no_magick_bin):
                path.mkdir()
            for tool in (
                'bash', 'sh', 'env', 'mkdir', 'awk', 'dirname', 'mktemp', 'basename',
                'seq', 'sleep', 'jq', 'sha256sum', 'cut', 'head', 'grep', 'rm', 'ln',
                'ls', 'cat', 'wc', 'tee', 'column', 'printf', 'sort', 'tail', 'kill',
            ):
                resolved = shutil.which(tool)
                if resolved is not None:
                    (no_magick_bin / tool).symlink_to(resolved)
            self.assertIsNone(shutil.which('magick', path=str(no_magick_bin)))

            env = {
                'PATH': str(no_magick_bin),
                'HOME': str(home),
                'XDG_CONFIG_HOME': str(xdg),
                'PYTHONPATH': str(ROOT),
            }
            isolate(env)
            run = subprocess.run(
                [sys.executable, '-m', 'unittest', 'tests.capture.test_glass_parameter_sweep.GlassParameterSweepTest'],
                cwd=ROOT,
                env=env,
                capture_output=True,
                text=True,
                timeout=30,
            )
            self.assertEqual(run.returncode, 0, run.stdout + run.stderr)
            self.assertIn('Ran 7 tests', run.stderr)
            self.assertIn('OK (skipped=4)', run.stderr)
            self.assertTrue(self.MAGICK_CASES.issubset(OPTIONAL_SKIPS))
            self.assertEqual(len(OPTIONAL_SKIPS), 13)


if __name__ == '__main__':
    unittest.main()
