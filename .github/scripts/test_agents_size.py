"""Exercise the instruction budget against Git trees and a dirty checkout."""

import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

SCRIPT = Path(__file__).resolve().with_name("agents-size.py")
LIMIT = 28 * 1024


class AgentsSize(unittest.TestCase):
    def test_report_and_budget_follow_each_tree_and_directory_chain(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)

            def git(*args):
                return subprocess.check_output(["git", "-C", tmp, *args], text=True).strip()

            def tree():
                git("add", "AGENTS.md", "a", "b", "old")
                return git("write-tree")

            def write(path, data):
                target = root / path
                target.parent.mkdir(parents=True, exist_ok=True)
                target.write_bytes(data)

            summary = root / "summary"

            def report(base, head):
                summary.write_text("", encoding="utf-8")
                return subprocess.run(
                    [sys.executable, SCRIPT, base, head],
                    cwd=root, env={**os.environ, "GITHUB_STEP_SUMMARY": str(summary)},
                    capture_output=True, text=True, check=False,
                )

            git("init", "-q")
            write("AGENTS.md", b"x" * (LIMIT - 5))
            write("a/AGENTS.md", b"ab")
            write("a/deep/AGENTS.md", b"123")
            write("b/AGENTS.md", b"12345")
            write("old/AGENTS.md", b"a doc")
            base = tree()

            (root / "old/AGENTS.md").unlink()
            write("a/deep/AGENTS.md", "é x".encode())
            write("a/deep/other.md", b"x" * LIMIT)
            head = tree()
            write("AGENTS.md", b"dirty")
            result = report(base, base)
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            self.assertEqual(result.stdout, summary.read_text(encoding="utf-8"))
            result = report(base, head)
            self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
            self.assertIn("AGENTS.md + a/AGENTS.md + a/deep/AGENTS.md uses 28,673 bytes, 1 byte over", result.stdout)
            self.assertEqual(result.stdout.count("::error::"), 1)
            table = summary.read_text(encoding="utf-8")
            self.assertTrue(result.stdout.startswith(table))
            self.assertIn("a/deep/AGENTS.md</code> | 1 | 2 | +1 | 3 | 4 | +1 |", table)
            self.assertIn("old/AGENTS.md</code> | 2 | 0 | -2 | 5 | 0 | -5 |", table)


if __name__ == "__main__":
    unittest.main()
