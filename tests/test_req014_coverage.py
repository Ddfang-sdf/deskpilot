"""REQ-014 用例/测试场景审计补充。

覆盖窗口发现/等待、光标/剪贴板、启动失败、垂直滚动、模板边界、
路径联接点、禁止重放、stdio 关闭退出和 MCP 在途取消。
"""

from __future__ import annotations

import json
import queue
import subprocess
import sys
import threading
import time
import urllib.request
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path

import numpy as np
import pyautogui
import pyperclip
import pytest
from PIL import Image, ImageDraw

from deskpilot import errors, tools
from deskpilot.executor.core import Executor
from deskpilot.executor.probe import DesktopProbe

from .conftest import FIXTURE_HWND, FakeClock, FakeProbe

ROOT = Path(__file__).resolve().parents[1]


class TestWindowDiscovery:
    def test_title_process_hwnd_and_hidden_filters(self, monkeypatch):
        windows = [
            {"hwnd": 1, "title": "DeskPilot Editor", "process": "notepad.exe", "visible": True},
            {"hwnd": 2, "title": "DESKPILOT hidden", "process": "notepad.exe", "visible": False},
            {"hwnd": 3, "title": "Other", "process": "msedge.exe", "visible": True},
        ]
        monkeypatch.setattr("deskpilot.executor.probe.enum_windows", lambda include_hidden=False: [w for w in windows if include_hidden or w["visible"]])
        probe = DesktopProbe()
        assert [w["hwnd"] for w in probe.find_windows(title="deskpilot")] == [1]
        assert [w["hwnd"] for w in probe.find_windows(title="deskpilot", include_hidden=True)] == [1, 2]
        assert [w["hwnd"] for w in probe.find_windows(process=" NOTEPAD.EXE ")] == [1]
        assert probe.find_windows(hwnd=99) == []
        assert probe.find_windows(title="missing") == []


class _WaitProbe:
    def __init__(self, hits):
        self.hits = list(hits)

    def find_windows(self, **kwargs):
        if len(self.hits) > 1:
            return self.hits.pop(0)
        return self.hits[0]


class TestWaitForWindow:
    def test_immediate_hit(self, tmp_path):
        window = {"hwnd": 9, "title": "target"}
        ex = Executor(None, str(tmp_path), probe=_WaitProbe([[window]]), clock=FakeClock())
        assert ex.wait_for_window("target")["window"] == window

    def test_hit_after_polling(self, tmp_path, monkeypatch):
        clock = FakeClock()
        monkeypatch.setattr("deskpilot.executor.core.time.sleep", lambda _: clock.advance(0.1))
        ex = Executor(None, str(tmp_path), probe=_WaitProbe([[], [], [{"hwnd": 9}]]), clock=clock, poll_interval=0.1)
        assert ex.wait_for_window("target", timeout=1.0)["window"]["hwnd"] == 9

    def test_timeout_is_structured(self, tmp_path, monkeypatch):
        clock = FakeClock()
        monkeypatch.setattr("deskpilot.executor.core.time.sleep", lambda _: clock.advance(0.2))
        ex = Executor(None, str(tmp_path), probe=_WaitProbe([[]]), clock=clock, poll_interval=0.2)
        with pytest.raises(Exception) as error:
            ex.wait_for_window("missing", timeout=0.4)
        assert error.value.code == errors.TIMEOUT


class TestCursorAndClipboard:
    def test_cursor_matches_os(self, tmp_path):
        ex = Executor(None, str(tmp_path))
        expected = pyautogui.position()
        assert ex.get_cursor() == {"x": expected.x, "y": expected.y}

    def test_negative_virtual_coordinate_passthrough(self, tmp_path, monkeypatch):
        monkeypatch.setattr("deskpilot.executor.screens.pyautogui.position", lambda: pyautogui.Point(-320, 75))
        assert Executor(None, str(tmp_path)).get_cursor() == {"x": -320, "y": 75}

    @pytest.mark.integration
    def test_real_clipboard_read_write_and_restore(self, tmp_path):
        original = pyperclip.paste()
        ex = Executor(None, str(tmp_path))
        try:
            pyperclip.copy("REQ014-读取")
            assert ex.get_clipboard() == {"text": "REQ014-读取"}
            ex._dispatch("set_clipboard", {"text": "REQ014-写入"}, None)
            assert pyperclip.paste() == "REQ014-写入"
        finally:
            pyperclip.copy(original)


