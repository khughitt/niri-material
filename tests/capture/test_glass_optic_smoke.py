"""A quiet window needs a complete trace before zero redraws mean anything."""
import csv
import os
import re
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

from scripts.testing.hermetic_git import isolate

# Git exports repository variables into hooks, where they override subprocess cwd;
# host git config stays out too.
from tests.fixtures import process_env

isolate(os.environ)

# The launch-coverage scan and its self-test share these patterns: a script
# that settles or begins a capture sub-run must verify its renderer.
LAUNCH_CALL = re.compile(r'capture_meta (settle|begin)\b|settle_before_launch\b')
VERIFY_CALL = re.compile(r'capture_meta renderer\b|verify_renderer\b')


class TraceCoverageTest(unittest.TestCase):
    def count(self, rows):
        lib = (Path(__file__).resolve().parents[2] /
               'scripts/capture/glass-optic-smoke-lib.sh').read_text()
        functions = '\n'.join(re.search(r'^' + name + r'\(\) \{.*?^}', lib,
                                       re.S | re.M).group()
                              for name in ('col', 'trace_end', 'count_last20'))
        with tempfile.TemporaryDirectory() as out:
            with open(Path(out) / 'case.csv', 'w') as file:
                writer = csv.writer(file, lineterminator='\n')
                writer.writerow(['name', 'ns_since_start'])
                writer.writerows(rows)
            return subprocess.run(['bash', '-eu', '-c',
                                   'export_cpu() { :; }\n'
                                   'fail() { echo "$*" >&2; exit 1; }\n' + functions +
                                   '\nOUT=$1; count_last20 case', 'test', out],
                                  text=True, capture_output=True, env=process_env(out))

    def test_complete_idle_and_four_hz_traces(self):
        heartbeat = [('Niri::refresh_idle_inhibit', t * 10**9) for t in range(5, 37)]
        idle = self.count(heartbeat)
        self.assertEqual(idle.returncode, 0, idle.stderr)
        self.assertEqual(idle.stdout, '0')
        moving = self.count(heartbeat + [('Niri::redraw', t * 250_000_000)
                                         for t in range(20, 144)])
        self.assertEqual(moving.returncode, 0, moving.stderr)
        self.assertEqual(moving.stdout, '80')

    def test_empty_truncated_and_stalled_traces_fail(self):
        for rows in ([], [('Niri::refresh_idle_inhibit', 5 * 10**9)],
                     [('Niri::refresh_idle_inhibit', t * 10**9) for t in (5, 36)]):
            with self.subTest(rows=rows):
                self.assertNotEqual(self.count(rows).returncode, 0)


