#!/usr/bin/env python3
"""Runs the repository's tests and records a timestamped report in test-reports/.

Tests run on the developer's machine, not in CI. Every report is committed, like a migration
file, so test-reports/ keeps the full history. CI (.github/workflows/test-report.yml) only checks
that a passing report covers the last code commit.

Usage:
    python3 tools/test_report.py              # run every step, write and commit the report
    python3 tools/test_report.py --no-commit
    python3 tools/test_report.py --only "Rust tests"
    python3 tools/test_report.py --check      # is HEAD covered by a passing report? (CI, pre-push hook)

Steps live in tools/test-steps.json: [{"name": ..., "run": ..., "windows": bool, "only": "macos" | "windows"}].
- "windows": true runs the command with the Windows toolchain. Under WSL that means through
  cmd.exe (a .bat written to the Windows %TEMP%), with %USERPROFILE%\\.cargo\\bin on the PATH.
  On a Mac or Linux machine the same command simply runs in the local shell.
- "only": "macos" or "windows" limits a step to that platform (WSL counts as Windows); elsewhere
  it is skipped and the report says so. The Mac app build is macOS-only; the UI smoke test, which
  drives the real Windows app, is Windows-only.
"""
from __future__ import annotations

import argparse
import datetime as dt
import json
import platform
import re
import subprocess
import sys
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
REPORTS = ROOT / "test-reports"
STEPS = ROOT / "tools" / "test-steps.json"
TAIL_LINES = 200  # a passing step keeps only the end of its log; a failing one keeps everything


def git(*args: str) -> str:
    return subprocess.run(["git", *args], cwd=ROOT, check=True, capture_output=True, text=True).stdout.strip()


def code_commit(ref: str = "HEAD") -> str:
    """Last commit touching anything but test-reports/: the one reports must cover."""
    return git("log", "-1", "--format=%H", ref, "--", ".", ":(exclude)test-reports")


def is_wsl() -> bool:
    try:
        return "microsoft" in Path("/proc/version").read_text().lower()
    except OSError:
        return False


def wsl_to_windows(path: Path) -> str:
    return subprocess.run(["wslpath", "-w", str(path)], capture_output=True, text=True, check=True).stdout.strip()


def windows_bat(run: str) -> list[str]:
    """Wraps a command in a .bat in the Windows %TEMP% (cmd.exe cannot start in a WSL directory)."""
    win_temp = subprocess.run(["cmd.exe", "/c", "echo %TEMP%"], cwd="/mnt/c", capture_output=True, text=True).stdout.strip()
    temp = Path(subprocess.run(["wslpath", "-u", win_temp], capture_output=True, text=True, check=True).stdout.strip())
    bat = temp / "scw_test_step.bat"
    bat.write_text(
        "@echo off\r\n"
        'set "PATH=%USERPROFILE%\\.cargo\\bin;%PATH%"\r\n'
        f"cd /d {wsl_to_windows(ROOT)}\r\n"
        f"{run}\r\n"
    )
    return ["cmd.exe", "/c", wsl_to_windows(bat)]


def run_step(step: dict) -> dict:
    here = "macos" if platform.system() == "Darwin" else "windows" if (is_wsl() or platform.system() == "Windows") else "linux"
    if step.get("only") and step["only"] != here:
        return {**step, "ok": True, "skipped": True, "code": 0, "seconds": 0.0, "output": f"skipped: needs {step['only']}"}
    if step.get("windows") and is_wsl():
        cmd, shell, cwd = windows_bat(step["run"]), False, "/mnt/c"
    else:
        cmd, shell, cwd = step["run"], True, ROOT
    start = time.monotonic()
    proc = subprocess.run(cmd, shell=shell, cwd=cwd, capture_output=True, text=True, errors="replace")
    output = (proc.stdout + ("\n" + proc.stderr if proc.stderr.strip() else "")).replace("\r\n", "\n").strip()
    return {**step, "ok": proc.returncode == 0, "skipped": False, "code": proc.returncode,
            "seconds": time.monotonic() - start, "output": output}


def test_counts(output: str) -> str:
    """Totals from cargo, XCTest and node --test output."""
    passed = sum(int(n) for n in re.findall(r"test result: \w+\. (\d+) passed", output))
    failed = sum(int(n) for n in re.findall(r"test result: \w+\. \d+ passed; (\d+) failed", output))
    m = re.findall(r"Executed (\d+) tests?, with (\d+) failures", output)
    if m:
        total, fails = map(int, m[-1])
        passed, failed = passed + total - fails, failed + fails
    node = re.search(r"^# pass (\d+)\s*\n# fail (\d+)", output, re.M)
    if node:
        passed, failed = passed + int(node.group(1)), failed + int(node.group(2))
    if not passed and not failed:
        return ""
    return f"{passed} passed" + (f", {failed} failed" if failed else "")