class TestLaunchAndScroll:
    def test_launch_failure_is_structured(self, policy, bindings, approvals, estop, audit_log, clock, monkeypatch):
        from deskpilot.enforcement import Enforcement
        from deskpilot.tools import ToolContext

        executor = Executor(estop, str(Path(policy.audit_dir) / "executor"), probe=FakeProbe(), clock=clock)
        enforcement = Enforcement(policy, bindings, approvals, estop, executor, audit_log)
        ctx = ToolContext(policy=policy, enforcement=enforcement, estop=estop)
        monkeypatch.setattr("deskpilot.executor.core.subprocess.Popen", lambda _: (_ for _ in ()).throw(OSError("synthetic launch failure")))
        result = tools.launch_app(ctx, app="notepad.exe")
        assert result.ok is False
        assert result.error_code == errors.INTERNAL_ERROR
        assert "synthetic launch failure" in result.message

    @pytest.mark.parametrize("direction,expected", [("up", 3), ("down", -3)])
    def test_vertical_scroll_direction(self, tmp_path, monkeypatch, direction, expected):
        calls = []
        monkeypatch.setattr(pyautogui, "scroll", lambda amount, x, y: calls.append((amount, x, y)))
        ex = Executor(None, str(tmp_path), probe=FakeProbe())
        monkeypatch.setattr(ex, "_activate_if_needed", lambda _: True)
        assert ex._scroll(direction, 3, FIXTURE_HWND) == {"status": "ok"}
        assert calls[0][0] == expected


def _vision_executor(tmp_path, clock, scene):
    ex = Executor(None, str(tmp_path), clock=clock, probe=FakeProbe())
    ex._shot_fn = lambda _: scene
    return ex


class TestTemplateBoundaries:
    def test_template_larger_than_scene_is_zero_hit(self, tmp_path, clock):
        scene = Image.new("RGB", (20, 20), "black")
        template = Image.new("RGB", (30, 30), "white")
        path = tmp_path / "large.png"
        template.save(path)
        result = _vision_executor(tmp_path, clock, scene).template_match(str(path), (0, 0, 650, 50))
        assert result == {"found": False, "best_confidence": 0.0, "matches": []}

    def test_constant_template_and_scene_follow_opencv(self, tmp_path, clock):
        scene = Image.new("RGB", (100, 60), "black")
        template = Image.new("RGB", (10, 10), "white")
        path = tmp_path / "constant.png"
        template.save(path)
        result = _vision_executor(tmp_path, clock, scene).template_match(str(path), (0, 0, 650, 50))
        assert result["found"] is True
        assert result["best_confidence"] == 1.0

        nonconstant = Image.new("RGB", (10, 10), "white")
        ImageDraw.Draw(nonconstant).line((0, 0, 9, 9), fill="black", width=2)
        nonconstant.save(path)
        constant_scene = Image.new("RGB", (100, 60), "white")
        result = _vision_executor(tmp_path, clock, constant_scene).template_match(str(path), (0, 0, 100, 60))
        assert result["found"] is False
        assert result["best_confidence"] == 0.0

    def test_nms_keeps_highest_peak(self, tmp_path, clock, monkeypatch):
        scene = Image.new("RGB", (20, 20), "black")
        template = Image.new("RGB", (2, 2), "white")
        path = tmp_path / "small.png"
        template.save(path)
        monkeypatch.setattr("cv2.matchTemplate", lambda *args: np.array([[0.9, 0.95], [0.8, 0.85]], dtype=np.float32))
        result = _vision_executor(tmp_path, clock, scene).template_match(str(path), (0, 0, 650, 50))
        assert len(result["matches"]) == 1
        assert result["matches"][0]["x"] == 2 and result["matches"][0]["y"] == 1
        assert result["best_confidence"] == pytest.approx(0.95)

    def test_at_most_twenty_non_overlapping_peaks(self, tmp_path, clock):
        scene = Image.new("RGB", (650, 50), "black")
        for index in range(21):
            left = 10 + index * 30
            ImageDraw.Draw(scene).rectangle((left, 10, left + 9, 19), fill="white")
            ImageDraw.Draw(scene).line((left, 10, left + 9, 19), fill="black", width=1)
        template = scene.crop((10, 10, 20, 20))
        path = tmp_path / "peak.png"
        template.save(path)
        result = _vision_executor(tmp_path, clock, scene).template_match(str(path), (0, 0, 650, 50))
        assert result["found"] is True
        assert len(result["matches"]) == 20


