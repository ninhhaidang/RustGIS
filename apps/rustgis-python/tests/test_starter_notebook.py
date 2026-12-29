"""The notebook Open in JupyterLab starts with, run cell by cell."""

import json
from pathlib import Path

import pytest
import rustgis

NOTEBOOK = Path(__file__).parents[3] / "crates/ui-egui/src/jupyterui/welcome.ipynb"


@pytest.mark.skipif(not NOTEBOOK.is_file(), reason="outside the repository (an sdist)")
def test_the_starter_notebook_runs(monkeypatch):
    """Every code cell works, on a session standing in for the open app: both have its methods."""
    session = rustgis.Session(sample=True)
    monkeypatch.setattr(rustgis, "connect", lambda: session)
    before = len(session.layer_names())
    names = {}
    cells = json.loads(NOTEBOOK.read_text(encoding="utf-8"))["cells"]
    for cell in cells:
        if cell["cell_type"] == "code":
            exec(compile("".join(cell["source"]), cell["id"], "exec"), names)
    assert len(session.layer_names()) == before + 2
