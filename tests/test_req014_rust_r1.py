"""REQ-014 R1 Rust 交付件外部黑盒测试；不导入 Rust 或 Python 业务实现。"""

from __future__ import annotations

import ctypes
import json
import os
import queue
import subprocess
import threading
import time
import urllib.request
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[1]
EXE = Path(os.environ.get("DESKPILOT_RUST_EXE", ROOT / "rust" / "target" / "debug" / "deskpilot.exe"))
GOLDEN = json.loads((ROOT / "audit" / "req014-rust" / "golden" / "mcp-public-contract.json").read_text(encoding="utf-8"))
IMPLEMENTED = ["screenshot", "ocr", "find_window", "get_ui_tree", "get_clickable_map", "list_desktop_icons", "template_match", "get_cursor", "get_clipboard", "browser_snapshot", "browser_get_rect", "wait_for_window", "wait_for_element", "move", "scroll", "attach", "detach", "request_remove_from_whitelist", "launch_app", "activate_window", "set_window_rect", "click_element", "type_element", "click", "click_text", "type_text", "key", "set_clipboard", "drag", "mouse_down", "mouse_up", "hold"]

pytestmark = pytest.mark.integration


class Stdio:
    def __init__(self, env=None):
        assert EXE.is_file(), f"Rust 交付件不存在: {EXE}"
        environment = dict(os.environ)
        environment.setdefault("DESKPILOT_POLICY_PATH", str(ROOT / "policy.yml"))
        environment.update(env or {})
        self.process = subprocess.Popen(
            [str(EXE)], cwd=EXE.parent, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
            stderr=subprocess.PIPE, text=True, encoding="utf-8", env=environment,
        )
        self.lines = queue.Queue()
        self.pending = {}
        self.reader = threading.Thread(target=self._collect, daemon=True)
        self.reader.start()

    def _collect(self):
        for line in self.process.stdout:
            self.lines.put(json.loads(line))

    def send(self, value):
        self.process.stdin.write(json.dumps(value, ensure_ascii=False) + "\n")
        self.process.stdin.flush()

    def response(self, request_id, timeout=3):
        if request_id in self.pending:
            return self.pending.pop(request_id)
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            item = self.lines.get(timeout=max(0.05, deadline - time.monotonic()))
            if item.get("id") == request_id:
                return item
            self.pending[item.get("id")] = item
        raise AssertionError(f"请求 {request_id} 未在 {timeout}s 内响应")

    def initialize(self):
        self.send({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
            "protocolVersion": "2025-11-25", "capabilities": {},
            "clientInfo": {"name": "req014-rust-r1", "version": "1"},
        }})
        response = self.response(1)
        self.send({"jsonrpc": "2.0", "method": "notifications/initialized"})
        return response

    def call(self, request_id, name, arguments=None, timeout=3):
        self.send({"jsonrpc": "2.0", "id": request_id, "method": "tools/call", "params": {
            "name": name, "arguments": arguments or {},
        }})
        response = self.response(request_id, timeout=timeout)
        return json.loads(response["result"]["content"][0]["text"])

    def close(self):
        if self.process.poll() is None:
            self.process.stdin.close()
            assert self.process.wait(timeout=3) == 0, self.process.stderr.read()
        self.process.stderr.close()
        self.process.stdout.close()
        self.reader.join(timeout=1)


@pytest.fixture
def stdio():
    session = Stdio()
    try:
        yield session
    finally:
        if session.process.poll() is None:
            session.process.kill()
            session.process.wait(timeout=3)


def test_initialize_matches_golden_and_client_close_exits(stdio):
    response = stdio.initialize()
    assert response["result"] == GOLDEN["initialize"]
    assert "error" not in response
    stdio.close()
    assert stdio.process.returncode == 0