class TestPathJunction:
    def test_junction_escape_is_rejected_before_write(self, tmp_path, monkeypatch):
        allowed = tmp_path / "allowed"
        outside = tmp_path / "outside"
        allowed.mkdir()
        outside.mkdir()
        link = allowed / "junction"
        subprocess.run(["cmd", "/c", "mklink", "/J", str(link), str(outside)], capture_output=True, check=True)
        ex = Executor(None, str(tmp_path), probe=FakeProbe(), allowed_roots=(str(allowed),))
        target = outside / "escape.png"
        monkeypatch.setattr(ex, "_capture", lambda _: pytest.fail("capture must not run after path rejection"))
        with pytest.raises(Exception) as error:
            ex.screenshot("region", rect=[0, 0, 2, 2], path=str(link / "escape.png"))
        assert error.value.code == errors.INVALID_PARAMS
        assert not target.exists()


class TestNoReplay:
    def test_timeout_does_not_replay_request(self):
        received = []

        class Handler(BaseHTTPRequestHandler):
            def do_POST(self):
                self.rfile.read(int(self.headers.get("Content-Length", 0)))
                received.append(self.path)
                time.sleep(0.2)
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.end_headers()
                self.wfile.write(b'{"ok":true,"error_code":"","message":"ok","data":{}}')

            def log_message(self, *args):
                pass

        server = HTTPServer(("127.0.0.1", 0), Handler)
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            from deskpilot.httpd import remote_call
            with pytest.raises(Exception):
                remote_call("click", {"x": 1, "y": 1}, f"http://127.0.0.1:{server.server_port}", timeout=0.01)
            time.sleep(0.4)
            assert received == ["/call"]
        finally:
            server.shutdown()
            thread.join(timeout=2)
            server.server_close()


class TestStdioLifecycle:
    def test_dialog_service_stop_does_not_abort_process(self):
        result = subprocess.run([sys.executable, "-c", "from deskpilot.dialog_service import DialogService; s=DialogService(); s.start(); s.stop(); print('clean stop')"], cwd=ROOT, capture_output=True, text=True, timeout=10)
        assert result.returncode == 0, result.stdout + result.stderr
        assert "clean stop" in result.stdout

    def test_client_close_exits_stdio_process(self):
        process = subprocess.Popen([sys.executable, "-m", "deskpilot"], cwd=ROOT, stdin=subprocess.PIPE, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        try:
            process.stdin.close()
            assert process.wait(timeout=10) == 0
        finally:
            if process.poll() is None:
                process.kill()
                process.wait(timeout=5)

    def test_inflight_mcp_cancel_stops_request(self):
        process = subprocess.Popen([sys.executable, "-m", "deskpilot"], cwd=ROOT, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True, encoding="utf-8")
        lines = queue.Queue()

        def collect():
            for line in process.stdout:
                lines.put(json.loads(line))

        reader = threading.Thread(target=collect, daemon=True)
        reader.start()
        try:
            initialize = {"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2024-11-05", "capabilities": {}, "clientInfo": {"name": "req014", "version": "1"}}}
            process.stdin.write(json.dumps(initialize) + "\n")
            process.stdin.flush()
            initial = lines.get(timeout=10)
            assert initial["id"] == 1
            process.stdin.write(json.dumps({"jsonrpc": "2.0", "method": "notifications/initialized"}) + "\n")
            call = {"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "wait_for_window", "arguments": {"target": "DP_REQ014_NEVER", "timeout": 5.0}}}
            cancel = {"jsonrpc": "2.0", "method": "notifications/cancelled", "params": {"requestId": 2}}
            process.stdin.write(json.dumps(call) + "\n" + json.dumps(cancel) + "\n")
            process.stdin.flush()
            deadline = time.monotonic() + 2.0
            response = None
            while time.monotonic() < deadline:
                item = lines.get(timeout=max(0.1, deadline - time.monotonic()))
                if item.get("id") == 2:
                    response = item
                    break
            assert response is not None, "取消后 2 秒内未收到响应"
            assert response.get("error", {}).get("code") == -32800
        finally:
            if process.poll() is None:
                process.kill()
                process.wait(timeout=5)
