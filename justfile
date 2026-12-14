# Front door: `just test-one <nextest args>` while editing; `just check-hygiene` for
# fast static hygiene and consistency checks; `just test-full` to force the full Rust
# suite regardless of `.tt.toml`. Docs-only commits take the mandatory hygiene route.
# `check-code` (rustfmt only) runs by default on every non-docs route. CI-covered pushes
# add `check-code-fast` + `test-push-fast`; other pushes add `check-code-full` + `test`.
# The git hooks time mandatory staging/hygiene on their `hook-*` targets and chain
# skippable broad targets as subsequent dependencies (`&&`) so `tools/tt` prices and
# governs each stage cleanly.
# Every recipe runs through the vendored timing wrapper tools/tt (ops bin/tt).
# The host recipes run their command under `host-budget run`, which sets
# CARGO_BUILD_JOBS and NEXTEST_TEST_THREADS from the host's CPU budget; the ci-
# recipes do not, since CI has no ops tooling.

set quiet
set positional-arguments

tt := "python3 tools/tt"

# Commands shared by the recipes and hooks. Avoid single quotes inside them.
# fast_cmd selects affected Rust packages; test_cmd stays Rust-only for CI.
# check_hygiene_cmd runs mandatory hygiene (ops-check, ops-docs check), target
# isolation, static lifecycle path coverage, and repository consistency checks.
# check_code_cmd runs rustfmt only and is not a broad target, so it runs by default.
# check_code_fast_cmd and check_code_full_cmd add clippy and tooling tests. A commit
# identity leaked into .git/config is refused by the global identity-check git hook.
nextest_cmd := "cargo nextest run --status-level fail --final-status-level fail"
fast_cmd := "python3 scripts/gates/test-affected --status-level fail --final-status-level fail"
one_cmd := nextest_cmd
test_cmd := "cargo test --all --exclude niri-visual-tests"
# Explicit flags override a caller's exported fast mode.
tooling_fast_cmd := "env NIRI_TOOLING_FAST=1 python3 -m scripts.testing.tooling_tests --fast 2>&1"
tooling_full_cmd := "env NIRI_TOOLING_FAST=0 python3 -m scripts.testing.tooling_tests --full 2>&1"
tooling_paths_cmd := "env NIRI_TOOLING_FAST=0 python3 -m scripts.testing.tooling_tests --check-paths"
hygiene_cmd := "python3 tools/ops-check && python3 tools/ops-docs check"
target_dir_cmd := "python3 scripts/gates/target-dir-check"
check_after_cmd := "tasks check && python3 scripts/gates/upstream-report --check && python3 scripts/gates/package-pin --check"
check_hygiene_cmd := hygiene_cmd + " && " + target_dir_cmd + " && " + tooling_paths_cmd + " && " + check_after_cmd
docs_check_cmd := check_hygiene_cmd
check_code_cmd := "rustup run nightly cargo fmt --all -- --check"
clippy_cmd := "cargo clippy --all --all-targets"
check_code_fast_cmd := clippy_cmd + " && " + tooling_fast_cmd
check_code_full_cmd := clippy_cmd + " && " + tooling_full_cmd

# docs_paths holds root guides only: material docs and wiki contain Rust test
# inputs, so they take a code route. Both routes keep the consistency checks.
tooling_full_paths := "scripts/__init__.py scripts/capture/__init__.py scripts/gates/__init__.py scripts/testing/*.py tests/__init__.py tests/capture/__init__.py tests/testing/__init__.py tests/fixtures/__init__.py tests/fixtures/capture/*.py scripts/capture/optic_settling.py scripts/capture/screencast_consumer.py tests/fixtures/capture/fake_screencast.py tests/capture/test_optic_settling.py tests/capture/test_screencast_consumer.py tests/capture/test_vt_lib.py scripts/testing/tooling_tests.py tests/testing/test_tooling_tests.py scripts/testing/hermetic_git.py scripts/capture/vt-lib.sh scripts/capture/niri-stop-lib.sh scripts/capture/optic-settling-smoke.sh scripts/capture/glass-optic-smoke-lib.sh scripts/capture/*-client.c .githooks/* justfile .github/workflows/* .tt.toml"
docs_paths := "README.md AGENTS.md CLAUDE.md identity.toml CONTRIBUTING.md"
# The hooks regenerate and stage the divergence report before checking it: its
# seam line counts move with nearly every source commit. `check` and CI only check.
stage_report_cmd := "python3 scripts/gates/upstream-report --stage"

# ci.yml has an unfiltered push trigger; its test job runs the full suite on origin.
ci_suite_refs := "refs/heads/* refs/tags/*"
ci_remote := "origin"
# Fixed fast set: config (including material parameters/wiki examples) and IPC.
# Compositor tests run in the affected inner loop and full CI suite. A HEAD-based
# selector would miss committed pushes; rerunning all compositor tests costs 30s.
push_fast_cmd := nextest_cmd + " --package niri-config --package niri-ipc"

