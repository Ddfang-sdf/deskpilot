"""REQ-014 R1-S3 原生人类审批的 Rust 外部黑盒。"""

from __future__ import annotations

import ctypes
import json
import os
import shutil
import subprocess
import time
from pathlib import Path

import pyautogui
import pytest
import uiautomation as uia
import yaml

from .test_req014_rust_r1 import Stdio
from .test_req014_rust_r1_security import policy_env, stop_targets

ROOT = Path(__file__).resolve().parents[1]
FIXTURE = ROOT / "tests" / "fixtures" / "uia-window" / "Cargo.toml"

pytestmark = pytest.mark.integration


def start_target(tmp_path, process_name):
    target = ROOT / "audit" / "req014-rust" / "uia-test-target"
    subprocess.run(["cargo", "build", "--release", "--manifest-path", str(FIXTURE)],
                   check=True, capture_output=True, env=dict(os.environ, CARGO_TARGET_DIR=str(target)), timeout=120)
    exe = tmp_path / process_name
    shutil.copy2(target / "release" / "uia-window.exe", exe)
    return [subprocess.Popen([str(exe)], cwd=tmp_path)]


def start_attach(session, process):
    session.send({"jsonrpc": "2.0", "id": 20, "method": "tools/call", "params": {
        "name": "attach", "arguments": {"process": process},
    }})


def attach_frame(session, timeout=10):
    frame = session.response(20, timeout=timeout)
    return json.loads(frame["result"]["content"][0]["text"])


def wait_dialog(title, timeout=5):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        hwnd = ctypes.windll.user32.FindWindowW(None, title)
        if hwnd:
            return hwnd
        time.sleep(0.05)
    raise AssertionError(f"审批窗口未出现: {title}")


def click_button(hwnd, name):
    buttons = []

    def walk(control, depth=0):
        if not control or depth > 14:
            return
        if control.ControlTypeName == "ButtonControl" and control.Name == name:
            buttons.append(control)
        for child in control.GetChildren():
            walk(child, depth + 1)

    walk(uia.ControlFromHandle(hwnd))
    assert len(buttons) == 1, f"按钮 {name} 不存在或不唯一"
    buttons[0].GetInvokePattern().Invoke()


def close_session(session):
    if session.process.poll() is None:
        session.process.stdin.close()
        assert session.process.wait(timeout=3) == 0


def test_enroll_allow_once_is_session_scoped(tmp_path):
    processes = start_target(tmp_path, "unapproved.exe")
    session = Stdio(env=policy_env(tmp_path))
    try:
        session.initialize()
        start_attach(session, "unapproved.exe")
        dialog = wait_dialog("DeskPilot 入白审批")
        click_button(dialog, "允许一次")
        attached = attach_frame(session)
        assert attached["ok"] is True, attached
        assert session.call(21, "detach", {"token": attached["data"]["token"]})["ok"] is True
        again = session.call(22, "attach", {"process": "unapproved.exe"})
        assert again["ok"] is True, again
        assert not (tmp_path / "policy.local.yml").exists()
    finally:
        if session.process.poll() is None:
            session.process.kill(); session.process.wait(timeout=3)
        stop_targets(processes)


def test_enroll_permanent_survives_process_restart(tmp_path):
    processes = start_target(tmp_path, "unapproved.exe")
    env = policy_env(tmp_path)
    session = Stdio(env=env)
    try:
        session.initialize()
        start_attach(session, "unapproved.exe")
        click_button(wait_dialog("DeskPilot 入白审批"), "永久加入")
        assert attach_frame(session)["ok"] is True
        local = yaml.safe_load((tmp_path / "policy.local.yml").read_text(encoding="utf-8"))
        assert {"process": "unapproved.exe", "max_level": "L2"} in local["whitelist"]
        close_session(session)
        session = Stdio(env=env)
        session.initialize()
        attached = session.call(23, "attach", {"process": "unapproved.exe"})
        assert attached["ok"] is True, attached
    finally:
        if session.process.poll() is None:
            session.process.kill(); session.process.wait(timeout=3)
        stop_targets(processes)


