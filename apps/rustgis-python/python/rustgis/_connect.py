"""``rustgis.connect()``: the project open in the RustGIS desktop app, from any Python on the same
computer: a notebook in Jupyter or VS Code, a script or a prompt.

It talks to the app's MCP server (``http://127.0.0.1:8768/mcp``), which runs while agents are let
in (Analyze › AI Assistant › Connect my agent › Let your Agents Control RustGIS). Each call runs in the app as a connected
agent's does: with the access set there, in the app's undo history, and asking in the app where
that access asks."""

from __future__ import annotations

import base64
import http.client
import itertools
import json
import os
import re
import struct
import tempfile
from typing import Any, Dict, List, Optional, Tuple
from urllib.parse import urlsplit

from . import PathLike, RustGISError, _Api, _jsonable, _warn_losses
from ._rustgis import __version__, _mcp_http

# The environment variables that say where the app listens and with what token.
URL_ENV = "RUSTGIS_MCP_URL"
TOKEN_ENV = "RUSTGIS_MCP_TOKEN"

# The largest request the app reads (``MAX_BODY`` in crates/assistant/src/relay/http.rs).
_MAX_BODY = 16 * 1024 * 1024
# How long a call can wait for the user to approve it in the app (``APPROVAL_WAIT`` in relay.rs).
_APPROVAL_WAIT = 15 * 60
# The key that asks for whole results (``PROGRAM`` in mcp.rs).
_PROGRAM = "rustgis/program"
# The widest and tallest picture the app sends in a reply.
_MAX_VIEW = 2048
_LOOPBACK = ("127.0.0.1", "localhost", "::1")
_TURN_ON = (
    "In RustGIS, open Analyze \u203a AI Assistant, choose Connect my agent and click "
    "Let your Agents Control RustGIS, then try again."
)


class NotConnectedError(RustGISError):
    """The RustGIS desktop app can't be reached: it isn't open, doesn't let agents in, or has
    another token."""


class _Said:
    """The losses one reply reported, as the engine gives them to :func:`_warn_losses`."""

    def __init__(self, losses: List[Dict[str, Any]]) -> None:
        """Keeps the losses of a reply.

        Args:
            losses: Its ``losses``: ``{"code", "kind", "text"}`` each.
        """
        self._losses = losses

    def _take_losses(self) -> List[Tuple[str, str, str]]:
        """The losses as ``(kind, code, text)``."""
        return [
            (str(loss.get("kind", "")), str(loss.get("code", "")), str(loss.get("text", "")))
            for loss in self._losses
        ]


def connect(url: Optional[str] = None, token: Optional[str] = None, *, timeout: float = 60.0) -> "App":
    """Connects to the project open in the RustGIS desktop app on this computer.

    The app must be open with **Let your Agents Control RustGIS** on. Without arguments, the
    address and the token come from the ``RUSTGIS_MCP_URL`` and ``RUSTGIS_MCP_TOKEN`` environment
    variables, else from the app's own port and the token file it keeps in its settings folder.

    Args:
        url: The app's address, ``http://127.0.0.1:8768/mcp`` unless it was given another port.
            Only this computer's own addresses are taken: the token goes to no other.
        token: The app's token.
        timeout: How long the app may take to start a command, and then to finish it, in seconds
            (5 to 600). A command waiting for your approval in the app waits up to 15 minutes.

    Returns:
        The app's project, with the methods of :class:`Session`.

    Raises:
        NotConnectedError: When the app isn't open, doesn't let agents in, or refuses the token.
        ValueError: When the address isn't one of this computer's own, or ``timeout`` is out of
            range.

    Example:
        >>> app = rustgis.connect()
        >>> app["Cities"].style("graduated", field="pop_max")
        >>> app.zoom_to("Cities")
    """
    port, token_file = _mcp_http()
    url = url or os.environ.get(URL_ENV) or f"http://127.0.0.1:{port}/mcp"
    token = token or os.environ.get(TOKEN_ENV) or _read_token(token_file)
    return App(url, token, timeout=timeout)


