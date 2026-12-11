"""Offline tests for scripts/capture/material-signals-cases.sh."""
import csv
import os
import re
import subprocess
import tempfile
import unittest
from pathlib import Path

from scripts.testing.hermetic_git import isolate
from tests.fixtures import process_env

isolate(os.environ)

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / 'scripts/capture/material-signals-cases.sh'
LIB = ROOT / 'scripts/capture/glass-optic-smoke-lib.sh'

EXPECTED_28_CASES = [
    'quiet-ring',
    'beam-off',
    'focused-settled',
    'focused-reduced',
    'focused-anim-off',
    'focus-none-beam',
    'other-focused',
    'toggle-control',
    'focus-none-toggle',
    'beam-run',
    'demand-pulse',
    'demand-pulse-focused',
    'demand-breathe',
    'demand-flash',
    'idle-pulse',
    'idle-resume',
    'dpms-off-pulse',
    'ten-breathe',
    'ten-flash',
    'inactive-workspace',
    'hidden-tab',
    'offscreen-column',
    'motion-off',
    'reduced-flash',
    'attention-none',
    'impulse-none',
    'done-pulse',
    'slowdown',
]

EXPECTED_13_CONFIGS = {
    'base.kdl',
    'motion-off.kdl',
    'reduced.kdl',
    'slowdown.kdl',
    'narrow.kdl',
    'attention-none.kdl',
    'impulse-none.kdl',
    'beam.kdl',
    'beam-anim-off.kdl',
    'beam-reduced.kdl',
    'focus-none.kdl',
    'no-material.kdl',
    'idle-5s.kdl',
}


def extract_function(text: str, name: str) -> str:
    match = re.search(r'^' + re.escape(name) + r'\(\) \{.*?^}', text, re.S | re.M)
    if not match:
        raise AssertionError(f'function {name} not found')
    return match.group(0)


def write_trace_csv(path: Path, rows: list[tuple[str, int]]) -> None:
    with open(path, 'w') as file:
        writer = csv.writer(file, lineterminator='\n')
        writer.writerow(['name', 'ns_since_start'])
        writer.writerows(rows)


def heartbeat_rows() -> list[tuple[str, int]]:
    return [('Niri::refresh_idle_inhibit', t * 10**9) for t in range(5, 37)]


