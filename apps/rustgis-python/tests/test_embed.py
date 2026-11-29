"""URL construction and validation for the embedded web app widgets."""

import shutil
import subprocess

import pytest

from rustgis._embed import WIDGET_JS, _app_src


@pytest.mark.parametrize(
    "bad_url",
    [
        "javascript:alert(1)",
        "JAVASCRIPT:alert(1)",
        "data:text/html,<h1>x</h1>",
        "file:///etc/passwd",
        "https://",
        "http://",
        "https://:443",
        "/relative/path",
        "ftp://example.org/app",
    ],
)
def test_app_src_rejects_non_http_or_hostless_urls(bad_url):
    with pytest.raises(ValueError):
        _app_src(bad_url, None)


def test_widget_js_refuses_non_http_and_frames_https(tmp_path):
    node = shutil.which("node")
    if node is None:
        pytest.skip("node not installed")
    mjs = tmp_path / "_widget.mjs"
    mjs.write_text(WIDGET_JS.read_text(encoding="utf-8"), encoding="utf-8")
    script = f"""
import widget from {mjs.as_uri()!r};
globalThis.window = {{ location: {{ href: "https://notebook.example/" }}, addEventListener() {{}}, removeEventListener() {{}} }};
globalThis.document = {{ createElement() {{ return {{ style: {{}} }}; }} }};
const model = (src) => ({{ get: (k) => (k === "_src" ? src : ""), on() {{}}, off() {{}} }});
const el = {{ appended: 0, appendChild() {{ this.appended += 1; }} }};
// The guard refuses a javascript: address with its own message, not some other failure.
let message = null;
try {{
  widget.render({{ model: model("javascript:alert(1)"), el }});
}} catch (e) {{
  message = String(e && e.message);
}}
if (!message || !message.includes("Refusing non-HTTP(S) RustGIS app URL")) {{
  console.error(`expected the scheme guard to refuse javascript:, got ${{message}}`);
  process.exit(1);
}}
// The same harness frames an https: address.
const cleanup = widget.render({{ model: model("https://web.rustgis.app/?embed"), el }});
if (el.appended !== 1 || typeof cleanup !== "function") {{
  console.error("expected an https: address to be framed");
  process.exit(1);
}}
"""
    proc = subprocess.run([node, "--input-type=module", "-e", script], capture_output=True, text=True)
    assert proc.returncode == 0, proc.stderr
