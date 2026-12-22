#!/usr/bin/env python3

from __future__ import annotations

import argparse
import json
import subprocess
import sys
from pathlib import Path

TEST_PLACEMENT_LINT = "clippy::tests_outside_test_module"


def feature_passes(workspace: Path, packages: list[str] | None = None) -> list[tuple[str, tuple[str, ...]]]:
    if packages:
        members = sorted(set(packages))
        all_feat_selection = tuple(arg for name in members for arg in ("--package", name)) + ("--all-features",)
        return [(f"default-features {name}", ("--package", name)) for name in members] + [
            ("all-features", all_feat_selection),
        ]
    metadata = subprocess.run(
        ["cargo", "metadata", "--locked", "--format-version", "1", "--no-deps"],
        cwd=workspace, stdout=subprocess.PIPE, text=True, check=True,
    )
    members = sorted(package["name"] for package in json.loads(metadata.stdout)["packages"])
    return [(f"default-features {name}", ("--package", name)) for name in members] + [
        ("all-features", ("--workspace", "--all-features")),
    ]


def run_pass(workspace: Path, name: str, selection: tuple[str, ...]) -> list[str]:
    command = [
        "cargo", "clippy", "--all-targets", "--locked", *selection,
        "--message-format=json", "--", "--cap-lints=warn", "-W", TEST_PLACEMENT_LINT,
    ]
    print(f"[cargo-clippy-gate] {workspace}: {name}", flush=True)
    result = subprocess.run(command, cwd=workspace, stdout=subprocess.PIPE, text=True, check=False)
    failures = []
    for line in result.stdout.splitlines():
        if not line.strip():
            continue
        message = json.loads(line)
        if message.get("reason") != "compiler-message":
            continue
        diagnostic = message.get("message") or {}
        level = diagnostic.get("level")
        if level not in ("warning", "error"):
            continue
        code = (diagnostic.get("code") or {}).get("code")
        kinds = set((message.get("target") or {}).get("kind", []))
        if level == "warning" and code == TEST_PLACEMENT_LINT and "test" in kinds:
            continue
        rendered = diagnostic.get("rendered") or diagnostic.get("message") or str(code)
        failures.append(f"{workspace} ({name}, {','.join(sorted(kinds))}):\n{rendered.rstrip()}")
    if result.returncode != 0:
        failures.append(f"{workspace}: cargo clippy ({name}) exited {result.returncode}")
    return failures


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("workspace", type=Path, help="Cargo workspace root")
    parser.add_argument("--package", action="append", default=[], help="limit clippy checks to selected workspace packages")
    parsed = parser.parse_args()
    workspace = parsed.workspace.resolve()
    failures = [
        failure for name, args in feature_passes(workspace, parsed.package or None) for failure in run_pass(workspace, name, args)
    ]
    for failure in failures:
        print(failure, file=sys.stderr)
    return 1 if failures else 0


if __name__ == "__main__":
    raise SystemExit(main())