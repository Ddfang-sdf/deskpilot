"""REQ-014 R1-S5 原生截图与证据的外部黑盒验收。"""

from __future__ import annotations

import datetime
import json
import os
from pathlib import Path

import pytest
from PIL import Image

from .test_req014_rust_r1 import Stdio
from .test_req014_rust_r1_security import policy_env

pytestmark = pytest.mark.integration


def test_region_screenshot_path_metadata_and_overwrite_audit(tmp_path):
    env = policy_env(tmp_path)
    assets = tmp_path / "assets"
    assets.mkdir()
    target = assets / "region.png"
    session = Stdio(env=env)
    try:
        session.initialize()
        session.send({"jsonrpc": "2.0", "id": 90, "method": "tools/list", "params": {}})
        listed = session.response(90)["result"]["tools"]
        assert "screenshot" in {tool["name"] for tool in listed}
        target.write_bytes(b"OLD")
        result = session.call(1, "screenshot", {
            "scope": "region", "rect": [0, 0, 32, 24], "path": str(target),
        })
        assert result["ok"] is True, result
        assert Path(result["data"]["path"]) == target
        assert result["data"]["width"] == 32 and result["data"]["height"] == 24
        assert result["data"]["virtual_rect"] == [0, 0, 32, 24]
        assert result["data"]["scale_x"] == result["data"]["scale_y"] == 1.0
        assert 0 < result["data"]["coverage"] <= 1
        assert "vision_note" in result["data"]
        with Image.open(target) as image:
            assert image.size == (32, 24) and image.format == "PNG"
        assert target.read_bytes() != b"OLD"
        day = datetime.datetime.now().strftime("%Y%m%d")
        log = tmp_path / "audit" / "logs" / f"audit-{day}.jsonl"
        records = [json.loads(line) for line in log.read_text(encoding="utf-8").splitlines()]
        overwrite = [entry for entry in records if entry.get("event") == "screenshot覆盖写"]
        assert len(overwrite) == 1 and str(target) in overwrite[0]["detail"]
    finally:
        session.process.kill(); session.process.wait(timeout=3)


def test_managed_fullscreen_and_monitor_scope(tmp_path):
    session = Stdio(env=policy_env(tmp_path))
    try:
        session.initialize()
        result = session.call(2, "screenshot", {"scope": "fullscreen"})
        assert result["ok"] is True, result
        data = result["data"]
        path = Path(data["path"])
        assert path.is_absolute() and path.is_file()
        assert path.parent.parent == tmp_path / "audit" / "shots"
        assert data["coord_space"] == "virtual_desktop"
        assert len(data["virtual_rect"]) == 4 and data["monitors"]
        with Image.open(path) as image:
            assert image.size == (data["width"], data["height"])
        by_screen = session.call(3, "screenshot", {"scope": "screen", "screen": 0})
        assert by_screen["ok"] is True, by_screen
        assert by_screen["data"]["coord_space"] == "virtual_desktop"
        invalid = session.call(4, "screenshot", {"scope": "screen", "screen": -1})
        assert invalid["ok"] is False and invalid["error_code"] == "INVALID_PARAMS"
    finally:
        session.process.kill(); session.process.wait(timeout=3)


def test_screenshot_path_guards_fail_closed(tmp_path):
    session = Stdio(env=policy_env(tmp_path))
    outside = Path(os.environ.get("TEMP", "C:/Windows/Temp")) / f"dp-req014-outside-{os.getpid()}.png"
    try:
        session.initialize()
        for target in (outside, tmp_path / "missing" / "x.png"):
            result = session.call(5, "screenshot", {
                "scope": "region", "rect": [0, 0, 8, 8], "path": str(target),
            })
            assert result["ok"] is False, result
            assert result["error_code"] == "INVALID_PARAMS"
            assert not target.exists()
        traversal = session.call(6, "screenshot", {
            "scope": "region", "rect": [0, 0, 8, 8], "path": "../outside.png",
        })
        assert traversal["ok"] is False and traversal["error_code"] == "INVALID_PARAMS"
    finally:
        session.process.kill(); session.process.wait(timeout=3)
        outside.unlink(missing_ok=True)