class CaptureMetaAdoptionTest(unittest.TestCase):
    LIB = (Path(__file__).resolve().parents[2] / 'scripts/capture/glass-optic-smoke-lib.sh').read_text()

    def function(self, name):
        return re.search(r'^' + name + r'\(\) \{.*?^}', self.LIB, re.S | re.M).group()

    def run_bash(self, script, out):
        return subprocess.run(['bash', '-eu', '-c', script, 'test', out], text=True, capture_output=True, env=process_env(out))

    def test_settle_before_launch_passes_config_and_name(self):
        with tempfile.TemporaryDirectory() as out:
            (Path(out) / 'A.kdl').write_text('glass')
            script = ('capture_meta() { printf "%s\\n" "$*" > "$OUT/call"; }\ngpu_cooldown() { :; }\n' +
                      self.function('settle_before_launch') +
                      '\nOUT=$1; CAPTURE_LANE=headless; settle_before_launch "$OUT/A.kdl"; cat "$OUT/call"; settle_before_launch "$OUT/A.kdl" A-move-1; cat "$OUT/call"')
            result = self.run_bash(script, out)
            self.assertEqual(result.returncode, 0, result.stderr)
            lines = result.stdout.splitlines()
            self.assertEqual(lines[0], f'settle {out} --sub-run A --input {out}/A.kdl')
            self.assertEqual(lines[1], f'settle {out} --sub-run A-move-1 --input {out}/A.kdl')

    def test_stopping_the_host_finishes_the_settled_sub_run_once(self):
        with tempfile.TemporaryDirectory() as out:
            script = ('capture_meta() { printf "%s\\n" "$*" >> "$OUT/calls"; }\ngpu_cooldown() { :; }\n' +
                      self.function('settle_before_launch') + '\n' + self.function('finish_sub_run') +
                      '\nOUT=$1; CAPTURE_LANE=headless; SUB_RUN=; finish_sub_run; settle_before_launch "$OUT/A.kdl" A-move-1; '
                      'finish_sub_run; finish_sub_run; cat "$OUT/calls"')
            result = self.run_bash(script, out)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(result.stdout.splitlines(), [f'settle {out} --sub-run A-move-1 --input {out}/A.kdl',
                                                          f'finish {out} --sub-run A-move-1'])

    def test_stop_nested_finishes_the_sub_run(self):
        self.assertIn('finish_sub_run', self.function('stop_nested'))

    def gpu_cooldown(self, out, pstates):
        bin_dir = Path(out) / 'bin'
        bin_dir.mkdir()
        fake = bin_dir / 'nvidia-smi'
        fake.write_text('#!/bin/sh\nn=$(cat "$STATES.n" 2>/dev/null || echo 1)\n'
                        'echo $((n + 1)) > "$STATES.n"\nsed -n "${n}p" "$STATES" | grep . || tail -n1 "$STATES"\n')
        fake.chmod(0o755)
        (Path(out) / 'states').write_text('\n'.join(pstates) + '\n')
        script = ('fail() { echo "FAIL: $*" >&2; exit 1; }\nsleep() { :; }\n' + self.function('no_timing_on_pixels') +
                  '\n' + self.function('gpu_cooldown') +
                  '\nOUT=$1; gpu_cooldown A; cat "$OUT/cooldown.txt"')
        return subprocess.run(['bash', '-eu', '-c', script, 'test', out], text=True, capture_output=True,
                              env={'HOME': str(out), 'PATH': f'{bin_dir}:{os.environ["PATH"]}',
                                   'STATES': str(Path(out) / 'states')})

    def test_settle_before_launch_skips_the_cooldown_under_a_capture_meta_stub(self):
        with tempfile.TemporaryDirectory() as out:
            script = ('capture_meta() { :; }\ngpu_cooldown() { echo cooled; }\n' + self.function('settle_before_launch') +
                      '\nOUT=$1; CAPTURE_LANE=headless; CAPTURE_META=: settle_before_launch "$OUT/A.kdl"; CAPTURE_META= settle_before_launch "$OUT/A.kdl"')
            result = self.run_bash(script, out)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(result.stdout.splitlines(), ['cooled'])

    def test_pixels_lane_begins_instead_of_settling(self):
        with tempfile.TemporaryDirectory() as out:
            script = ('capture_meta() { printf "%s\\n" "$*" > "$OUT/call"; }\ngpu_cooldown() { echo cooled; }\n' +
                      self.function('settle_before_launch') +
                      '\nOUT=$1; CAPTURE_LANE=pixels; settle_before_launch "$OUT/A.kdl"; cat "$OUT/call"')
            result = self.run_bash(script, out)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(result.stdout.splitlines(), [f'begin {out} --sub-run A --input {out}/A.kdl'])

    def test_settle_before_launch_refuses_without_a_preflight_lane(self):
        with tempfile.TemporaryDirectory() as out:
            script = ('capture_meta() { :; }\ngpu_cooldown() { :; }\n' + self.function('settle_before_launch') +
                      '\nOUT=$1; unset CAPTURE_LANE; settle_before_launch "$OUT/A.kdl"')
            result = self.run_bash(script, out)
            self.assertNotEqual(result.returncode, 0)
            self.assertIn('capture_preflight has not run', result.stderr)

    def test_capture_preflight_sets_the_lane(self):
        with tempfile.TemporaryDirectory() as out:
            script = ('capture_meta() { :; }\nfail() { exit 1; }\n' + self.function('capture_preflight') +
                      '\nOUT=$1; CAPTURE_TASK=t; capture_preflight pixels; echo "$CAPTURE_LANE"')
            result = self.run_bash(script, out)
            self.assertEqual(result.stdout.strip(), 'pixels', result.stderr)

    def test_timing_helpers_fail_on_the_pixels_lane(self):
        for helper in ('gpu_cooldown', 'capture_bg', 'trace_run', 'gpu_median_ns'):
            with self.subTest(helper=helper), tempfile.TemporaryDirectory() as out:
                script = ('fail() { echo "FAIL: $*" >&2; exit 1; }\n' + self.function('no_timing_on_pixels') + '\n' +
                          self.function(helper) + f'\nOUT=$1; CAPTURE_LANE=pixels; {helper} x')
                result = self.run_bash(script, out)
                self.assertEqual(result.returncode, 1)
                self.assertIn(f'{helper} records timing', result.stderr)

    def test_verify_renderer_reads_only_this_launchs_bytes(self):
        with tempfile.TemporaryDirectory() as out:
            o = Path(out)
            (o / 'niri.log').write_text('GL Renderer: "llvmpipe"\n')
            (o / 'weston.log').write_text('[0] GL renderer: llvmpipe\n')
            script = ('capture_meta() { printf "%s\\n" "$*" > "$OUT/call"; }\nfail() { exit 1; }\n' +
                      self.function('log_size') + '\n' + self.function('verify_renderer') +
                      '\nOUT=$1; n=$(log_size "$OUT/niri.log"); w=$(log_size "$OUT/weston.log")\n'
                      'echo \'GL Renderer: "NVIDIA"\' >> "$OUT/niri.log"; echo \'[1] GL renderer: NVIDIA\' >> "$OUT/weston.log"\n'
                      'verify_renderer A-1 "$OUT/niri.log" "$n" "$OUT/weston.log" "$w"; cat "$OUT/call"')
            result = self.run_bash(script, out)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual((o / 'A-1.niri.renderer.log').read_text(), 'GL Renderer: "NVIDIA"\n')
            self.assertEqual((o / 'A-1.weston.renderer.log').read_text(), '[1] GL renderer: NVIDIA\n')
            self.assertEqual(result.stdout.strip(),
                             f'renderer {out} --sub-run A-1 --niri-log {out}/A-1.niri.renderer.log '
                             f'--weston-log {out}/A-1.weston.renderer.log')

    def test_verify_renderer_without_weston_for_drm(self):
        with tempfile.TemporaryDirectory() as out:
            (Path(out) / 'niri.log').write_text('')
            script = ('capture_meta() { printf "%s\\n" "$*" > "$OUT/call"; }\nfail() { exit 1; }\n' +
                      self.function('verify_renderer') + '\nOUT=$1; verify_renderer d-1 "$OUT/niri.log" 0; cat "$OUT/call"')
            result = self.run_bash(script, out)
            self.assertEqual(result.stdout.strip(), f'renderer {out} --sub-run d-1 --niri-log {out}/d-1.niri.renderer.log')

    def test_start_nested_logs_and_verifies_the_renderer_after_the_compositor_settles(self):
        body = self.function('start_nested')
        self.assertIn('RUST_LOG=$NIRI_RENDERER_LOG', body)
        self.assertIn("NIRI_RENDERER_LOG='niri=debug,smithay::backend::renderer::gles=info'", self.LIB)
        lines = [l.strip() for l in body.splitlines()]
        self.assertLess(lines.index('sleep 1'), next(i for i, l in enumerate(lines) if l.startswith('verify_renderer')))
        self.assertLess(next(i for i, l in enumerate(lines) if 'niri_from=' in l),
                        next(i for i, l in enumerate(lines) if l.startswith('weston ')))

    def test_await_load_lives_in_the_lib_and_hidden_window_uses_it(self):
        self.assertIn('await_load', self.LIB)
        hwa = (Path(__file__).resolve().parents[2] / 'scripts/capture/hidden-window-attribution.sh').read_text()
        self.assertNotRegex(hwa, r'^await_load\(\)', 'hidden-window keeps no copy')
        self.assertNotIn("rg -q 'GL Renderer:.*NVIDIA'", hwa)
        self.assertNotIn('export RUST_LOG=', hwa)

    SCRIPTS = Path(__file__).resolve().parents[2] / 'scripts/capture'

    def script_function(self, script, name):
        return re.search(r'^' + name + r'\(\) \{.*?^}', (self.SCRIPTS / script).read_text(), re.S | re.M).group()

    def test_clip_launchers_log_and_verify_both_renderers(self):
        for name in ('ring-motion-clips.sh', 'drag-lag-clips.sh', 'focus-swap-clips.sh'):
            with self.subTest(script=name):
                body = self.script_function(name, 'start_nested')
                self.assertIn('RUST_LOG=niri=debug,smithay::backend::renderer::gles=info', body)
                self.assertIn('StandardOutput=append:', body)
                self.assertIn('niri_from=$(clip_log_size "$OUT/niri.log")', body)
                self.assertIn('weston_from=$(clip_log_size "$OUT/weston.log")', body)
                self.assertIn('clip_verify_renderer "$OUT" "$2" "$OUT/niri.log" "$niri_from" '
                              '"$OUT/weston.log" "$weston_from"', body)
                lines = [l.strip() for l in body.splitlines()]
                kitty = next(i for i, l in enumerate(lines) if l in ('wait_kitty 1', 'wait_app kitty'))
                check = next(i for i, l in enumerate(lines) if l.startswith('clip_verify_renderer'))
                self.assertLess(kitty, check)
                offsets = next(i for i, l in enumerate(lines) if l.startswith('niri_from=$(clip_log_size'))
                weston = next(i for i, l in enumerate(lines) if l.startswith('systemd-run'))
                self.assertLess(offsets, weston)

    def test_every_launching_script_verifies_its_renderer(self):
        for path in sorted(self.SCRIPTS.glob('*.sh')):
            text = path.read_text()
            if not LAUNCH_CALL.search(text):
                continue
            with self.subTest(script=path.name):
                self.assertRegex(text, VERIFY_CALL.pattern)
                self.assertRegex(text, r'gles=info|NIRI_RENDERER_LOG')

    def test_coverage_scan_catches_a_launcher_that_skips_the_check(self):
        synthetic = ('start_nested() {\n    capture_meta settle "$OUT" --sub-run "$2"\n'
                     '    wait_kitty 1\n}\n')
        self.assertTrue(LAUNCH_CALL.search(synthetic))
        self.assertFalse(VERIFY_CALL.search(synthetic))

    def test_coverage_scan_self_test_shares_the_scan_patterns(self):
        # A copied pattern in either test would drift from the scan the self-test
        # is meant to prove. No line outside the two definitions may carry any
        # of the patterns' regex fragments, raw or backslash-escaped — a
        # verbatim copy, a re.compile-wrapped copy, an escaped string or a
        # reordered alternative all fail here.
        module = Path(__file__).read_text()
        definitions = {line for line in module.splitlines()
                       if line.startswith(('LAUNCH_CALL = re.compile', 'VERIFY_CALL = re.compile'))}
        fragments = [alt for pattern in (LAUNCH_CALL, VERIFY_CALL)
                     for alt in pattern.pattern.split('|')]
        for line in module.splitlines():
            if line in definitions:
                continue
            for fragment in fragments:
                for form in (fragment, fragment.replace('\\', '\\\\')):
                    self.assertNotIn(form, line,
                                     'the scan and its self-test must share one pattern, not a copy')

    def test_gpu_cooldown_waits_for_six_consecutive_p8_polls(self):
        with tempfile.TemporaryDirectory() as out:
            result = self.gpu_cooldown(out, ['P5', 'P8', 'P8', 'P5', 'P8', 'P8', 'P8', 'P8', 'P8', 'P8'])
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(result.stdout.strip(), 'A 10')

    def test_gpu_cooldown_fails_when_the_gpu_never_idles(self):
        with tempfile.TemporaryDirectory() as out:
            result = self.gpu_cooldown(out, ['P5'])
            self.assertEqual(result.returncode, 1)
            self.assertIn('GPU not back at P8 within 120 polls before A', result.stderr)

    def test_start_nested_settles_first_and_lib_never_preflights(self):
        body = self.function('start_nested')
        first = body.splitlines()[1].strip()
        self.assertEqual(first, 'settle_before_launch "$2" "${3-}"')
        top_level = re.sub(r'^\w+\(\) \{.*?^}', '', self.LIB, flags=re.S | re.M)
        code = '\n'.join(line for line in top_level.splitlines() if not line.lstrip().startswith('#'))
        self.assertNotIn('capture_preflight', code)
        self.assertNotIn('capture-meta preflight', code)


    def test_lib_fixtures_build_wait_then_preflight_then_identify(self):
        measured = {'glass-aurora-smoke.sh': 'build_binaries', 'glass-iridescence-smoke.sh': 'build_binaries',
                    'glass-noise-site-smoke.sh': 'build_binaries', 'noise-layers-cost.sh': 'build_binaries',
                    'noise-placement-cost.sh': 'build_binaries', 'glass-render-order-smoke.sh': '\nselect_binaries\n',
                    'hidden-window-attribution.sh': '\nbuild_tracy\n'}
        for smoke, build in measured.items():
            with self.subTest(smoke=smoke):
                text = (self.SCRIPTS / smoke).read_text()
                order = [text.index('glass-optic-smoke-lib.sh'), text.index(build),
                         text.index('\nawait_load') if smoke != 'hidden-window-attribution.sh' else text.index(build),
                         text.index('capture_preflight headless'),
                         re.search(r'^ *capture_identity\b', text, re.M).start()]
                self.assertEqual(order, sorted(order), smoke)
        for smoke in ('glass-edge-sheet.sh', 'glass-noise-layers-smoke.sh'):
            with self.subTest(smoke=smoke):
                text = (self.SCRIPTS / smoke).read_text()
                self.assertNotIn('capture_preflight headless', text)
                order = [text.index('glass-optic-smoke-lib.sh'), text.index('build_binaries'),
                         text.index('capture_preflight pixels'), text.index('capture_identity')]
                self.assertEqual(order, sorted(order), smoke)

    def test_ring_clips_rejects_retired_modes_before_setup(self):
        with tempfile.TemporaryDirectory() as out:
            git = Path(out) / 'git'
            git.write_text('#!/bin/sh\necho "capture setup started" >&2\nexit 91\n')
            git.chmod(0o755)
            env = process_env(out)
            env['PATH'] = out + os.pathsep + env['PATH']
            script = self.SCRIPTS / 'ring-motion-clips.sh'
            for mode, separator in (('beam-nospill', ' '), ('beam-splash', '\n'),
                                    ('tilt-swing-flipped', '\t')):
                with self.subTest(mode=mode):
                    env['SEQUENCES'] = f'beam-run{separator}{mode}'
                    result = subprocess.run(
                        ['bash', str(script)], cwd=out, env=env, text=True, capture_output=True,
                    )
                    self.assertEqual(result.returncode, 1, result.stderr)
                    self.assertEqual(result.stderr.strip(), f'FAIL: unknown sequence {mode}')

    def test_clip_fixtures_build_wait_then_preflight(self):
        for name in ('ring-motion-clips.sh', 'drag-lag-clips.sh', 'focus-swap-clips.sh'):
            with self.subTest(script=name):
                text = (self.SCRIPTS / name).read_text()
                order = [text.index('cargo build --release'), text.index('sha256sum "$NIRI"'),
                         text.index('\nclip_await_load'), text.index('capture_meta preflight'),
                         text.index('capture_meta identity')]
                self.assertEqual(order, sorted(order), name)

    def test_clip_fixtures_source_the_lib_and_record_it_in_identity(self):
        for name in ('ring-motion-clips.sh', 'drag-lag-clips.sh', 'focus-swap-clips.sh'):
            with self.subTest(script=name):
                text = (self.SCRIPTS / name).read_text()
                self.assertIn('. "$ROOT/scripts/capture/clip-lib.sh"', text, name)
                self.assertIn('--input "$ROOT/scripts/capture/clip-lib.sh"', text, name)

    def test_preflight_and_identity_pass_complete_capture_arguments(self):
        with tempfile.TemporaryDirectory() as out:
            script = ('fail() { echo "$*" >&2; exit 1; }\n'
                      'capture_meta() { printf "%s\\n" "$*"; }\n' +
                      self.function('capture_preflight') + '\n' + self.function('capture_identity') +
                      '\nOUT=$1; ROOT=/source; CAPTURE_TASK=material-task; CAPTURE_GPU_CLOCKS=0; NIRI=/bin/niri; NIRI_TRACY=; '
                      'capture_preflight headless; capture_identity --config preset=aurora')
            result = self.run_bash(script, out)
            self.assertEqual(result.returncode, 0, result.stderr)
            preflight, identity = result.stdout.splitlines()
            self.assertRegex(preflight, rf'^preflight {re.escape(out)} --lane headless --task material-task '
                             r'--fixture test --owner-pid [0-9]+ --tool weston --tool kitty --tool tracy=0\.13\.1$')
            self.assertEqual(identity, f'identity {out} --source /source --binary /bin/niri '
                             '--input /source/scripts/capture/glass-optic-smoke-lib.sh '
                             '--input test --config preset=aurora')


    def test_cleanup_fails_on_capture_release_failure(self):
        with tempfile.TemporaryDirectory() as out:
            script = ('capture_meta() { printf "%s" "$*" > "$OUT/release-call"; return 1; }\n'
                      'stop_weston() { :; }\nremove_runtime_dir() { :; }\n' + self.function('cleanup') +
                      '\nOUT=$1; CAP_PID=; GPU_CLOCK_PID=; NIRI_PID=; cleanup')
            result = self.run_bash(script, out)
            self.assertEqual(result.returncode, 1, result.stderr)
            self.assertEqual((Path(out) / "release-call").read_text().strip(), f"release {out}")

    LIFECYCLE = ('stop_weston() { :; }\nremove_runtime_dir() { :; }\nrg() { return 1; }\n'
                 'fail() { echo "FAIL: $*" >&2; exit 1; }\n')

    def test_cleanup_hashes_after_the_last_release_on_success(self):
        with tempfile.TemporaryDirectory() as out:
            for name in ('a.png', 'b.kdl', 'c.tracy', 'niri.log'):
                (Path(out) / name).write_text(name)
            (Path(out) / 'sub').mkdir(); (Path(out) / 'sub' / 'd.csv').write_text('d')
            script = (self.LIFECYCLE +
                      'capture_meta() { echo "{\\"released\\": $(date +%s%N)}" > "$OUT/capture.json"; }\n' +
                      self.function('write_sums') + '\n' + self.function('cleanup') + '\n' + self.function('finish') +
                      '\nOUT=$1; CAP_PID=; GPU_CLOCK_PID=; NIRI_PID=; trap cleanup EXIT; finish')
            result = self.run_bash(script, out)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertIn('PASS', result.stdout)
            listed = sorted(line.split()[1] for line in (Path(out) / 'SHA256SUMS').read_text().splitlines())
            self.assertEqual(listed, ['./a.png', './b.kdl', './c.tracy', './capture.json', './niri.log', './sub/d.csv'])
            check = subprocess.run(['sha256sum', '-c', '--quiet', 'SHA256SUMS'], cwd=out, capture_output=True, text=True, env=process_env(out))
            self.assertEqual(check.returncode, 0, check.stdout + check.stderr)

    def test_failed_restore_then_successful_retry_keeps_a_valid_manifest(self):
        with tempfile.TemporaryDirectory() as out:
            (Path(out) / 'a.png').write_text('a')
            # First release: restore failed (exit 2) and wrote one record; cleanup's retry rewrites it.
            script = (self.LIFECYCLE +
                      'capture_meta() { if [ -e "$OUT/.first" ]; then echo retry > "$OUT/capture.json"; return 0; fi; '
                      'touch "$OUT/.first"; echo failed > "$OUT/capture.json"; return 2; }\n' +
                      self.function('write_sums') + '\n' + self.function('cleanup') + '\n' + self.function('finish') +
                      '\nOUT=$1; CAP_PID=; GPU_CLOCK_PID=; NIRI_PID=; trap cleanup EXIT; finish')
            result = self.run_bash(script, out)
            self.assertEqual(result.returncode, 1)
            self.assertIn('capture release reported 2', result.stderr)
            self.assertNotIn('PASS', result.stdout)
            self.assertEqual((Path(out) / 'capture.json').read_text(), 'retry\n')
            check = subprocess.run(['sha256sum', '-c', '--quiet', 'SHA256SUMS'], cwd=out, capture_output=True, text=True, env=process_env(out))
            self.assertEqual(check.returncode, 0, check.stdout + check.stderr)

    def test_no_manifest_when_the_run_never_reached_finish(self):
        with tempfile.TemporaryDirectory() as out:
            script = (self.LIFECYCLE + 'capture_meta() { :; }\n' + self.function('write_sums') + '\n' +
                      self.function('cleanup') + '\nOUT=$1; CAP_PID=; GPU_CLOCK_PID=; NIRI_PID=; trap cleanup EXIT; false')
            self.run_bash(script, out)
            self.assertFalse((Path(out) / 'SHA256SUMS').exists())

    def test_clip_fixtures_fail_on_capture_release_failure(self):
        scripts = Path(__file__).resolve().parents[2] / 'scripts/capture'
        for name in ('ring-motion-clips.sh', 'drag-lag-clips.sh', 'focus-swap-clips.sh'):
            text = (scripts / name).read_text()
            self.assertIn('capture_meta release "$OUT" || rc=1', text, name)
            self.assertNotIn('capture_meta release "$OUT" || true', text, name)

    def test_ring_motion_kills_and_waits_the_burst_worker_before_compositor_teardown(self):
        with tempfile.TemporaryDirectory() as out:
            script = ('kill() { echo kill >> "$OUT/order"; }\n'
                      'wait() { echo wait >> "$OUT/order"; }\n'
                      'msg() { :; }\npid_running() { return 1; }\nsleep() { :; }\n'
                      'systemctl() { echo weston-stop >> "$OUT/order"; }\ntimeout() { shift; "$@"; }\n'
                      'rm() { echo rt-clean >> "$OUT/order"; }\n' +
                      self.script_function('ring-motion-clips.sh', 'stop_nested') +
                      '\nOUT=$1; RT=$1/rt; mkdir -p "$RT"; UNIT=u; HOST_SOCKET=$1/missing; '
                      'NIRI_PID=; NIRI_SOCKET=; BURST_PID=42; stop_nested')
            result = self.run_bash(script, out)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual((Path(out) / 'order').read_text().splitlines(),
                             ['kill', 'wait', 'weston-stop', 'rt-clean'])

    def test_ring_motion_reaps_a_real_burst_worker(self):
        with tempfile.TemporaryDirectory() as out:
            script = ('msg() { :; }\npid_running() { return 1; }\nsleep() { :; }\n'
                      'systemctl() { :; }\ntimeout() { "$@"; }\nrm() { :; }\n' +
                      self.script_function('ring-motion-clips.sh', 'stop_nested') +
                      '\nOUT=$1; RT=$1/rt; mkdir -p "$RT"; UNIT=u; HOST_SOCKET=$1/missing; '
                      'NIRI_PID=; NIRI_SOCKET=; /bin/sleep 10 >/dev/null 2>&1 & BURST_PID=$!; '
                      'WORKER=$BURST_PID; export WORKER; stop_nested\n'
                      'kill -0 "$WORKER" 2>/dev/null && echo still-alive || echo reaped')
            result = self.run_bash(script, out)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(result.stdout.strip(), 'reaped',
                             'stop_nested left the burst worker running')

    def test_ring_motion_traps_interrupts_and_never_finishes_an_interrupted_sub_run(self):
        ring = (self.SCRIPTS / 'ring-motion-clips.sh').read_text()
        self.assertIn("trap 'exit 130' INT TERM", ring)
        self.assertNotIn('finish_sub_run', self.script_function('ring-motion-clips.sh', 'cleanup'))

    def test_focus_swap_cleanup_waits_for_the_burst_worker_before_teardown(self):
        with tempfile.TemporaryDirectory() as out:
            script = ('kill() { echo kill >> "$OUT/order"; }\n'
                      'wait() { echo wait >> "$OUT/order"; }\n'
                      'stop_nested() { echo stop_nested >> "$OUT/order"; }\n'
                      'capture_meta() { echo release >> "$OUT/order"; }\n'
                      'rm() { echo rt-clean >> "$OUT/order"; }\n' +
                      self.script_function('focus-swap-clips.sh', 'cleanup') +
                      '\nOUT=$1; RT=$1/rt; mkdir -p "$RT"; BURST_PID=42; cleanup')
            result = self.run_bash(script, out)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual((Path(out) / 'order').read_text().splitlines(),
                             ['kill', 'wait', 'stop_nested', 'rt-clean', 'release'])

    def test_clip_cleanup_fails_when_release_fails(self):
        for name in ('ring-motion-clips.sh', 'drag-lag-clips.sh', 'focus-swap-clips.sh'):
            with self.subTest(script=name), tempfile.TemporaryDirectory() as out:
                script = ('capture_meta() { printf "%s\\n" "$*" > "$OUT/release-call"; return 1; }\n'
                          'kill() { :; }\nwait() { :; }\nstop_nested() { :; }\nrm() { :; }\n' +
                          self.script_function(name, 'cleanup') +
                          '\nOUT=$1; RT=$1/rt; BURST_PID=; cleanup')
                result = self.run_bash(script, out)
                self.assertEqual(result.returncode, 1, result.stderr)
                self.assertEqual((Path(out) / "release-call").read_text().strip(), f"release {out}")