def status(r: dict) -> str:
    if r["skipped"]:
        return "skipped"
    return "passed" if r["ok"] else f"FAILED (exit {r['code']})"


def trimmed(r: dict) -> str:
    lines = r["output"].splitlines()
    if r["ok"] and len(lines) > TAIL_LINES:
        return f"[... first {len(lines) - TAIL_LINES} lines omitted ...]\n" + "\n".join(lines[-TAIL_LINES:])
    return "\n".join(lines)


def write_report(results: list[dict], commit: str, branch: str, partial: bool) -> Path:
    now = dt.datetime.now(dt.timezone.utc)
    ok = all(r["ok"] for r in results)
    REPORTS.mkdir(exist_ok=True)
    outcome = "partial" if partial else ("passed" if ok else "failed")  # partial never counts as passing
    path = REPORTS / f"{now:%Y-%m-%dT%H%M%SZ}_{commit[:8]}_{outcome}.md"
    lines = [
        f"# Test report: {outcome.upper()}",
        "",
        f"- Commit: {commit}",
        f"- Branch: {branch}",
        f"- Subject: {git('log', '-1', '--format=%s', commit)}",
        f"- Date: {now:%Y-%m-%d %H:%M:%S} UTC",
        f"- Machine: {platform.system()} {platform.release()}{' (WSL)' if is_wsl() else ''}, Python {platform.python_version()}",
        f"- Duration: {sum(r['seconds'] for r in results):.0f} s",
        "",
        "| Step | Result | Tests | Time |",
        "|---|---|---|---|",
        *[f"| {r['name']} | {status(r)} | {test_counts(r['output'])} | {r['seconds']:.0f} s |" for r in results],
        "",
    ]
    for r in results:
        lines += [f"## {r['name']}", "", f"`{r['run']}`", "", "```text", trimmed(r), "```", ""]
    path.write_text("\n".join(lines), encoding="utf-8")
    return path


def report_for(commit: str) -> Path | None:
    if not REPORTS.is_dir():
        return None
    for path in sorted(REPORTS.glob(f"*_{commit[:8]}_passed.md"), reverse=True):
        if re.search(rf"^- Commit: {commit}$", path.read_text(encoding="utf-8"), re.M):
            return path
    return None


def check() -> int:
    commit = code_commit()
    path = report_for(commit)
    if path:
        print(f"OK: {path.relative_to(ROOT)} covers code commit {commit[:8]}.")
        return 0
    print(f"No passing report for the last code commit {commit[:8]} ({git('log', '-1', '--format=%s', commit)}).\n"
          "Run: python3 tools/test_report.py")
    return 1


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--check", action="store_true", help="check that a passing report covers HEAD")
    parser.add_argument("--no-commit", action="store_true", help="write the report without committing it")
    parser.add_argument("--only", action="append", help="run only this step (repeatable); the report is not committed")
    args = parser.parse_args()
    if args.check:
        return check()

    dirty = [l for l in git("status", "--porcelain", "--untracked-files=no").splitlines() if not l[3:].startswith("test-reports/")]
    if dirty and not args.only:
        print("Tracked files have uncommitted changes: the report would not match any commit.")
        print("\n".join(dirty[:20]))
        return 2

    steps = json.loads(STEPS.read_text(encoding="utf-8"))
    if args.only:
        steps = [s for s in steps if s["name"] in args.only]
    commit, branch = code_commit(), git("rev-parse", "--abbrev-ref", "HEAD")
    results = []
    for step in steps:
        print(f"-> {step['name']} ...", flush=True)
        r = run_step(step)
        results.append(r)
        print(f"   {status(r)} in {r['seconds']:.0f} s", flush=True)
        if not r["ok"]:
            print("\n".join(r["output"].splitlines()[-30:]))

    path = write_report(results, commit, branch, partial=bool(args.only))
    ok = all(r["ok"] for r in results)
    print(f"\nReport: {path.relative_to(ROOT)}")
    if args.only or args.no_commit:
        return 0 if ok else 1
    rel = str(path.relative_to(ROOT))
    git("add", rel)
    git("commit", "-q", "-m", f"Test report for {commit[:8]}: {'passed' if ok else 'failed'}", "--", rel)
    print("Report committed.")
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main())