# A fresh checkout, right after `git worktree add`: the hooks, .worktrees off the
# synced tree (work-link, when this machine has dotfiles; its own exit status when
# present), and a cargo target dir of its own (scripts/gates/target-dir-check).
setup_cmd := "git config core.hooksPath .githooks && if command -v work-link >/dev/null; then work-link --ensure .worktrees; fi && python3 scripts/gates/target-dir-check"

setup:
    {{tt}} setup -- sh -c '{{setup_cmd}}'

# Regenerate the identity regions in README.md and AGENTS.md from identity.toml; the
# only thing that edits them, and every check route refuses a commit while they are stale.
docs:
    {{tt}} docs -- python3 tools/ops-docs write

# Focused nextest arguments, preserved verbatim; override one_cmd for tooling tests.
test-one +args:
    {{tt}} test-one -- host-budget run -- sh -c '{{one_cmd}} "$@" 2>&1' test-one "$@"

# Affected-only Rust packages (broad target governed by `.tt.toml` when present).
test-fast:
    {{tt}} test-fast -- host-budget run -- sh -c '{{fast_cmd}}'

# The full Rust suite (broad target governed by `.tt.toml` when present).
test:
    {{tt}} test -- host-budget run -- sh -c '{{test_cmd}} -- --quiet'

# Deliberate local full Rust suite, forced regardless of `.tt.toml`.
test-full:
    TT_FORCE=1 '{{just_executable()}}' --justfile '{{justfile()}}' test

# Fixed config and IPC nextest slice for CI-covered pushes (broad target).
test-push-fast:
    {{tt}} test-push-fast -- host-budget run -- sh -c '{{push_fast_cmd}} 2>&1'

# Mandatory static hygiene, target isolation, path coverage, and consistency checks.
check-hygiene:
    {{tt}} check-hygiene -- host-budget run -- sh -c '{{check_hygiene_cmd}}'

# Rustfmt check only: runs by default, compiles no crates.
check-code:
    {{tt}} check-code -- host-budget run -- sh -c '{{check_code_cmd}}'

# Broad clippy + fast parallel tooling + post-test identity check.
check-code-fast:
    {{tt}} check-code-fast -- host-budget run -- sh -c '{{check_code_fast_cmd}}'

# Broad clippy + full parallel tooling + post-test identity check.
check-code-full:
    {{tt}} check-code-full -- host-budget run -- sh -c '{{check_code_full_cmd}}'

# Mandatory hygiene followed by skippable fast code checks.
check: check-hygiene check-code check-code-fast

# Mandatory hygiene followed by skippable full code checks.
check-full: check-hygiene check-code check-code-full

gate: check-full test

# Ordinary code commits: mandatory report staging + hygiene, then `check-code` (rustfmt) and `check-code-fast`.
hook-pre-commit: && check-code check-code-fast
    {{tt}} hook-pre-commit-fast -- host-budget run -- sh -c '{{stage_report_cmd}} && {{check_hygiene_cmd}}'

# Lifecycle subjects and gate wiring: mandatory report staging + hygiene, then `check-code` and `check-code-full`.
hook-pre-commit-full: && check-code check-code-full
    {{tt}} hook-pre-commit -- host-budget run -- sh -c '{{stage_report_cmd}} && {{check_hygiene_cmd}}'

# Docs/task-only commits retain mandatory staging + hygiene without compiling Rust.
hook-pre-commit-docs:
    {{tt}} hook-pre-commit-docs -- host-budget run -- sh -c '{{stage_report_cmd}} && {{docs_check_cmd}}'

# CI-covered pushes: mandatory hygiene, then `check-code`, `check-code-fast` and `test-push-fast`.
hook-pre-push-fast: && check-code check-code-fast test-push-fast
    {{tt}} hook-pre-push-fast -- host-budget run -- sh -c '{{check_hygiene_cmd}}'

# Other pushes: mandatory hygiene, then `check-code`, `check-code-full` and `test`.
hook-pre-push: && check-code check-code-full test
    {{tt}} hook-pre-push -- host-budget run -- sh -c '{{check_hygiene_cmd}}'

# Separate full tooling job: guarded optional skips, no host-budget dependency.
ci-tooling-test:
    {{tt}} ci-tooling-test -- sh -c 'env NIRI_TOOLING_FAST=0 python3 -m scripts.testing.tooling_tests --full --ci 2>&1'

# Rust CI runs the full suite with captured success output and quiet status lines.
ci-test:
    {{tt}} ci-test -- sh -c '{{test_cmd}} -- --quiet'

# CI's randomized-and-slow job; it sets RUN_SLOW_TESTS and the proptest limits.
ci-test-release:
    {{tt}} ci-test-release -- sh -c '{{test_cmd}} --release -- --quiet'

# Pin the Arch package on a commit (default HEAD) and derive pkgver, the source
# commit, and NIRI_BUILD_COMMIT from it. `check` verifies the three still agree.
package-pin commit="HEAD":
    python3 scripts/gates/package-pin {{commit}}

# Regenerate the upstream divergence report. Pass --drift for the drift block
# (needs `git fetch upstream --tags` first), --check to verify staged freshness.
upstream-report *args:
    python3 scripts/gates/upstream-report {{args}}
