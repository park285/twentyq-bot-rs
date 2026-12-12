import re
import subprocess
from pathlib import Path

ROOT = Path("verification/tla")
MODELS = ("PendingAdmission", "PendingHead", "DecisionRecovery", "ReplyDelivery")
START = re.compile(r"verify-tools: TLC mutation (\S+\.tla) (mutations/\S+\.cfg) ")
VIOLATION = re.compile(r"Error: Invariant (\w+) is violated\.")


def controls(model: Path) -> dict[Path, str]:
    seal = (model / "seal.sha256").read_text().splitlines()
    sealed = {Path(row[66:]) for row in seal if row.endswith(".cfg")}
    configs = set(model.glob("*.cfg"))
    mutations = set((model / "mutations").glob("*.cfg"))
    if not mutations or sealed != configs | mutations:
        raise SystemExit(f"{model} has missing or unsealed TLC inputs")
    result = {}
    for path in sorted(mutations):
        expected = re.findall(r"^INVARIANT\s+(\w+)$", path.read_text(), re.MULTILINE)
        if len(expected) != 1:
            raise SystemExit(f"{path} must name exactly one invariant")
        result[path] = expected[0]
    return result


def main() -> None:
    pending = {}
    command = ["bash", "scripts/ci/verify-tools.sh", "formal"]
    for name in MODELS:
        pending.update(controls(ROOT / name))
        command.extend(["--require", f"tla/{name}"])
    current = None
    with subprocess.Popen(
        command, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True
    ) as process:
        if process.stdout is None:
            raise SystemExit("missing TLC output")
        for line in process.stdout:
            print(line, end="", flush=True)
            if line.startswith("verify-tools: TLC "):
                match = START.match(line)
                current = Path(match[1]).parent / match[2] if match else None
            if match := VIOLATION.fullmatch(line.strip()):
                if current not in pending or pending[current] != match[1]:
                    raise SystemExit(
                        f"unexpected TLC violation for {current}: {match[1]}"
                    )
                del pending[current]
        if process.wait() != 0:
            raise SystemExit("formal verification failed")
    if pending:
        raise SystemExit(f"missing counterexamples: {pending}")


if __name__ == "__main__":
    main()