def _failure(text: str) -> Tuple[str, List[Dict[str, Any]]]:
    """A failed call's error and the losses it reports, which the app adds as a last line of JSON.

    Args:
        text: The reply's text.

    Returns:
        The error without that line, and the losses: none when there is no such line.
    """
    said, _, line = text.rpartition("\n")
    if not line.startswith("losses: ["):
        return text, []
    try:
        listed = json.loads(line[len("losses: ") :])
    except ValueError:
        return text, []
    losses = []
    # The shortest form of the list holds the codes alone.
    for loss in listed:
        loss = {"code": loss} if isinstance(loss, str) else loss
        if isinstance(loss, dict) and loss.get("code"):
            code = str(loss["code"])
            note = f"{loss.get('count', 1)} loss(es) before the command failed"
            # A code starts with its kind.
            losses.append({"code": code, "kind": code.partition(".")[0], "text": note})
    return said, losses


def _read_token(path: Optional[str]) -> str:
    """The token the app keeps in ``path``.

    Args:
        path: The token file, or None without a settings folder.

    Raises:
        NotConnectedError: When there is none: the app has never let agents in.
    """
    try:
        if path is None:
            raise FileNotFoundError
        with open(path, encoding="ascii") as f:
            token = f.read(4096).strip()
    except FileNotFoundError:
        raise NotConnectedError(f"RustGIS hasn't let agents in on this computer yet. {_TURN_ON}") from None
    except (OSError, ValueError) as e:
        raise NotConnectedError(f"the RustGIS token in {path} can't be read: {e}") from e
    if not token:
        raise NotConnectedError(f"the RustGIS token in {path} is empty. {_TURN_ON}")
    return token


