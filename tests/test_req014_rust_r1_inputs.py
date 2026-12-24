"""REQ-014 其余输入与窗口工具的 Rust 外部黑盒。"""

from __future__ import annotations

import ctypes
from ctypes import wintypes
import time
from pathlib import Path

import pyperclip
import pytest

from .test_req014_rust_r1 import Stdio
from .test_req014_rust_r1_security import policy_env, stop_targets
from .test_req014_rust_r1_uia import finish, ready_session, start_target
from .test_req014_rust_r1_writes import attach, dlg_text

pytestmark = pytest.mark.integration


def element(session, token, name):
    result = session.call(50, "click_element", {"token": token, "name": name})
    assert result["ok"] is True, result
    return result


def test_clipboard_text_key_and_readback(tmp_path):
    processes, session, window = ready_session(tmp_path)
    try:
        token = attach(session, window["hwnd"])
        clipped = session.call(31, "set_clipboard", {"token": token, "text": "剪贴板中文✓"})
        assert clipped["ok"] is True, clipped
        assert pyperclip.paste() == "剪贴板中文✓"
        read_clipboard = session.call(51, "get_clipboard", {})
        assert read_clipboard["ok"] is True and read_clipboard["data"]["text"] == "剪贴板中文✓"
        cleared = session.call(32, "type_element", {"token": token, "automation_id": "1003", "text": ""})
        assert cleared["ok"] is True, cleared
        text = "Rust 剪贴板输入✓"
        typed = session.call(33, "type_text", {"token": token, "text": text})
        assert typed["ok"] is True, typed
        assert typed["data"]["mode"] == "clipboard"
        assert typed["data"]["note"] == "读回校验一致"
        assert dlg_text(window["hwnd"], 1003) == text
        removed = session.call(34, "key", {"token": token, "key": "backspace"})
        assert removed["ok"] is True, removed
        assert dlg_text(window["hwnd"], 1003) == text[:-1]
        unknown = session.call(35, "key", {"token": token, "key": "ctrl+shift+f11"})
        assert unknown["ok"] is False and unknown["error_code"] == "KEY_UNKNOWN"
        assert dlg_text(window["hwnd"], 1003) == text[:-1]
    finally:
        finish(processes, session)


def test_coordinate_click_window_geometry_and_activation(tmp_path):
    processes, session, window = ready_session(tmp_path)
    try:
        token = attach(session, window["hwnd"])
        tree = session.call(36, "get_ui_tree", {"window": window["hwnd"]})
        button = next(node for node in tree["data"]["elements"] if node["name"] == "R1 Accept")
        left, top, right, bottom = button["rect"]
        clicked = session.call(37, "click", {
            "token": token, "x": (left + right) // 2, "y": (top + bottom) // 2,
            "clicks": 2, "button": "left",
        })
        assert clicked["ok"] is True, clicked
        assert dlg_text(window["hwnd"], 1004) == "clicks=2"
        moved = session.call(38, "set_window_rect", {"token": token, "rect": [120, 90, 760, 550]})
        assert moved["ok"] is True, moved
        rect = wintypes.RECT()
        assert ctypes.windll.user32.GetWindowRect(window["hwnd"], ctypes.byref(rect))
        assert [rect.left, rect.top, rect.right, rect.bottom] == moved["data"]["rect"]
        ctypes.windll.user32.ShowWindow(window["hwnd"], 6)
        activated = session.call(39, "activate_window", {"token": token})
        assert activated["ok"] is True, activated
        assert ctypes.windll.user32.GetForegroundWindow() == window["hwnd"]
        assert not ctypes.windll.user32.IsIconic(window["hwnd"])
        scrolled = session.call(40, "scroll", {"token": token, "direction": "down", "amount": 1})
        assert scrolled["ok"] is True, scrolled
    finally:
        finish(processes, session)


def test_mouse_primitives_hold_and_move(tmp_path):
    processes, session, window = ready_session(tmp_path)
    try:
        token = attach(session, window["hwnd"])
        tree = session.call(41, "get_ui_tree", {"window": window["hwnd"]})
        button = next(node for node in tree["data"]["elements"] if node["name"] == "R1 Accept")
        left, top, right, bottom = button["rect"]
        x, y = (left + right) // 2, (top + bottom) // 2
        activated = session.call(49, "activate_window", {"token": token})
        assert activated["ok"] is True, activated
        moved = session.call(42, "move", {"x": x, "y": y})
        assert moved["ok"] is True, moved
        down = session.call(43, "mouse_down", {"token": token, "button": "left"})
        assert down["ok"] is True and down["data"]["pressed"] == ["left"]
        assert down["data"]["before_shot"] == down["data"]["after_shot"] == ""
        up = session.call(44, "mouse_up", {"token": token, "button": "left"})
        assert up["ok"] is True and up["data"]["released"] is True
        assert dlg_text(window["hwnd"], 1004) == "clicks=1"
        noop = session.call(45, "mouse_up", {"token": token, "button": "left"})
        assert noop["data"]["released"] is False
        held = session.call(46, "hold", {"token": token, "button": "left", "duration_ms": 50})
        assert held["ok"] is True and held["data"]["held_ms"] == 50
        assert dlg_text(window["hwnd"], 1004) == "clicks=2"
        invalid = session.call(47, "hold", {"token": token, "duration_ms": 0})
        assert invalid["ok"] is False and invalid["error_code"] == "INVALID_PARAMS"
    finally:
        finish(processes, session)


def test_drag_and_bounds(tmp_path):
    processes, session, window = ready_session(tmp_path)
    try:
        token = attach(session, window["hwnd"])
        assert session.call(52, "activate_window", {"token": token})["ok"] is True
        tree = session.call(53, "get_ui_tree", {"window": window["hwnd"]})
        button = next(node for node in tree["data"]["elements"] if node["name"] == "R1 Accept")
        left, top, right, bottom = button["rect"]
        start = [(left + right) // 2, (top + bottom) // 2]
        dragged = session.call(54, "drag", {"token": token, "start": start, "end": start, "duration_ms": 50})
        assert dragged["ok"] is True, dragged
        assert dlg_text(window["hwnd"], 1004) == "clicks=1"
        rejected = session.call(55, "drag", {"token": token, "start": [-100000, -100000], "end": start})
        assert rejected["ok"] is False and rejected["error_code"] == "OUT_OF_BOUNDS"
        assert dlg_text(window["hwnd"], 1004) == "clicks=1"
    finally:
        finish(processes, session)


def test_launch_app_returns_real_pid(tmp_path):
    processes, session, window = ready_session(tmp_path)
    launched = None
    try:
        source = Path(processes[0].args[0])
        result = session.call(48, "launch_app", {"app": str(source)})
        assert result["ok"] is True, result
        pid = result["data"]["pid"]
        assert isinstance(pid, int) and pid > 0
        launched = ctypes.windll.kernel32.OpenProcess(0x1000, False, pid)
        assert launched
        ctypes.windll.kernel32.CloseHandle(launched)
        import subprocess
        subprocess.run(["taskkill", "/PID", str(pid), "/T", "/F"], capture_output=True, timeout=10)
    finally:
        finish(processes, session)