def test_tools_list_only_exposes_implemented_exact_golden_tools(stdio):
    stdio.initialize()
    stdio.send({"jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {}})
    tools = stdio.response(2)["result"]["tools"]
    assert [tool["name"] for tool in tools] == IMPLEMENTED
    expected = [tool for tool in GOLDEN["tools"] if tool["name"] in IMPLEMENTED]
    assert tools == expected


def test_get_cursor_matches_windows(stdio):
    stdio.initialize()

    class Point(ctypes.Structure):
        _fields_ = [("x", ctypes.c_long), ("y", ctypes.c_long)]

    point = Point()
    assert ctypes.windll.user32.GetCursorPos(ctypes.byref(point))
    result = stdio.call(2, "get_cursor")
    assert result == {"ok": True, "error_code": "", "message": "ok", "data": {"x": point.x, "y": point.y}}


def test_find_window_validation_zero_hit_and_real_window(stdio):
    stdio.initialize()
    invalid = stdio.call(2, "find_window")
    assert invalid["ok"] is False and invalid["error_code"] == "INVALID_PARAMS"
    empty = stdio.call(3, "find_window", {"title": "DP_REQ014_NEVER_7F50EA"})
    assert empty == {"ok": True, "error_code": "", "message": "未找到目标窗口，可改按进程名(process)或句柄(hwnd)查找", "data": {"windows": []}}
    found = stdio.call(4, "find_window", {"process": " EXPLORER.EXE "})
    assert found["ok"] is True and found["data"]["windows"]
    for window in found["data"]["windows"]:
        assert window["process"] == "explorer.exe"
        assert set(window) == {"hwnd", "title", "process", "rect", "visible"}
        assert len(window["rect"]) == 4


def test_wait_timeout_and_standard_inflight_cancellation(stdio):
    stdio.initialize()
    timeout = stdio.call(2, "wait_for_window", {"target": "DP_REQ014_NEVER_7F50EA", "timeout": 0.05})
    assert timeout["ok"] is False and timeout["error_code"] == "TIMEOUT"
    stdio.send({"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {
        "name": "wait_for_window", "arguments": {"target": "DP_REQ014_NEVER_7F50EA", "timeout": 5},
    }})
    stdio.send({"jsonrpc": "2.0", "method": "notifications/cancelled", "params": {"requestId": 3}})
    started = time.monotonic()
    cancelled = stdio.response(3, timeout=2)
    assert time.monotonic() - started < 2
    assert cancelled["error"]["code"] == -32800


def test_malformed_json_and_unknown_method_are_structured(stdio):
    stdio.process.stdin.write("{not-json}\n")
    stdio.process.stdin.flush()
    malformed = stdio.lines.get(timeout=3)
    assert malformed["id"] is None and malformed["error"]["code"] == -32700
    stdio.send({"jsonrpc": "2.0", "id": 9, "method": "unknown/method"})
    assert stdio.response(9)["error"]["code"] == -32601


def test_daemon_health_version_and_real_call(tmp_path):
    assert EXE.is_file(), f"Rust 交付件不存在: {EXE}"
    import socket
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        port = sock.getsockname()[1]
    env = dict(os.environ, DESKPILOT_DAEMON_PORT=str(port), DESKPILOT_AUDIT_DIR=str(tmp_path),
               DESKPILOT_POLICY_PATH=str(ROOT / "policy.yml"))
    process = subprocess.Popen([str(EXE), "--daemon"], cwd=EXE.parent, env=env,
                               stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, text=True)
    base = f"http://127.0.0.1:{port}"
    try:
        deadline = time.monotonic() + 5
        while True:
            try:
                with urllib.request.urlopen(base + "/health", timeout=0.2) as response:
                    assert json.loads(response.read()) == {"status": "ok", "dpi_mode": "PMv2"}
                    break
            except OSError:
                if time.monotonic() >= deadline:
                    raise
                time.sleep(0.05)
        with urllib.request.urlopen(base + "/version", timeout=2) as response:
            assert json.loads(response.read()) == {"version": "0.4.6"}
        request = urllib.request.Request(base + "/call", data=json.dumps({"tool": "get_cursor", "params": {}}).encode(),
                                         headers={"Content-Type": "application/json"}, method="POST")
        with urllib.request.urlopen(request, timeout=2) as response:
            result = json.loads(response.read())
        assert result["ok"] is True and set(result["data"]) == {"x", "y"}
    finally:
        process.kill()
        process.wait(timeout=3)