def activate_os_window(hwnd):
    user32 = ctypes.windll.user32
    kernel32 = ctypes.windll.kernel32
    for attempt in range(3):
        foreground = user32.GetForegroundWindow()
        current = kernel32.GetCurrentThreadId()
        foreground_thread = user32.GetWindowThreadProcessId(foreground, None)
        attached = foreground_thread != current
        if attached:
            user32.AttachThreadInput(current, foreground_thread, True)
        try:
            user32.ShowWindow(hwnd, 5)
            user32.SetForegroundWindow(hwnd)
            user32.BringWindowToTop(hwnd)
        finally:
            if attached:
                user32.AttachThreadInput(current, foreground_thread, False)
        if user32.GetForegroundWindow() == hwnd:
            return True
        if attempt < 2:
            time.sleep(0.08)
    return False


def test_enroll_escape_denies_without_local_change(tmp_path):
    processes = start_target(tmp_path, "unapproved.exe")
    session = Stdio(env=policy_env(tmp_path))
    try:
        session.initialize()
        start_attach(session, "unapproved.exe")
        dialog = wait_dialog("DeskPilot 入白审批")
        assert activate_os_window(dialog)
        pyautogui.press("esc")
        result = attach_frame(session)
        assert result["ok"] is False and result["error_code"] == "APPROVAL_DENIED"
        assert not (tmp_path / "policy.local.yml").exists()
    finally:
        if session.process.poll() is None:
            session.process.kill(); session.process.wait(timeout=3)
        stop_targets(processes)


def test_enroll_timeout_is_bounded(tmp_path):
    processes = start_target(tmp_path, "unapproved.exe")
    env = policy_env(tmp_path)
    policy = tmp_path / "policy.yml"
    policy.write_text(policy.read_text(encoding="utf-8").replace("approval_ttl: 90", "approval_ttl: 2"), encoding="utf-8")
    session = Stdio(env=env)
    try:
        session.initialize()
        started = time.monotonic()
        start_attach(session, "unapproved.exe")
        wait_dialog("DeskPilot 入白审批")
        result = attach_frame(session, timeout=5)
        assert result["ok"] is False and result["error_code"] == "APPROVAL_TIMEOUT"
        assert 1.5 <= time.monotonic() - started <= 5
    finally:
        if session.process.poll() is None:
            session.process.kill(); session.process.wait(timeout=3)
        stop_targets(processes)


def test_terminal_attach_uses_l3_approval(tmp_path):
    processes = start_target(tmp_path, "powershell.exe")
    session = Stdio(env=policy_env(tmp_path))
    try:
        session.initialize()
        start_attach(session, "powershell.exe")
        click_button(wait_dialog("DeskPilot 审批"), "允许一次")
        result = attach_frame(session)
        assert result["ok"] is True, result
        assert not (tmp_path / "policy.local.yml").exists()
    finally:
        if session.process.poll() is None:
            session.process.kill(); session.process.wait(timeout=3)
        stop_targets(processes)


def test_pending_approval_cancellation_closes_dialog(tmp_path):
    processes = start_target(tmp_path, "unapproved.exe")
    session = Stdio(env=policy_env(tmp_path))
    try:
        session.initialize()
        start_attach(session, "unapproved.exe")
        dialog = wait_dialog("DeskPilot 入白审批")
        session.send({"jsonrpc": "2.0", "method": "notifications/cancelled", "params": {"requestId": 20}})
        response = session.response(20, timeout=2)
        assert response["error"]["code"] == -32800
        deadline = time.monotonic() + 2
        while ctypes.windll.user32.IsWindow(dialog) and time.monotonic() < deadline:
            time.sleep(0.05)
        assert not ctypes.windll.user32.IsWindow(dialog)
    finally:
        if session.process.poll() is None:
            session.process.kill(); session.process.wait(timeout=3)
        stop_targets(processes)
