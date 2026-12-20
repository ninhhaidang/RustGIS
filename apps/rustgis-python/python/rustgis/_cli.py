"""The ``rustgis-mcp`` command: the MCP server ``rustgis-cli mcp`` runs. The ``rustgis-mcp``
package (packaging/pypi/rustgis-mcp) installs the command, so ``uvx rustgis-mcp --sample`` starts
it with nothing else installed. It runs the command line built into this package, with the same
options, access policy and protections as the program."""

from __future__ import annotations

import os
import signal
import sys
import threading

from ._rustgis import _command_line


def _decode_args(argv: list[str]) -> list[str]:
    """Validate CLI arguments as UTF-8, matching ``rustgis-cli``'s ``args_os`` check."""
    decoded: list[str] = []
    for arg in argv:
        if os.name == "posix":
            # Recover the original OS argument bytes so non-UTF-8 locales match ``rustgis-cli``.
            raw = os.fsencode(arg)
            try:
                decoded.append(raw.decode("utf-8"))
            except UnicodeDecodeError:
                shown = raw.decode("utf-8", errors="replace")
                print(
                    f"rustgis-cli: {shown}: an argument that isn't valid Unicode; rename the file or use a path without it",
                    file=sys.stderr,
                )
                sys.exit(2)
        else:
            try:
                arg.encode("utf-8")
            except UnicodeEncodeError:
                print(
                    f"rustgis-cli: {arg!r}: an argument that isn't valid Unicode; rename the file or use a path without it",
                    file=sys.stderr,
                )
                sys.exit(2)
            decoded.append(arg)
    return decoded


def mcp() -> None:
    """``rustgis-mcp``: the MCP server on standard input and output, as ``rustgis-cli mcp``.

    The arguments are the options after ``mcp`` (``rustgis-mcp --sample``)."""
    args = _decode_args(sys.argv[1:])
    # Ctrl+C stops the server as it stops ``rustgis-cli``: at once, or, with ``--save``, by its own
    # handler, which saves first. Python's handler would only raise KeyboardInterrupt once the
    # command line had returned. A SIGINT this process was started ignoring stays ignored.
    if threading.current_thread() is threading.main_thread() and signal.getsignal(signal.SIGINT) is signal.default_int_handler:
        signal.signal(signal.SIGINT, signal.SIG_DFL)
    sys.exit(_command_line(["mcp", *args]))