class MaterialSignalsCasesTest(unittest.TestCase):
    TEXT = SCRIPT.read_text()
    LIB_TEXT = LIB.read_text()

    def run_bash(self, body: str, out: str, env_extra: dict[str, str] | None = None):
        env = process_env(out)
        if env_extra:
            env.update(env_extra)
        return subprocess.run(
            ['bash', '-eu', '-c', body, 'test', out],
            text=True,
            capture_output=True,
            env=env,
        )

    def test_inventory_covers_all_28_cases_and_valid_pilot(self):
        all_match = re.search(r'^ALL_CASES=\((.*?)\)', self.TEXT, re.S | re.M)
        pilot_match = re.search(r'^PILOT_CASES=\((.*?)\)', self.TEXT, re.S | re.M)
        self.assertIsNotNone(all_match)
        self.assertIsNotNone(pilot_match)
        all_cases = all_match.group(1).split()
        pilot_cases = pilot_match.group(1).split()
        self.assertEqual(all_cases, EXPECTED_28_CASES)
        self.assertEqual(len(pilot_cases), 7)
        self.assertTrue(set(pilot_cases).issubset(all_cases))

        dispatch = extract_function(self.TEXT, 'dispatch_case')
        for name in all_cases:
            self.assertRegex(
                dispatch,
                re.compile(rf'^\s+{re.escape(name)}\)', re.M),
                f'missing dispatch_case arm for {name}',
            )
        referenced_configs = set(re.findall(r'\$OUT/([a-z0-9-]+\.kdl)', dispatch))
        self.assertEqual(referenced_configs, EXPECTED_13_CONFIGS)

    def test_reduced_flash_stands_alone_and_expects_no_redraws(self):
        # Reduced motion rests the default response's attention light, so the
        # case compares against nothing and asserts zero steady redraws.
        self.assertNotIn('reduced-flash', extract_function(self.TEXT, 'case_prereq'))
        arm = re.search(r'^\s+reduced-flash\)\s+(.*?)\s*;;', extract_function(self.TEXT, 'dispatch_case'), re.M)
        self.assertIsNotNone(arm)
        self.assertEqual(arm.group(1).split(), ['steady_zero', 'reduced-flash', '"$OUT/reduced.kdl"', '"setup_demand', 'flash"'])

    def test_rejects_bad_modes_cases_and_missing_prerequisites_before_setup(self):
        with tempfile.TemporaryDirectory() as tmp:
            # Sentinel readlink/git that fails loudly if setup runs past argument validation.
            sentinel_bin = Path(tmp) / 'bin'
            sentinel_bin.mkdir()
            for tool in ('git', 'magick', 'weston'):
                stub = sentinel_bin / tool
                stub.write_text('#!/bin/sh\necho "setup started" >&2\nexit 91\n')
                stub.chmod(0o755)
            # Provide a stub wlrctl so mode/CASES errors trigger before the wlrctl check.
            wlrctl = sentinel_bin / 'wlrctl'
            wlrctl.write_text('#!/bin/sh\nexit 0\n')
            wlrctl.chmod(0o755)

            base_env = process_env(tmp)
            base_env['PATH'] = f'{sentinel_bin}:{base_env["PATH"]}'

            bad_runs = [
                (['bogus'], {}, "FAIL: mode must be pilot or matrix, got 'bogus'"),
                (['visual'], {}, "FAIL: mode must be pilot or matrix, got 'visual'"),
                (['gpu'], {}, "FAIL: mode must be pilot or matrix, got 'gpu'"),
                (['pilot'], {'CASES': '   '}, 'FAIL: CASES must name at least one case'),
                (['pilot'], {'CASES': 'quiet-ring bogus-case'}, 'FAIL: unknown case bogus-case'),
                (['pilot'], {'CASES': 'quiet-ring quiet-ring'}, 'FAIL: duplicate case quiet-ring'),
                (['pilot'], {'CASES': 'focus-none-toggle'}, 'FAIL: case focus-none-toggle requires prerequisite toggle-control earlier in CASES'),
                (['pilot'], {'CASES': 'focus-none-toggle toggle-control'}, 'FAIL: case focus-none-toggle requires prerequisite toggle-control earlier in CASES'),
                (['pilot'], {'CASES': 'idle-resume'}, 'FAIL: case idle-resume requires prerequisite demand-pulse earlier in CASES'),
                (['matrix'], {'CASES': 'slowdown'}, 'FAIL: case slowdown requires prerequisite demand-pulse earlier in CASES'),
                (['matrix'], {'CASES': 'ten-breathe'}, 'FAIL: case ten-breathe requires prerequisite demand-breathe earlier in CASES'),
                (['matrix'], {'CASES': 'ten-flash'}, 'FAIL: case ten-flash requires prerequisite demand-flash earlier in CASES'),
                (['pilot'], {'CASES': 'demand-pulse slowdown'}, 'FAIL: case slowdown is not in the pilot set; CASES narrows the mode'),
            ]
            for args, extra, expected in bad_runs:
                with self.subTest(args=args, extra=extra):
                    env = dict(base_env, **extra)
                    result = subprocess.run(
                        ['bash', str(SCRIPT), *args],
                        cwd=tmp,
                        env=env,
                        text=True,
                        capture_output=True,
                    )
                    self.assertEqual(result.returncode, 1, result.stderr)
                    self.assertEqual(result.stderr.strip(), expected)

    def test_requires_wlrctl_only_when_idle_resume_is_selected(self):
        with tempfile.TemporaryDirectory() as tmp:
            # Restricted PATH with bash essentials but no wlrctl.
            bare_bin = Path(tmp) / 'bin'
            bare_bin.mkdir()
            env = process_env(tmp)
            env['PATH'] = str(bare_bin)
            result = subprocess.run(
                ['/bin/bash', str(SCRIPT), 'pilot'],
                cwd=tmp,
                env=env,
                text=True,
                capture_output=True,
            )
            self.assertEqual(result.returncode, 1, result.stderr)
            self.assertEqual(result.stderr.strip(), 'FAIL: requires wlrctl (AUR) for the idle-resume case')

            # Without idle-resume, script gets past the wlrctl gate and checks CAPTURE_TASK.
            env_no_idle = dict(env, CASES='quiet-ring')
            env_no_idle.pop('CAPTURE_TASK', None)
            result2 = subprocess.run(
                ['/bin/bash', str(SCRIPT), 'pilot'],
                cwd=tmp,
                env=env_no_idle,
                text=True,
                capture_output=True,
            )
            self.assertNotEqual(result2.returncode, 0)
            self.assertIn('CAPTURE_TASK', result2.stderr)

    def test_write_all_configs_emits_all_13_retained_fixtures(self):
        funcs = '\n'.join(
            extract_function(self.TEXT, name)
            for name in ('write_signal_config', 'write_idle_config', 'write_no_material_config', 'write_all_configs')
        )
        with tempfile.TemporaryDirectory() as out:
            body = (
                'fail() { echo "FAIL: $*" >&2; exit 1; }\n'
                'OUT=$1\n'
                'CHECKER=$OUT/checker.png\n'
                'KITTY_OPTS=\'"--config" "NONE" "-o" "cursor_blink_interval=0" '
                '"-o" "cursor_stop_blinking_after=0" "-o" "background_opacity=0.6"\'\n'
                + funcs
                + '\nwrite_all_configs\n'
            )
            result = self.run_bash(body, out)
            self.assertEqual(result.returncode, 0, result.stderr)

            emitted = {p.name for p in Path(out).glob('*.kdl')}
            self.assertEqual(emitted, EXPECTED_13_CONFIGS)

            for name in EXPECTED_13_CONFIGS:
                text = (Path(out) / name).read_text()
                self.assertIn('"--config" "NONE"', text, name)
                if name == 'no-material.kdl':
                    self.assertNotIn('material ', text)
                    self.assertIn('focus-ring { off; }', text)
                else:
                    signal_blocks = re.findall(r'^signal \{ .* \}$', text, re.M)
                    self.assertEqual(len(signal_blocks), 1, f'{name} must fold into one signal block: {text}')
                    if name == 'idle-5s.kdl':
                        self.assertIn('idle-after-ms 5000;', signal_blocks[0])
                    else:
                        self.assertIn('idle-after-ms 0;', signal_blocks[0])

            self.assertIn('motion "off";', (Path(out) / 'motion-off.kdl').read_text())
            self.assertIn('motion "reduced";', (Path(out) / 'reduced.kdl').read_text())
            self.assertIn('motion "reduced";', (Path(out) / 'beam-reduced.kdl').read_text())
            self.assertIn('animations { off; }', (Path(out) / 'beam-anim-off.kdl').read_text())
            self.assertIn('animations { slowdown 3; }', (Path(out) / 'slowdown.kdl').read_text())

    def test_trace_case_assertions_and_heartbeat_gate(self):
        lib_funcs = '\n'.join(
            extract_function(self.LIB_TEXT, name)
            for name in ('is_number', 'assert_zero', 'assert_about', 'col', 'trace_end', 'count_last20')
        )
        script_funcs = '\n'.join(
            extract_function(self.TEXT, name)
            for name in (
                'ensure_cpu_csv',
                'count_window',
                'burst_in_steady',
                'count_steady',
                'impulse_none_case',
                'toggle_control_case',
                'focus_toggle_case',
                'beam_run_case',
                'idle_case',
                'done_pulse_case',
            )
        )
        harness = (
            'fail() { echo "FAIL: $*" >&2; exit 1; }\n'
            'export_cpu() { :; }\n'
            'run_case() { :; }\n'
            + lib_funcs
            + '\n'
            + script_funcs
            + '\nOUT=$1\n'
        )

        # 1. Passing beam-run, idle-resume, done-pulse, impulse-none, focus-none-toggle.
        with tempfile.TemporaryDirectory() as out:
            o = Path(out)
            end_ns = 36 * 10**9  # heartbeat spans 5..36 s

            # beam-run: 70 redraws in [end-18s, end-14.5s), 0 in [end-12s, end)
            beam_redraws = [('Niri::redraw', end_ns - 17_500_000_000 + i * 35_000_000) for i in range(70)]
            write_trace_csv(o / 'beam-run.csv', heartbeat_rows() + beam_redraws)

            # idle-resume: lead ~2s into final 20s (end-18s), span 5.0s, 135 redraws, 0 in [end-11s, end)
            idle_redraws = [('Niri::redraw', end_ns - 18_000_000_000 + i * 37_313_432) for i in range(135)]
            write_trace_csv(o / 'idle-resume.csv', heartbeat_rows() + idle_redraws)

            # done-pulse: 45 redraws in [end-18.5s, end-15.5s), 0 in [end-14s, end)
            done_redraws = [('Niri::redraw', end_ns - 18_000_000_000 + i * 40_000_000) for i in range(45)]
            write_trace_csv(o / 'done-pulse.csv', heartbeat_rows() + done_redraws)

            # impulse-none: 4 redraws in [end-18s, end-16s), 0 in [end-14s, end)
            imp_redraws = [('Niri::redraw', end_ns - 17_500_000_000 + i * 100_000_000) for i in range(4)]
            write_trace_csv(o / 'impulse-none.csv', heartbeat_rows() + imp_redraws)

            # focus-none-toggle: 10 redraws during toggles, 0 in quiet tail (TOGGLE_SPAN=4.0 -> quiet_tail=14.0)
            tog_redraws = [('Niri::redraw', end_ns - 17_500_000_000 + i * 200_000_000) for i in range(10)]
            write_trace_csv(o / 'focus-none-toggle.csv', heartbeat_rows() + tog_redraws)

            # Remove pre-existing CSVs? No — ensure_cpu_csv skips count_last20 only if CSV exists,
            # so test count_last20 directly AND ensure_cpu_csv when CSV is produced by export_cpu.
            script = (
                harness
                + 'TOGGLE_SPAN=4.0\n'
                + 'beam_run_case beam-run "$OUT/beam.kdl" 3\n'
                + 'idle_case idle-resume "$OUT/idle-5s.kdl" true 540\n'
                + 'done_pulse_case done-pulse "$OUT/base.kdl"\n'
                + 'impulse_none_case impulse-none "$OUT/impulse-none.kdl" true\n'
                + 'focus_toggle_case focus-none-toggle "$OUT/focus-none.kdl" 8\n'
            )
            result = self.run_bash(script, out)
            self.assertEqual(result.returncode, 0, result.stderr)

        # 2. Stalled trace (no heartbeat) MUST fail even in beam_run_case / done_pulse_case / idle_case.
        for case_cmd in (
            'beam_run_case stalled "$OUT/beam.kdl" 3',
            'done_pulse_case stalled "$OUT/base.kdl"',
            'idle_case stalled "$OUT/idle-5s.kdl" true 540',
            'toggle_control_case stalled "$OUT/no-material.kdl"',
        ):
            with self.subTest(stalled=case_cmd), tempfile.TemporaryDirectory() as out:
                src = Path(out) / 'src.csv'
                write_trace_csv(src, [('Niri::redraw', 20_000_000_000 + i * 30_000_000) for i in range(80)])
                script = (
                    'fail() { echo "FAIL: $*" >&2; exit 1; }\n'
                    'export_cpu() { cp "$OUT/src.csv" "$OUT/$1.csv"; }\n'
                    'run_case() { :; }\n'
                    + lib_funcs
                    + '\n'
                    + script_funcs
                    + f'\nOUT=$1\n{case_cmd}\n'
                )
                result = self.run_bash(script, out)
                self.assertEqual(result.returncode, 1)
                self.assertIn('incomplete or stalled final 20 s trace', result.stderr)

        # 2b. A missing control count fails focus_toggle_case instead of shrinking its bound.
        with tempfile.TemporaryDirectory() as out:
            o = Path(out)
            end_ns = 36 * 10**9
            tog_redraws = [('Niri::redraw', end_ns - 17_500_000_000 + i * 200_000_000) for i in range(4)]
            write_trace_csv(o / 'focus-none-toggle.csv', heartbeat_rows() + tog_redraws)
            script = harness + 'TOGGLE_SPAN=4.0\nfocus_toggle_case focus-none-toggle "$OUT/focus-none.kdl" ""\n'
            result = self.run_bash(script, out)
            self.assertEqual(result.returncode, 1, result.stderr)
            self.assertIn('FAIL: focus-none-toggle: control count is not numeric', result.stderr)

        # 3. Negative controls for assertion bounds.
        with tempfile.TemporaryDirectory() as out:
            o = Path(out)
            end_ns = 36 * 10**9
            # Non-zero tail fails done_pulse_case.
            write_trace_csv(
                o / 'bad-done.csv',
                heartbeat_rows()
                + [('Niri::redraw', end_ns - 18_000_000_000 + i * 40_000_000) for i in range(40)]
                + [('Niri::redraw', end_ns - 5_000_000_000)],
            )
            res_done = self.run_bash(harness + 'done_pulse_case bad-done "$OUT/base.kdl"\n', out)
            self.assertEqual(res_done.returncode, 1)
            self.assertIn('bad-done after expected 0, got 1', res_done.stderr)

            # Too many redraws fails impulse_none_case.
            write_trace_csv(
                o / 'bad-imp.csv',
                heartbeat_rows()
                + [('Niri::redraw', end_ns - 17_500_000_000 + i * 100_000_000) for i in range(7)],
            )
            res_imp = self.run_bash(harness + 'impulse_none_case bad-imp "$OUT/impulse-none.kdl" true\n', out)
            self.assertEqual(res_imp.returncode, 1)
            self.assertIn('7 redraws for three none-impulses (max 6)', res_imp.stderr)

            # Insufficient quiet tail fails focus_toggle_case.
            write_trace_csv(o / 'bad-tog.csv', heartbeat_rows())
            res_tog = self.run_bash(
                harness + 'TOGGLE_SPAN=16.5\nfocus_toggle_case bad-tog "$OUT/focus-none.kdl" 0\n',
                out,
            )
            self.assertEqual(res_tog.returncode, 1)
            self.assertIn('leaving only 1.5 s of quiet tail', res_tog.stderr)

    def test_harness_uses_headless_capture_meta_and_plain_ipc_binary(self):
        self.assertIn('. "$HERE/glass-optic-smoke-lib.sh"', self.TEXT)
        self.assertIn('start_nested "$NIRI_TRACY" "$cfg" "$name"', self.TEXT)
        self.assertIn('sig_msg() { msg "$NIRI" "$@"; }', self.TEXT)
        self.assertIn('stop_nested', extract_function(self.TEXT, 'run_case'))
        self.assertRegex(self.TEXT, re.compile(r'^finish\s*$', re.M), 'must call glass-optic-smoke-lib finish')


if __name__ == '__main__':
    unittest.main()