class ClipLibTest(unittest.TestCase):
    """clip-lib.sh: the side-effect-free helpers the three clip fixtures share."""
    SCRIPTS = Path(__file__).resolve().parents[2] / 'scripts/capture'

    def lib(self):
        return (self.SCRIPTS / 'clip-lib.sh').read_text()

    def function(self, name):
        match = re.search(r'^' + name + r'\(\) \{.*?^}', self.lib(), re.S | re.M)
        self.assertIsNotNone(match, f'missing clip-lib shell function {name}')
        return match.group()

    def run_bash(self, script, out, *args):
        return subprocess.run(['bash', '-eu', '-c', script, 'test', str(out), *args],
                              text=True, capture_output=True, env=process_env(out))

    def test_sourcing_the_lib_defines_only_functions(self):
        # Sourcing must not touch the run directory, the host or the capture
        # record: no OUT, ROOT or capture_meta exists in this shell.
        with tempfile.TemporaryDirectory() as out:
            script = ('set -u\n. "$2"\n'
                      'type clip_log_size >/dev/null && type clip_verify_renderer >/dev/null '
                      '&& type clip_await_load >/dev/null && echo sourced\n'
                      '[ -z "$(ls -A "$1")" ] && echo empty\n')
            result = self.run_bash(script, out, str(self.SCRIPTS / 'clip-lib.sh'))
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(result.stdout.splitlines(), ['sourced', 'empty'])

    def test_clip_log_size_counts_absent_logs_as_zero(self):
        with tempfile.TemporaryDirectory() as out:
            (Path(out) / 'niri.log').write_text('GL Renderer\n')
            script = (self.function('clip_log_size') +
                      '\nOUT=$1; clip_log_size "$OUT/absent.log"; clip_log_size "$OUT/niri.log"')
            result = self.run_bash(script, out)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(result.stdout.splitlines(),
                             ['0', str((Path(out) / 'niri.log').stat().st_size)])

    def test_clip_verify_renderer_slices_only_this_launchs_bytes(self):
        with tempfile.TemporaryDirectory() as out:
            o = Path(out)
            (o / 'niri.log').write_text('GL Renderer: "llvmpipe"\n')
            (o / 'weston.log').write_text('[0] GL renderer: llvmpipe\n')
            niri_from = (o / 'niri.log').stat().st_size
            weston_from = (o / 'weston.log').stat().st_size
            script = ('capture_meta() { printf "%s\\n" "$*" > "$OUT/call"; }\nfail() { exit 1; }\n' +
                      self.function('clip_verify_renderer') +
                      '\nOUT=$1; echo \'GL Renderer: "NVIDIA"\' >> "$OUT/niri.log"; '
                      'echo \'[1] GL renderer: NVIDIA\' >> "$OUT/weston.log"\n'
                      f'clip_verify_renderer "$OUT" A-1 "$OUT/niri.log" {niri_from} '
                      f'"$OUT/weston.log" {weston_from}; cat "$OUT/call"')
            result = self.run_bash(script, out)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual((o / 'A-1.niri.renderer.log').read_text(), 'GL Renderer: "NVIDIA"\n')
            self.assertEqual((o / 'A-1.weston.renderer.log').read_text(), '[1] GL renderer: NVIDIA\n')
            self.assertEqual(result.stdout.strip(),
                             f'renderer {out} --sub-run A-1 --niri-log {out}/A-1.niri.renderer.log '
                             f'--weston-log {out}/A-1.weston.renderer.log')

    def test_clip_verify_renderer_invokes_the_real_check_and_propagates_refusal(self):
        # A false-success renderer stub must not be able to pass the launch: the
        # helper calls the real capture_meta renderer with both logs and a
        # non-zero exit propagates.
        with tempfile.TemporaryDirectory() as out:
            o = Path(out)
            (o / 'niri.log').write_text('GL Renderer: "NVIDIA"\n')
            (o / 'weston.log').write_text('[1] GL renderer: NVIDIA\n')
            script = ('capture_meta() { printf "%s\\n" "$*" > "$OUT/call"; return 7; }\n'
                      'fail() { echo "FAIL: $*" >&2; exit 1; }\n' +
                      self.function('clip_verify_renderer') +
                      '\nOUT=$1; clip_verify_renderer "$OUT" A-1 "$OUT/niri.log" 0 "$OUT/weston.log" 0')
            result = self.run_bash(script, out)
            self.assertEqual(result.returncode, 1, result.stderr)
            self.assertIn('A-1: renderer check refused', result.stderr)
            call = (o / 'call').read_text()
            self.assertIn(f'renderer {out} --sub-run A-1', call)
            self.assertIn(f'--niri-log {out}/A-1.niri.renderer.log', call)
            self.assertIn(f'--weston-log {out}/A-1.weston.renderer.log', call)

    def test_clip_await_load_returns_once_load_falls(self):
        with tempfile.TemporaryDirectory() as out:
            script = ('fail() { echo "FAIL: $*" >&2; exit 1; }\n'
                      'awk() { n=$(cat "$OUT/n" 2>/dev/null || echo 0); echo $((n + 1)) > "$OUT/n"; '
                      '[ "$n" -ge 2 ]; }\n'
                      'sleep() { echo "sleep:$1" >> "$OUT/order"; }\n' +
                      self.function('clip_await_load') + '\nOUT=$1; clip_await_load; echo done')
            result = self.run_bash(script, out)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(result.stdout.strip(), 'done')
            self.assertEqual((Path(out) / 'order').read_text().splitlines(), ['sleep:5', 'sleep:5'])

    def test_clip_await_load_fails_when_load_stays_high(self):
        with tempfile.TemporaryDirectory() as out:
            script = ('fail() { echo "FAIL: $*" >&2; exit 1; }\n'
                      'awk() { return 1; }\n'
                      'sleep() { echo "sleep:$1" >> "$OUT/order"; }\n' +
                      self.function('clip_await_load') + '\nOUT=$1; clip_await_load')
            result = self.run_bash(script, out)
            self.assertEqual(result.returncode, 1)
            self.assertIn('load1 did not fall below 1.0 within 5 min of the build', result.stderr)
            self.assertEqual((Path(out) / 'order').read_text().count('sleep:5'), 60)


