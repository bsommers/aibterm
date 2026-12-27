"""`scripts/verify.sh` must never report PASS for work that did not pass."""

from __future__ import annotations

import os
import shutil
import subprocess

import pytest

from conftest import REPO


@pytest.fixture
def runner(tmp_path):
    """A copy of verify.sh in an empty project where stub `cargo fmt` fails."""
    (tmp_path / "scripts").mkdir()
    shutil.copy2(REPO / "scripts" / "verify.sh", tmp_path / "scripts" / "verify.sh")
    (tmp_path / "Cargo.toml").write_text("")
    stubs = tmp_path / "stubs"
    stubs.mkdir()
    cargo = stubs / "cargo"
    cargo.write_text('#!/bin/sh\n[ "$1" != fmt ]\n')
    cargo.chmod(0o755)

    def run(*args):
        return subprocess.run(
            ["bash", "scripts/verify.sh", *args],
            cwd=tmp_path,
            env={"PATH": f"{stubs}:/usr/bin:/bin", "HOME": os.fspath(tmp_path)},
            capture_output=True,
            text=True,
            timeout=60,
        )

    run.root = tmp_path
    run.cargo = cargo
    return run


def test_a_failing_stage_fails_the_run(runner):
    done = runner("--only", "fmt")
    assert done.returncode == 1 and done.stdout.startswith("FAIL")


def test_running_another_stage_keeps_the_earlier_failure_in_the_history(runner):
    # The verdict covers the stages just run; summary.tsv is the history that
    # `--failed` reads. The history row of `fmt` carries the tier name "lint",
    # and a later run of the stage `lint` must not drop it.
    runner("--only", "fmt")
    done = runner("--only", "lint")
    assert done.returncode == 0 and done.stdout.startswith("PASS 1/1"), done.stdout
    history = (runner.root / "target" / "verify" / "summary.tsv").read_text()
    assert "fmt\tlint\tFAIL\t" in history and "lint\tlint\tPASS\t" in history
    again = runner("--failed")
    assert again.returncode == 1 and again.stdout.startswith("FAIL 1/1: fmt"), again.stdout


def test_rerun_failed_without_a_previous_run_is_not_a_pass(runner):
    done = runner("--failed")
    assert not done.stdout.startswith("PASS"), done.stdout
    assert done.returncode == 2


def test_rerun_failed_runs_the_failed_stage_again(runner):
    runner("--only", "fmt", "lint")
    done = runner("--failed")
    assert done.returncode == 1 and done.stdout.startswith("FAIL 1/1: fmt"), done.stdout
    assert "lint\tlint\tPASS\t" in (
        runner.root / "target" / "verify" / "summary.tsv"
    ).read_text()


def test_rerun_failed_with_a_clean_history_runs_nothing(runner):
    runner("--only", "lint")
    done = runner("--failed")
    assert done.returncode == 0 and done.stdout.startswith("PASS nothing-failed")


@pytest.mark.parametrize(
    "args",
    [
        ("--tier",),
        ("--match",),
        ("--only", "unit", "--match"),
        ("--tier", "bogus"),
        ("--tier", "lint,bogus"),
        ("--tier", ""),
        ("--tier", "lint,"),
        ("--tier", ",lint"),
        ("--tier", "lint smoke"),
        ("--only", "bogus"),
        ("--only", "integration:no_such_file"),
        ("--only", "lint", "bogus"),
    ],
)
def test_bad_tier_stage_or_pattern_is_a_usage_error_and_runs_nothing(runner, args):
    done = runner(*args)
    assert done.returncode == 2 and not done.stdout.startswith("PASS"), done.stdout
    assert not (runner.root / "target" / "verify" / "summary.tsv").exists()


def test_a_refused_invocation_does_not_keep_the_earlier_status(runner):
    out = runner.root / "target" / "verify"
    assert runner("--only", "lint").returncode == 0
    assert (out / "STATUS").read_text().strip() == "PASS"
    assert runner("--tier", "bogus").returncode == 2
    assert not (out / "STATUS").exists()


def test_rerun_failed_drops_a_stage_that_no_longer_exists(runner):
    out = runner.root / "target" / "verify"
    runner("--only", "fmt", "lint")
    with (out / "summary.tsv").open("a") as history:
        history.write("integration:removed\tintegration\tFAIL\t1\n")
    done = runner("--failed")
    assert done.returncode == 1 and done.stdout.startswith("FAIL 1/1: fmt"), done.stdout
    assert "integration:removed" in done.stderr
    assert "integration:removed" not in (out / "summary.tsv").read_text()


RESULT = "test result: ok. {} passed; 0 failed; 0 ignored; 0 measured; 3 filtered out"


def test_match_reaches_the_test_binary_after_the_cargo_flags(runner):
    seen = runner.root / "cargo-args"
    runner.cargo.write_text(
        f'#!/bin/sh\necho "$@" >>"{seen}"\necho "{RESULT.format(1)}"\n'
    )
    done = runner("--only", "unit", "--match", "some_case")
    assert done.returncode == 0 and done.stdout.startswith("PASS"), done.stdout
    args = seen.read_text().split()
    assert args.index("--no-fail-fast") < args.index("--") < args.index("some_case")


def test_match_that_selects_no_test_is_not_a_pass(runner):
    runner.cargo.write_text(f'#!/bin/sh\necho "{RESULT.format(0)}"\n')
    done = runner("--only", "unit", "--match", "no_such_case")
    assert done.returncode == 1 and done.stdout.startswith("FAIL"), done.stdout