class App(_Api):
    """The project open in the RustGIS desktop app, as :func:`connect` gives it.

    It has the methods of :class:`Session`, run in the app: the map changes as you call them.
    Relative paths are this Python's, not the app's. The app decides what runs without asking
    (**Connected agent access**); a call that needs your approval waits for it there. ``undo``
    takes back only what was done through the connection.
    """

    def __init__(self, url: str, token: str, *, timeout: float = 60.0) -> None:
        """Connects to the app at ``url`` (:func:`connect` finds it).

        Args:
            url: The app's MCP address.
            token: Its token.
            timeout: How long the app may take over a command, in seconds (5 to 600).
        """
        if isinstance(timeout, bool) or not isinstance(timeout, (int, float)) or not 5 <= timeout <= 600:
            raise ValueError("timeout must be from 5 to 600 seconds")
        try:
            parts = urlsplit(url)
            host, port = parts.hostname, parts.port
        except ValueError as e:
            raise ValueError(f"not a web address: {url!r} ({e})") from None
        if parts.scheme != "http" or host not in _LOOPBACK or parts.username is not None:
            raise ValueError(
                f"RustGIS listens only on this computer, at an address such as http://127.0.0.1:8768/mcp, not {url!r}"
            )
        if not re.fullmatch(r"[\x21-\x7e]+", token):
            raise ValueError("a token is printable ASCII text without spaces")
        self.url = url
        self.timeout = float(timeout)
        self._address = (host, port or 80)
        self._target = parts.path or "/"
        self._token = token
        self._ids = itertools.count(1)
        self._notices: List[Tuple[str, bool]] = []
        hello = self._ask(
            "initialize",
            {
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": {"name": "rustgis-python", "version": __version__},
            },
        )
        server = hello.get("serverInfo") or {}
        if server.get("name") != "rustgis":
            raise NotConnectedError(f"what listens at {url} isn't RustGIS")
        self.version = str(server.get("version", ""))
        if _PROGRAM not in ((hello.get("capabilities") or {}).get("experimental") or {}):
            raise NotConnectedError(
                f"the open RustGIS ({self.version}) is too old for rustgis.connect(): update it to {__version__} or later"
            )

    # Talking to the app --------------------------------------------------------------------

    def _ask(self, method: str, params: Dict[str, Any]) -> Dict[str, Any]:
        """Sends one JSON-RPC request and gives its result.

        Args:
            method: The method.
            params: Its parameters.

        Raises:
            NotConnectedError: When the app can't be reached or refuses the token.
            RustGISError: When it can't answer.
        """
        message = {"jsonrpc": "2.0", "id": next(self._ids), "method": method, "params": params}
        body = json.dumps(message, default=_jsonable, allow_nan=False).encode("utf-8")
        if len(body) > _MAX_BODY:
            raise RustGISError(
                f"the call is {len(body) / 2**20:.0f} MB, and the app takes at most {_MAX_BODY // 2**20} MB: "
                "write the data to a file and add the file"
            )
        # The app always answers within these waits; the rest is for a reply on its way. No proxy and
        # no redirect: http.client knows neither, so the token goes nowhere else.
        connection = http.client.HTTPConnection(*self._address, timeout=_APPROVAL_WAIT + 2 * self.timeout + 60)
        try:
            connection.request(
                "POST",
                self._target,
                body,
                {
                    "Authorization": f"Bearer {self._token}",
                    "Content-Type": "application/json",
                    "Accept": "application/json",
                    "RustGIS-Timeout": f"{self.timeout:g}",
                },
            )
            response = connection.getresponse()
            status, text = response.status, response.read()
        except ConnectionRefusedError:
            raise NotConnectedError(f"nothing listens at {self.url}. {_TURN_ON}") from None
        except (OSError, http.client.HTTPException) as e:
            raise NotConnectedError(
                f"the connection to RustGIS was lost ({e or type(e).__name__}); whether the call ran isn't known"
            ) from e
        finally:
            connection.close()
        try:
            reply = json.loads(text)
        except ValueError:
            reply = None
        if not isinstance(reply, dict):
            raise RustGISError(f"RustGIS gave no answer that can be read (HTTP {status})")
        if status == 401:
            raise NotConnectedError(
                "RustGIS refused the token: it was replaced, or it is another copy's. Connect again, or restart RustGIS"
            )
        error = reply.get("error")
        if status != 200 or error is not None:
            why = error.get("message") if isinstance(error, dict) else error
            raise RustGISError(str(why or f"RustGIS answered HTTP {status}"))
        result = reply.get("result")
        return result if isinstance(result, dict) else {}

    def _call(self, name: str, arguments: Dict[str, Any]) -> Dict[str, Any]:
        """Calls one of the app's MCP tools and gives its content.

        Args:
            name: The tool.
            arguments: Its arguments.

        Returns:
            ``{"text": ..., "image": ..., "said": ...}``: the text and the picture the reply holds,
            and for a picture the ``notices`` and ``losses`` of drawing it.

        Raises:
            RustGISError: When the call fails, with the app's message, code, subject and outcome.
        """
        result = self._ask("tools/call", {"name": name, "arguments": arguments, "_meta": {_PROGRAM: True}})
        content: Dict[str, Any] = {}
        for item in result.get("content") or []:
            if item.get("type") == "text":
                content["text"] = item.get("text", "")
            elif item.get("type") == "image":
                content["image"] = item.get("data", "")
        parts = result.get("structuredContent") or {}
        if result.get("isError"):
            text, losses = _failure(content.get("text") or "the call failed")
            error = RustGISError(text)
            for part in ("code", "subject", "outcome"):
                setattr(error, part, parts.get(part))
            self._notices.append((str(error), True))
            _warn_losses(_Said(losses), error)  # type: ignore[arg-type]
            raise error
        content["said"] = parts
        return content

    def run(self, command: str, params: Optional[Dict[str, Any]] = None, /, **kwargs: Any) -> Any:
        """Runs a RustGIS command in the app (see :meth:`Session.run`).

        Args:
            command: The command id, e.g. ``"layer.symbology"``. ``ui.*`` commands, which open
                panes and dialogs, are refused.
            params: The command's parameters, as a dict (positional only). Paths given here are
                sent as they are: the app reads a relative one from its own folder.
            **kwargs: Parameters as keyword arguments.

        Returns:
            The command's result (``None`` for commands that return nothing).

        Raises:
            RustGISError: When the command fails, is declined in the app, or gives more than
                64 MB; or when the app is busy past the connection's ``timeout``.
            NotConnectedError: When the app has closed or no longer lets agents in.
        """
        merged: Dict[str, Any] = dict(params or {})
        merged.update(kwargs)
        try:
            content = self._call("run_command", {"command": command, "params": merged})
        except ValueError as e:
            raise ValueError(f"{command}: parameters must be finite numbers, text, lists and dicts ({e})") from e
        reply = json.loads(content.get("text", "{}"))
        self._notices.extend((str(text), False) for text in reply.get("notices") or [])
        _warn_losses(_Said(reply.get("losses") or []))  # type: ignore[arg-type]
        if "tooLarge" in reply:
            raise RustGISError(
                f"{command} ran, but its result is more than the {reply['tooLarge'] // 2**20} MB a reply holds: "
                "ask for less, or export to a file"
            )
        return reply.get("result")

    def open(self, path: PathLike) -> Any:
        """Opens a project file (``.rgis``) in the app, replacing the current project.

        Args:
            path: The project file.
        """
        return self.load_project(path)

    def notices(self) -> List[Tuple[str, bool]]:
        """What this connection's calls have reported since the last call: warnings about a file, a
        tool's summary, and so on. What the app says of anything else isn't here.

        Returns:
            ``(text, is_error)`` pairs, oldest first.
        """
        said, self._notices = self._notices, []
        return said

    def _root(self) -> "App":
        """The session that holds the project: this one."""
        return self

    def _path(self, path: PathLike) -> str:
        """A path as the app can open it: a relative one is this Python's, not the app's. A web
        address stays as it is.

        Args:
            path: The path or address.
        """
        text = os.fspath(path)
        if re.match(r"[A-Za-z][A-Za-z0-9+.:-]*://", text) or text.startswith("/vsi"):
            return text
        return os.path.abspath(os.path.expanduser(text))

    def _layer_geojson(self, layer: int, selected: bool) -> str:
        """A layer as GeoJSON text, through a temporary file the app writes (``share.exportLayer``),
        so of any size. It holds the features the layer's definition query shows.

        Args:
            layer: The layer's id.
            selected: Not possible here.

        Raises:
            RustGISError: When only the selected features are asked for.
        """
        if selected:
            raise RustGISError("the selected features alone can't be read from the open app: filter the layer instead")
        with tempfile.TemporaryDirectory(prefix="rustgis-") as folder:
            path = os.path.join(folder, "layer.geojson")
            self.run("share.exportLayer", layer=layer, path=path)
            with open(path, encoding="utf-8") as f:
                return f.read()

    # The map -------------------------------------------------------------------------------

    def to_png(
        self,
        path: Optional[PathLike] = None,
        *,
        width: Optional[int] = None,
        height: Optional[int] = None,
        dpi: Optional[float] = None,
    ) -> bytes:
        """Renders the map as it is in the app now, with its labels, as a PNG.

        Up to 2048 pixels a side at 96 dpi the app sends the picture. A larger one, or another
        resolution, is exported to a temporary file, which needs access to files.

        Args:
            path: Where to write the PNG; when left out only the bytes are returned.
            width: Width in pixels (1024 when left out).
            height: Height in pixels (640 when left out).
            dpi: Resolution (96 when left out).

        Returns:
            The PNG bytes.
        """
        size = (1024 if width is None else int(width), 640 if height is None else int(height))
        png = b""
        content: Dict[str, Any] = {}
        if dpi in (None, 96) and all(64 <= side <= _MAX_VIEW for side in size):
            content = self._call("view_map", {"width": size[0], "height": size[1]})
            png = base64.b64decode(content.get("image", ""))
        # A picture too heavy for a reply comes smaller than asked: it is drawn again, into a file,
        # and what drawing the one set aside said is said of the one given instead.
        if len(png) >= 24 and struct.unpack(">II", png[16:24]) == size:
            self._notices.extend((str(text), False) for text in content["said"].get("notices") or [])
            _warn_losses(_Said(content["said"].get("losses") or []))  # type: ignore[arg-type]
        else:
            with tempfile.TemporaryDirectory(prefix="rustgis-") as folder:
                file = os.path.join(folder, "map.png")
                asked: Dict[str, Any] = {"path": file, "width": size[0], "height": size[1]}
                if dpi is not None:
                    asked["dpi"] = dpi
                self.run("share.exportMap", asked)
                with open(file, "rb") as f:
                    png = f.read()
        if path is not None:
            with open(path, "wb") as f:
                f.write(png)
        return png

    def _repr_png_(self) -> bytes:
        """The map as a PNG, for Jupyter."""
        return self.to_png(width=960, height=540)

    def __repr__(self) -> str:
        try:
            names = self.layer_names()
        except RustGISError as e:
            return f"App({self.url!r}, {e})"
        return f"App({self.url!r}, layers={names!r})"