class RenderOrderBehindMatrixTest(unittest.TestCase):
    SCRIPT = (Path(__file__).resolve().parents[2] /
              'scripts/capture/glass-render-order-smoke.sh').read_text()
    LIB = (Path(__file__).resolve().parents[2] /
           'scripts/capture/glass-optic-smoke-lib.sh').read_text()

    def function(self, name):
        match = re.search(r'^' + name + r'\(\) \{.*?^}', self.SCRIPT,
                          re.S | re.M)
        self.assertIsNotNone(match, f'missing shell function {name}')
        return match.group()

    def functions(self, *names):
        return '\n'.join(self.function(name) for name in names)

    def lib_function(self, name):
        match = re.search(r'^' + name + r'\(\) \{.*?^}', self.LIB, re.S | re.M)
        self.assertIsNotNone(match, f'missing library shell function {name}')
        return match.group()

    def focus_function(self, name):
        ring = (Path(__file__).resolve().parents[2] /
                'scripts/capture/focus-ring-light.sh').read_text()
        match = re.search(r'^' + name + r'\(\) \{.*?^}', ring, re.S | re.M)
        self.assertIsNotNone(match, f'missing old-ring shell function {name}')
        return match.group()

    def test_verify_runs_the_focused_pixel_matrix_in_order(self):
        cases = ('neutral_identity grain_preservation additive_matrix '
                 'dense_grain signed_transfer_probes opaque_bypass').split()
        stubs = ''.join(f'{case}() {{ echo {case}; }}\n' for case in cases)
        result = subprocess.run(
            ['bash', '-eu', '-c', stubs + self.function('pixel_matrix') +
             '\npixel_matrix'], text=True, capture_output=True, env=process_env(self.enterContext(tempfile.TemporaryDirectory())))
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout.splitlines(), cases)

    def test_within_matrix_prepares_every_offline_fixture(self):
        cases = ('neutral_identity within_pinned_ring within_dense_ring '
                 'within_wide_ring within_rough_ring within_face_ring '
                 'within_aurora within_aurora_motion within_attenuation within_opaque within_additive').split()
        stubs = ''.join(f'{case}() {{ echo {case}; }}\n' for case in cases)
        result = subprocess.run(
            ['bash', '-eu', '-c', stubs + self.function('within_matrix') +
             '\nwithin_matrix'], text=True, capture_output=True, env=process_env(self.enterContext(tempfile.TemporaryDirectory())))
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout.splitlines(), cases)

    def test_within_ring_reuses_the_default_pinned_beam(self):
        ring = self.function('within_ring')
        self.assertNotIn('ring-beam-speed', ring)
        self.assertIn('ring-color \\"#ffffff\\"', ring)
        for value in ('within-dense', 'thickness 80', 'within-wide', ' 5 20 20 32 0',
                      'within-rough', 'roughness 0.5', 'within-face', ' 20 2.6 20 12 0',
                      'within-aurora', 'light-ior 6', 'within-opaque'):
            self.assertIn(value, self.SCRIPT)

    def test_matrix_pins_required_fixture_values(self):
        for value in ('noise 0.02', 'noise 0.5', 'noise 1', 'saturation 0',
                      'saturation 3', 'ior 1', 'attenuation-color "#ffffff"',
                      'attenuation-color "#222436"', 'thickness 80',
                      'attenuation-distance 30', 'aurora 0.5',
                      'iridescence 0.8', 'focus "ring-light"'):
            self.assertIn(value, self.SCRIPT)
        self.assertIn('for type in white fine lightness', self.SCRIPT)
        self.assertIn('for opacity in 1.0 0.7', self.SCRIPT)
        self.assertIn('for c in baseline neutral active', self.SCRIPT)

    def test_additive_rejects_shader_fallback_before_accepting_metrics(self):
        capture = self.function('capture')
        additive = self.function('additive_case')
        self.assertIn('assert_clean_log', capture)
        self.assertLess(additive.index('capture '),
                        additive.index('glass-render-order-metrics.py" additive'))

    def test_capture_serializes_default_opacity_as_kdl_float(self):
        with tempfile.TemporaryDirectory() as out:
            script = (
                'write_config() { printf "window-rule {\\n}\\n" > "$1"; }\n'
                'start_nested() { :; }\nspawn_client() { :; }\nsleep() { :; }\n'
                'probe_rect() { :; }\nshot() { :; }\nae() { METRIC=0; }\n'
                'assert_zero() { :; }\nstop_nested() { :; }\nassert_clean_log() { :; }\n'
                'validate_config() { :; }\n' +
                self.function('capture') +
                '\nOUT=$1; NIRI=/niri; capture default "noise 0"; '
                'grep -Fx "    opacity 1.0" "$OUT/default.kdl"')
            result = subprocess.run(['bash', '-eu', '-c', script, 'test', out],
                                    text=True, capture_output=True, env=process_env(out))
            self.assertEqual(result.returncode, 0, result.stderr)

    def test_capture_validates_the_generated_single_response_config_before_launch(self):
        with tempfile.TemporaryDirectory() as out:
            script = (
                'write_config() { printf "focus \\\"none\\\"\\nring-beam-speed 0\\n" > "$1"; }\n'
                'validate_config() { grep -c "^focus " "$2" >> "$OUT/order"; echo validate >> "$OUT/order"; }\n'
                'start_nested() { echo start >> "$OUT/order"; }\n'
                'spawn_client() { :; }\nsleep() { :; }\nprobe_rect() { :; }\nshot() { :; }\n'
                'ae() { METRIC=0; }\nassert_zero() { :; }\nstop_nested() { :; }\nassert_clean_log() { :; }\n' +
                self.function('capture') +
                '\nOUT=$1; NIRI=/niri; capture ring "noise 0" /niri ring-light; cat "$OUT/order"; '
                'grep -Fx "focus \\\"ring-light\\\"" "$OUT/ring.kdl"; grep -cx "ring-beam-speed 0" "$OUT/ring.kdl"')
            result = subprocess.run(['bash', '-eu', '-c', script, 'test', out],
                                    text=True, capture_output=True, env=process_env(out))
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(result.stdout.splitlines()[:3], ['1', 'validate', 'start'])

    def test_within_measurements_pass_the_profile_and_interval_inputs_to_reach(self):
        with tempfile.TemporaryDirectory() as out:
            script = (
                'python3() { printf "%s\\n" "$*" > "$OUT/call"; echo "{}"; }\n'
                'fail() { echo "$*" >&2; exit 1; }\n' +
                self.functions('profile_reach', 'attenuation_ratio', 'attenuation_reach') +
                '\nOUT=$1; HERE=/fixture; PX=10; PY=20; PW=100; PH=200; '
                'profile_reach rough on off 5 2.6 20 12 0.5 60 8 1 40; '
                'cat "$OUT/call"; attenuation_reach atten dense-on dense-off white-on white-off 20 2.6 80 12 70 27 20 3; cat "$OUT/call"')
            result = subprocess.run(['bash', '-eu', '-c', script, 'test', out],
                                    text=True, capture_output=True, env=process_env(out))
            self.assertEqual(result.returncode, 0, result.stderr)
            lines = result.stdout.splitlines()
            self.assertIn('--profile 60 8 1 40', lines[1])
            self.assertIn('--attenuation-images', lines[-1])
            self.assertIn(f'{out}/dense-on.png {out}/dense-off.png {out}/white-on.png {out}/white-off.png',
                          lines[-1])
            self.assertIn('--attenuation-rect 70 27 20 3', lines[-1])

    @unittest.skipUnless(shutil.which('magick'), 'ImageMagick is required for positive face probes')
    def test_positive_face_gate_requires_more_than_one_code(self):
        with tempfile.TemporaryDirectory() as out:
            out = Path(out)
            pixels = {
                'off': bytes([100, 100, 100]) * 2,
                'one': bytes([101, 101, 101]) * 2,
                'two': bytes([102, 102, 102]) * 2,
                'red-two': bytes([102, 100, 100]) * 2,
            }
            for name, data in pixels.items():
                (out / f'{name}.png').write_bytes(b'P6\n2 1\n255\n' + data)
            script = (
                'fail() { exit 1; }\n'
                'assert_greater() { awk -v a="$2" -v b="$3" "BEGIN { exit !(a > b) }" || fail; }\n' +
                self.function('assert_changed') +
                '\nOUT=$1; assert_changed positive "$2" off 2x1+0+0')
            for name, expected in (('one', 1), ('two', 0), ('red-two', 0)):
                with self.subTest(name=name):
                    result = subprocess.run(['bash', '-eu', '-c', script, 'test', str(out), name],
                                            text=True, capture_output=True, env=process_env(out))
                    self.assertEqual(result.returncode, expected, result.stderr)

    def test_within_aurora_generates_one_distortion_node_and_attenuation_skips_reach_bound(self):
        with tempfile.TemporaryDirectory() as out:
            script = (
                'OUT=$1/run; NIRI_MATERIAL_WORK_ROOT=/tmp; XDG_RUNTIME_DIR=$1/runtime; CAPTURE_META=:; mkdir -p "$XDG_RUNTIME_DIR"\n'
                # Sourcing the lib paints the wallpaper; this test reads only configs.
                'magick() { :; }\n'
                '. "$2"\n'
                'GLASS_BASELINE=("distortion 0 scale=0.5")\n'
                'FOCUS_RESPONSE=none; RESPONSE_EXTRA=; WALL=wall; TOP_EXTRA=\n'
                'capture() { GLASS_EXTRA="$2"; write_config "$OUT/$1.kdl"; }\n'
                'roi() { :; }\nae() { METRIC=0; }\nassert_zero() { :; }\nassert_changed() { :; }\n'
                'attenuation_reach() { printf "%s\\n" "$*" > "$OUT/attenuation"; }\n'
                'within_ring() { :; }\n' +
                self.functions('within_aurora', 'within_attenuation') +
                '\nNIRI=/niri; PX=10; PY=20; face_roi() { echo 1x1+0+0; }; '
                'within_aurora; within_attenuation; '
                '[ "$(sed "s/^ *//" "$OUT/within-aurora-distortion.kdl" | grep -c "^distortion ")" -eq 1 ]; '
                'grep -Fx "        distortion 0.4" "$OUT/within-aurora-distortion.kdl"; cat "$OUT/attenuation"')
            lib = Path(__file__).resolve().parents[2] / 'scripts/capture/glass-optic-smoke-lib.sh'
            result = subprocess.run(['bash', '-eu', '-c', script, 'test', out, str(lib)],
                                    text=True, capture_output=True, env=process_env(out))
            self.assertEqual(result.returncode, 0, result.stderr)
            configs = {
                name: (Path(out) / 'run' / f'{name}.kdl').read_text()
                for name in ('within-aurora-light-ior-1', 'within-aurora-light-ior-6',
                             'within-aurora-distortion')
            }
            for name, config in configs.items():
                self.assertEqual(config.count('thickness '), 1)
                self.assertIn('        thickness 200', config)
            self.assertIn('        light-ior 1', configs['within-aurora-light-ior-1'])
            self.assertIn('        light-ior 6', configs['within-aurora-light-ior-6'])
            self.assertEqual(
                configs['within-aurora-light-ior-1'].replace('light-ior 1', 'light-ior value'),
                configs['within-aurora-light-ior-6'].replace('light-ior 6', 'light-ior value'),
            )
            self.assertEqual(
                configs['within-aurora-distortion'].replace('distortion 0.4', 'distortion 0'),
                configs['within-aurora-light-ior-6'],
            )
            self.assertIn('within-aurora within-aurora-dense-on', result.stdout)

    def test_old_ring_rest_measurement_pins_roughness_and_response_values(self):
        ring = (Path(__file__).resolve().parents[2] /
                'scripts/capture/focus-ring-light.sh').read_text()
        for value in ('roughness 0', 'ring-color "#ccccff"',
                      'RING_GAP=5', 'RING_WIDTH=2.6', '--scatter 0'):
            self.assertIn(value, ring)

    def test_old_ring_writes_all_baseline_rest_selector_and_motion_configs(self):
        with tempfile.TemporaryDirectory() as out:
            functions = ('with_response assert_pinned_geometry assert_rest_glass '
                         'assert_pinned_response write_baseline_config write_capture_config').split()
            script = (
                'PIN_IOR=1.02; PIN_THICKNESS=41.7; PIN_BEVEL=11; PIN_OFFSET=1; '\
                'RING_GAP=5; RING_WIDTH=2.6; WORK=$1\n'
                'DARK_ACTIVE=$\'material "dark" {\\n    ior 1.02\\n    thickness 41.7\\n    bevel 11\\n    offset-x 1\\n    offset-y 1\\n    roughness 0\\n}\'\n'
                'DARK_INACTIVE=$\'material "dark-inactive" {\\n    ior 1.02\\n    thickness 41.7\\n    bevel 11\\n    offset-x 1\\n    offset-y 1\\n    roughness 0.5\\n}\'\n'
                'MEAS_ACTIVE=$DARK_ACTIVE; MEAS_INACTIVE=${DARK_INACTIVE/roughness 0.5/roughness 0}\n'
                'layout_block() { :; }; validate() { :; }\n' +
                '\n'.join(self.focus_function(name) for name in functions) +
                '\nRESP_ON=\'ring-beam-speed 0;\'; RESP_OFF=\'focus "none"; accent "none"; ring-beam-speed 0;\'\n'
                'write_baseline_config "$WORK/baseline.kdl"\n'
                'grep -Fqx "    roughness 0.5" "$WORK/baseline.kdl"\n'
                'for response in "$RESP_ON" "$RESP_OFF" '
                '\'accent "ring"; focus "ring-light"; ring-beam-speed 0;\' '
                '\'accent "ring"; focus "none"; ring-beam-speed 0;\' '
                '\'accent "none"; focus "ring-light"; ring-beam-speed 0;\' '
                '\'accent "none"; focus "none"; ring-beam-speed 0;\' '
                '\'ring-beam-speed 3000;\' '\
                '; do write_capture_config "$WORK/cfg-$RANDOM.kdl" "$response" "slowdown 6;"; done\n'
                'for config in "$WORK"/cfg-*.kdl; do '
                '[ "$(grep -cF \"ring-color \\\"#ccccff\\\"\" "$config")" -eq 2 ]; '
                '[ "$(grep -cF "ring-gap 5" "$config")" -eq 2 ]; '
                '[ "$(grep -cF "ring-width 2.6" "$config")" -eq 2 ]; done')
            result = subprocess.run(['bash', '-eu', '-c', script, 'test', out],
                                    text=True, capture_output=True, env=process_env(out))
            self.assertEqual(result.returncode, 0, result.stderr)

    @unittest.skipUnless(os.environ.get('MATERIAL_RETAINED_NIRI'),
                         'set MATERIAL_RETAINED_NIRI to validate generated KDL')
    def test_old_ring_replaces_inherited_default_response_with_retained_candidate(self):
        niri = Path(os.environ['MATERIAL_RETAINED_NIRI'])
        self.assertTrue(niri.is_file(), niri)
        with tempfile.TemporaryDirectory() as out:
            functions = ('with_response assert_pinned_geometry assert_rest_glass '
                         'assert_pinned_response write_baseline_config write_capture_config').split()
            material = (
                'material "dark" {\n'
                '    glass {\n'
                '        ior 1.02\n        thickness 41.7\n        bevel 11\n'
                '        offset-x 1\n        offset-y 1\n        roughness 0\n'
                '    }\n'
            )
            inherited = (material +
                         '    response "default" {\n'
                         '        accent "ring"\n        focus "ring-light"\n'
                         '        ring-color "#ccccff"\n        ring-beam-speed 600\n'
                         '    }\n}').rstrip()
            inactive = inherited.replace('"dark"', '"dark-inactive"')
            no_response = (material + '}').rstrip()
            def ansi(value):
                return "$'" + value.replace('\\', '\\\\').replace("'", "\\'").replace('\n', '\\n') + "'"
            script = (
                'PIN_IOR=1.02; PIN_THICKNESS=41.7; PIN_BEVEL=11; PIN_OFFSET=1; '
                'RING_GAP=5; RING_WIDTH=2.6; WORK=$1; NIRI=$2\n'
                f'DARK_ACTIVE={ansi(inherited)}\n'
                f'DARK_INACTIVE={ansi(inactive)}\n'
                'MEAS_ACTIVE=$DARK_ACTIVE; MEAS_INACTIVE=$DARK_INACTIVE\n'
                f'NO_RESPONSE={ansi(no_response)}\n'
                'layout_block() { printf "layout {\\n    focus-ring { off; }\\n}\\n"; }; '
                'validate() { "$NIRI" validate -c "$1"; }\n' +
                '\n'.join(self.focus_function(name) for name in functions) +
                '\nRESP_ON=\'ring-beam-speed 0;\'; RESP_OFF=\'focus "none"; accent "none"; ring-beam-speed 0;\'\n'
                'write_baseline_config "$WORK/baseline.kdl"\n'
                'for response in "$RESP_ON" "$RESP_OFF" '
                '\'accent "ring"; focus "ring-light"; ring-beam-speed 0;\' '
                '\'accent "ring"; focus "none"; ring-beam-speed 0;\' '
                '\'accent "none"; focus "ring-light"; ring-beam-speed 0;\' '
                '\'accent "none"; focus "none"; ring-beam-speed 0;\' '
                '\'ring-beam-speed 3000;\'; do write_capture_config "$WORK/cfg-$RANDOM.kdl" "$response" "slowdown 6;"; done\n'
                '{ layout_block; with_response "$NO_RESPONSE" "$RESP_ON"; } > "$WORK/no-response.kdl"\n'
                'validate "$WORK/no-response.kdl"\n'
                'for config in "$WORK"/*.kdl; do '
                '[ "$(grep -cF \'response "default"\' "$config")" -eq 2 ] || '
                '[ "$(basename "$config")" = no-response.kdl ]; done\n'
                '[ "$(grep -cF \'response "default"\' "$WORK/no-response.kdl")" -eq 1 ]\n'
            )
            result = subprocess.run(['bash', '-eu', '-c', script, 'test', out, str(niri)],
                                    text=True, capture_output=True, env=process_env(out))
            self.assertEqual(result.returncode, 0, result.stderr)

    def test_old_aurora_gpu_case_cools_before_trace(self):
        aurora = (Path(__file__).resolve().parents[2] /
                  'scripts/capture/glass-aurora-smoke.sh').read_text()
        match = re.search(r'^gpu_case\(\) \{.*?^}', aurora, re.S | re.M)
        self.assertIsNotNone(match)
        with tempfile.TemporaryDirectory() as out:
            script = (
                'date() { echo 2026-09-18T12:00:00-04:00; }\n'
                'sleep() { echo "sleep:$1" >> "$OUT/order"; }\n'
                'trace_run() { echo "trace:$1" >> "$OUT/order"; }\n'
                'gpu_median_ns() { echo 1; }\n' + match.group() +
                '\nOUT=$1; TICK=tick; gpu_case zero 2')
            result = subprocess.run(['bash', '-eu', '-c', script, 'test', out],
                                    text=True, capture_output=True, env=process_env(out))
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual((Path(out) / 'order').read_text().splitlines(),
                             ['sleep:30', 'trace:gpu-zero-2'])
            self.assertEqual((Path(out) / 'cost-cooldown.log').read_text().splitlines(), [
                '2026-09-18T12:00:00-04:00 gpu-zero-2 cooldown start (30s)',
                '2026-09-18T12:00:00-04:00 gpu-zero-2 cooldown complete',
            ])

    def test_resize_flex_uses_frozen_clock_check_without_capture_setup(self):
        root = Path(__file__).resolve().parents[2]
        for status in (0, 19):
            with self.subTest(status=status), tempfile.TemporaryDirectory() as out:
                out = Path(out)
                runner = out / 'just'
                runner.write_text(
                    '#!/bin/sh\nprintf "%s\\n" "$PWD" "$@" > "$FLEX_TEST_LOG"\n'
                    'exit "$FLEX_TEST_EXIT"\n')
                runner.chmod(0o755)
                env = dict(HOME=str(out), PATH=str(out) + ':' + os.defpath,
                           CASES='resize-flex', NIRI=str(out / 'missing-niri'),
                           XDG_RUNTIME_DIR=str(out / 'runtime'),
                           XDG_STATE_HOME=str(out / 'state'),
                           NIRI_MATERIAL_WORK_ROOT=str(out / 'captures'),
                           FLEX_TEST_LOG=str(out / 'invocation'),
                           FLEX_TEST_EXIT=str(status))
                result = subprocess.run(
                    ['bash', str(root / 'scripts/capture/focus-ring-light.sh')],
                    env=env, text=True, capture_output=True)
                self.assertEqual(result.returncode, status, result.stderr)
                self.assertEqual((out / 'invocation').read_text().splitlines(), [
                    str(root), 'test-one', '-p', 'niri', 'ring_tracks_face_during_resize',
                ])
                self.assertFalse((out / 'runtime').exists())
                self.assertFalse((out / 'captures').exists())

    def test_old_ring_records_per_frame_motion_reach_timing_and_geometry(self):
        ring = (Path(__file__).resolve().parents[2] /
                'scripts/capture/focus-ring-light.sh').read_text()
        for value in ('motion_pair_burst()', 'motion_record()', 'ring-motion-$label-move',
                      'ring-motion-$label-resize', 'ring-beam-speed 3000', 'toggles_start',
                      'window_layout_json', 'animated slab geometry',
                      'set-column-width +200', 'move-column-right'):
            self.assertIn(value, ring)
        self.assertNotIn('motion_window()', ring)
        self.assertNotIn('maximum interior reach', self.focus_function('motion_record'))

    def test_old_ring_motion_moves_the_tracked_rightmost_column(self):
        motion = self.focus_function('case_ring_motion')
        self.assertIn('move-column-left', motion)
        self.assertNotIn('move-column-right', motion)

        # `open_scene` tracks the rightmost (column 2) kitty. Niri ignores a
        # right move at that edge; moving left must therefore change the
        # tracked column before the labeled move burst is requested.
        def move_column(column, direction):
            return column - 1 if direction == 'left' and column > 0 else column

        self.assertEqual(move_column(2, 'right'), 2)
        self.assertEqual(move_column(2, 'left'), 1)

    def test_within_aurora_motion_records_frames_and_ipc_geometry_without_repeat_gate(self):
        aurora = self.function('within_aurora_motion')
        for value in ('distortion 0.4', 'jelly-flex 0.004', 'set-column-width +100',
                      'aurora-motion-$i', 'aurora-motion-geometry.txt'):
            self.assertIn(value, aurora)
        self.assertNotIn('jelly-flex 1', aurora)
        self.assertNotIn('assert_zero', aurora)

    @unittest.skipUnless(os.environ.get('MATERIAL_RETAINED_NIRI'),
                         'set MATERIAL_RETAINED_NIRI to validate generated KDL')
    def test_remaining_within_configs_validate_with_retained_candidate(self):
        niri = Path(os.environ['MATERIAL_RETAINED_NIRI'])
        self.assertTrue(niri.is_file(), niri)
        with tempfile.TemporaryDirectory() as out:
            script = (
                'OUT=$1/run; NIRI_MATERIAL_WORK_ROOT=/tmp; XDG_RUNTIME_DIR=$1/runtime; CAPTURE_META=:; mkdir -p "$OUT" "$XDG_RUNTIME_DIR"\n'
                '. "$2"\n'
                'GLASS_BASELINE=("distortion 0 scale=0.5")\n'
                'FOCUS_RESPONSE=none; RESPONSE_EXTRA=; WALL=wall; TOP_EXTRA=\n'
                'fail() { echo "$*" >&2; exit 1; }; start_nested() { :; }; spawn_client() { :; }; '\
                'sleep() { :; }; probe_rect() { :; }; shot() { :; }; ae() { METRIC=0; }; '\
                'assert_zero() { :; }; stop_nested() { :; }; assert_clean_log() { :; }; '\
                'reach_case() { :; }; attenuation_reach() { :; }; roi() { :; }; msg() { :; }; '\
                'python3() { printf "{}\\n"; }\n' +
                self.functions('validate_config', 'capture', 'within_ring', 'within_aurora_motion',
                               'within_attenuation', 'within_opaque', 'additive_case', 'within_additive') +
                '\nHERE=$(dirname "$2"); NIRI="$3"; PX=10; PY=20; face_roi() { echo 1x1+0+0; }; '\
                'within_aurora_motion; within_attenuation; within_opaque; within_additive')
            lib = Path(__file__).resolve().parents[2] / 'scripts/capture/glass-optic-smoke-lib.sh'
            result = subprocess.run(['bash', '-eu', '-c', script, 'test', out, str(lib), str(niri)],
                                    text=True, capture_output=True, env=process_env(out))
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            generated = Path(out) / 'run'
            for name in ('aurora-motion.kdl', 'within-aurora-dense-on.kdl',
                         'within-opaque-on.kdl', 'aurora-n0.5-on.kdl',
                         'ring-n0.5-on.kdl', 'iridescence-n0.5-on.kdl'):
                self.assertTrue((generated / name).is_file(), name)

    def test_additive_uses_face_for_aurora_and_chamfer_for_surface_lights(self):
        with tempfile.TemporaryDirectory() as out:
            script = (
                'capture() { :; }\nrg() { return 1; }\n'
                'python3() { echo "$*"; }\nretain_failure() { :; }\n' +
                self.function('additive_case') +
                '\nOUT=$1; HERE=/fixture; NIRI=/niri; PX=40; PY=40; '
                'additive_case "$2" off on none')
            for name, rect in (('aurora', '--rect 100 160 200 400'),
                               ('ring', '--rect 36 160 20 400'),
                               ('iridescence', '--rect 36 160 20 400')):
                with self.subTest(name=name):
                    result = subprocess.run(['bash', '-eu', '-c', script, 'test', out, name],
                                            text=True, capture_output=True, env=process_env(out))
                    self.assertEqual(result.returncode, 0, result.stderr)
                    self.assertIn(rect, result.stdout)

    @unittest.skipUnless(shutil.which('magick'), 'ImageMagick is required for pixel probes')
    def test_signed_transfer_helpers_reject_black_clipped_and_wrong_solid_output(self):
        with tempfile.TemporaryDirectory() as out:
            out = Path(out)
            pixels = {
                'off': bytes([0, 0, 0]) * 400,
                'black': bytes([0, 0, 0]) * 400,
                'informative': (bytes([0, 0, 0, 64, 64, 64]) * 200),
                'clipped': (bytes([0, 0, 0, 255, 255, 255]) * 200),
                'solid': bytes([255, 0, 73]) * 400,
                'wrong': bytes([255, 0, 76]) * 400,
            }
            for name, data in pixels.items():
                (out / f'{name}.png').write_bytes(b'P6\n20 20\n255\n' + data)
            script = (
                'fail() { echo "$*" >&2; exit 1; }\n'
                'is_number() { [[ $1 =~ ^-?[0-9]+([.][0-9]+)?([eE][-+]?[0-9]+)?$ ]]; }\n'
                'assert_greater() { awk -v a="$2" -v b="$3" "BEGIN { exit !(a > b) }" || fail "$1"; }\n'
                'assert_positive() { awk -v a="$2" "BEGIN { exit !(a > 0) }" || fail "$1"; }\n' +
                self.lib_function('one_code') + '\n' +
                self.functions('metric_grain', 'midrange_share',
                               'assert_informative_grain', 'uniform_rgb_error',
                               'assert_uniform_rgb') +
                '\nOUT=$1; HERE=$2; case=$3; quantum_code=$(one_code); '
                'awk -v q="$quantum_code" "BEGIN { exit !(q > 0.01) }" || fail "one_code unexpectedly normalized"; '
                'case $case in '
                'informative) assert_informative_grain ok informative off 0 0 20 20 ;; '
                'black) assert_informative_grain bad black off 0 0 20 20 ;; '
                'clipped) assert_informative_grain bad clipped off 0 0 20 20 ;; '
                'solid) assert_uniform_rgb solid solid 0 0 20 20 255 0 73.488 ;; '
                'wrong) assert_uniform_rgb wrong wrong 0 0 20 20 255 0 73.488 ;; esac')
            metrics = str(Path(__file__).resolve().parents[2] / 'scripts/capture')
            for case, expected in (('informative', 0), ('black', 1), ('clipped', 1),
                                   ('solid', 0), ('wrong', 1)):
                with self.subTest(case=case):
                    result = subprocess.run(['bash', '-eu', '-c', script, 'test', str(out),
                                             metrics, case], text=True, capture_output=True, env=process_env(out))
                    self.assertEqual(result.returncode == 0, expected == 0,
                                     result.stdout + result.stderr)

    def test_gpu_trace_waits_before_strict_settle_then_checks_log_and_median(self):
        with tempfile.TemporaryDirectory() as out:
            script = (
                'fail() { exit 1; }\n'
                'date() { echo 2026-09-18T12:00:00-04:00; }\n'
                'sleep() { echo "sleep:$1" >> "$OUT/order"; }\n'
                'trace_run() { echo trace >> "$OUT/order"; }\n'
                'assert_clean_log() { echo clean >> "$OUT/order"; }\n'
                'gpu_median_ns() { echo median >> "$OUT/order"; echo 1; }\n' +
                self.function('gpu_case') +
                '\nOUT=$1; BASE_NIRI_TRACY=/base; NIRI_TRACY=/candidate; TICK=tick; '
                'gpu_case active 1')
            result = subprocess.run(['bash', '-eu', '-c', script, 'test', out],
                                    text=True, capture_output=True, env=process_env(out))
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual((Path(out) / 'order').read_text().splitlines(),
                             ['sleep:30', 'trace', 'clean', 'median'])
            self.assertEqual((Path(out) / 'cost-cooldown.log').read_text().splitlines(), [
                '2026-09-18T12:00:00-04:00 gpu-active-1 cooldown start (30s)',
                '2026-09-18T12:00:00-04:00 gpu-active-1 cooldown complete',
            ])

    def test_gpu_trace_propagates_strict_settle_refusal_after_wait(self):
        with tempfile.TemporaryDirectory() as out:
            script = (
                'date() { echo 2026-09-18T12:00:00-04:00; }\n'
                'sleep() { echo "sleep:$1" >> "$OUT/order"; }\n'
                'trace_run() { echo trace >> "$OUT/order"; return 23; }\n'
                'assert_clean_log() { echo unexpected-clean >> "$OUT/order"; }\n'
                'gpu_median_ns() { echo unexpected-median >> "$OUT/order"; echo 1; }\n' +
                self.function('gpu_case') +
                '\nOUT=$1; BASE_NIRI_TRACY=/base; NIRI_TRACY=/candidate; TICK=tick; '
                'gpu_case active 2')
            result = subprocess.run(['bash', '-eu', '-c', script, 'test', out],
                                    text=True, capture_output=True, env=process_env(out))
            self.assertEqual(result.returncode, 23, result.stderr)
            self.assertEqual((Path(out) / 'order').read_text().splitlines(),
                             ['sleep:30', 'trace'])
            self.assertFalse((Path(out) / 'gpu-active.medians').exists())

    def test_scope_dispatch_never_runs_cost_from_pixel_scope(self):
        script = (
            'pixel_matrix() { echo pixels; }\ncost_matrix() { echo cost; }\n'
            'behind_matrix() { pixel_matrix; cost_matrix; }\n'
            'additive_case() { echo red; }\n' + self.function('run_scope') +
            '\nMODE=verify; SCOPE=$1; run_scope')
        for scope, expected in (('pixels', ['pixels']), ('cost', ['cost']),
                                ('all', ['pixels', 'cost'])):
            with self.subTest(scope=scope):
                result = subprocess.run(['bash', '-eu', '-c', script, 'test', scope],
                                        text=True, capture_output=True, env=process_env(self.enterContext(tempfile.TemporaryDirectory())))
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(result.stdout.splitlines(), expected)

    def test_cost_scope_rejects_capture_override_before_preflight(self):
        validate = self.function('validate_scope')
        self.assertLess(self.SCRIPT.index('validate_scope || exit'),
                        self.SCRIPT.index('capture_preflight headless'))
        script = validate + '\nSCOPE=$1; CAPTURE_META=${2-}; validate_scope'
        refused = subprocess.run(['bash', '-eu', '-c', script, 'test', 'cost', '/waiver'],
                                 text=True, capture_output=True, env=process_env(self.enterContext(tempfile.TemporaryDirectory())))
        self.assertNotEqual(refused.returncode, 0)
        allowed = subprocess.run(['bash', '-eu', '-c', script, 'test', 'pixels', '/waiver'],
                                 text=True, capture_output=True, env=process_env(self.enterContext(tempfile.TemporaryDirectory())))
        self.assertEqual(allowed.returncode, 0, allowed.stderr)

    def test_explicit_retained_candidate_inputs_skip_build(self):
        with tempfile.TemporaryDirectory() as directory:
            directory = Path(directory)
            for name in ('niri', 'niri-tracy'):
                path = directory / name
                path.write_text(name)
                path.chmod(0o755)
            record = directory / 'capture.json'
            record.write_text('{}')
            script = (
                'build_binaries() { echo unexpected-build >&2; exit 9; }\n'
                'fail() { echo "$*" >&2; exit 1; }\n' + self.function('select_binaries') +
                '\nMODE=verify; CANDIDATE_NIRI=$1; CANDIDATE_NIRI_TRACY=$2; '
                'CANDIDATE_BUILD_RECORD=$3; select_binaries; '
                'printf "%s|%s|%s\\n" "$NIRI" "$NIRI_TRACY" "$CANDIDATE_BUILD_RECORD"')
            result = subprocess.run(['bash', '-eu', '-c', script, 'test',
                                     str(directory / 'niri'), str(directory / 'niri-tracy'),
                                     str(record)], text=True, capture_output=True, env=process_env(directory))
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(result.stdout.strip(),
                             f'{directory / "niri"}|{directory / "niri-tracy"}|{record}')
