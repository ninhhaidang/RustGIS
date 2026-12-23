"""Report changes to tracked AGENTS.md files and check each directory's instruction budget."""

from html import escape
import os
from pathlib import Path, PurePosixPath
import subprocess
import sys

# Leave 4 KiB of headroom below Codex's default project_doc_max_bytes (32 KiB).
LIMIT = 28 * 1024
NAME = "AGENTS.md"


def sizes(revision):
    """Map instruction paths to (words, bytes) using the committed blobs."""
    paths = subprocess.check_output(["git", "ls-tree", "-rz", "--name-only", "--full-tree", revision])
    result = {}
    for raw in paths.split(b"\0"):
        if raw.rsplit(b"/", 1)[-1] == b"AGENTS.md":
            path = os.fsdecode(raw)
            data = subprocess.check_output(["git", "cat-file", "blob", f"{revision}:{path}"])
            result[PurePosixPath(path)] = (len(data.decode("utf-8", errors="replace").split()), len(data))
    return result


def report(base, head):
    lines = [
        "### AGENTS.md size",
        "",
        "| File | Base words | Head words | Δ words | Base bytes | Head bytes | Δ bytes |",
        "| --- | ---: | ---: | ---: | ---: | ---: | ---: |",
    ]
    for path in sorted(base.keys() | head.keys()):
        old_words, old_bytes = base.get(path, (0, 0))
        words, size = head.get(path, (0, 0))
        # Escape path punctuation and keep each Markdown row on a single line.
        name = escape(str(path).encode("unicode_escape").decode("ascii")).replace("|", "&#124;")
        lines.append(f"| <code>{name}</code> | {old_words} | {words} | {words - old_words:+d} | "
                     f"{old_bytes} | {size} | {size - old_bytes:+d} |")
    return "\n".join(lines) + "\n"


def over_budget(head):
    """Check where a chain can grow: directories containing an instruction file."""
    for path in sorted(head):
        chain = [parent / NAME for parent in reversed(path.parents) if parent / NAME in head]
        total = sum(head[item][1] for item in chain)
        if total > LIMIT:
            excess = total - LIMIT
            unit = "byte" if excess == 1 else "bytes"
            names = " + ".join(str(item) for item in chain)
            yield (f"{names} uses {total:,} bytes, {excess:,} {unit} over the {LIMIT:,}-byte limit. "
                   "Move area rules to narrower directories or turn an enforceable rule into a check.")


def main(base_ref, head_ref):
    base, head = sizes(base_ref), sizes(head_ref)
    table = report(base, head)
    print(table, end="")
    if summary := os.environ.get("GITHUB_STEP_SUMMARY"):
        with Path(summary).open("a", encoding="utf-8") as output:
            output.write(table)
    problems = list(over_budget(head))
    for problem in problems:
        escaped = problem.replace("%", "%25").replace("\r", "%0D").replace("\n", "%0A")
        print(f"::error::{escaped}")
    return int(bool(problems))


if __name__ == "__main__":
    sys.exit(main(*sys.argv[1:]))
