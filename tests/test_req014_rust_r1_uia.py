"""REQ-014 R1-S2 直接 COM UIA 与元素等待的 Rust 外部黑盒。"""

from __future__ import annotations

import os
import shutil
import subprocess
import time
from pathlib import Path

import pytest

from .test_req014_rust_r1 import Stdio
from .test_req014_rust_r1_security import policy_env, stop_targets

ROOT = Path(__file__).resolve().parents[1]
FIXTURE = ROOT / "tests" / "fixtures" / "uia-window" / "Cargo.toml"

pytestmark = pytest.mark.integration


def start_target(tmp_path):
    target = ROOT / "audit" / "req014-rust" / "uia-test-target"
    subprocess.run(["cargo", "build", "--release", "--manifest-path", str(FIXTURE)],
                   check=True, capture_output=True, env=dict(os.environ, CARGO_TARGET_DIR=str(target)), timeout=120)
    exe = tmp_path / "wxwork.exe"
    shutil.copy2(target / "release" / "uia-window.exe", exe)
    return [subprocess.Popen([str(exe)], cwd=tmp_path)]


def ready_session(tmp_path):
    processes = start_target(tmp_path)
    session = Stdio(env=policy_env(tmp_path))
    session.initialize()
    target = session.call(2, "wait_for_window", {"target": "REQ014 UIA 合成窗口", "timeout": 8})
    assert target["ok"] is True, target
    return processes, session, target["data"]["window"]


def finish(processes, session):
    if session.process.poll() is None:
        session.process.kill(); session.process.wait(timeout=3)
    stop_targets(processes)


def test_real_uia_tree_shape_and_case_insensitive_type_filter(tmp_path):
    processes, session, window = ready_session(tmp_path)
    try:
        tree = session.call(3, "get_ui_tree", {"window": window["hwnd"]})
        assert tree["ok"] is True, tree
        assert tree["data"]["coord_space"] == "virtual_desktop"
        assert tree["data"]["truncated"] is False
        elements = tree["data"]["elements"]
        assert any(node["name"] == "R1 Accept" for node in elements)
        for node in elements:
            assert set(node) == {"name", "control_type", "automation_id", "rect", "interactable", "depth"}
            assert len(node["rect"]) == 4 and isinstance(node["depth"], int)
        filtered = session.call(4, "get_ui_tree", {"window": window["hwnd"], "control_type": "bUtToN"})
        assert filtered["ok"] is True
        assert filtered["data"]["elements"]
        assert all("button" in node["control_type"].lower() for node in filtered["data"]["elements"])
    finally:
        finish(processes, session)


def test_uia_parameter_and_missing_window_errors(tmp_path):
    processes, session, window = ready_session(tmp_path)
    try:
        missing = session.call(3, "get_ui_tree", {})
        assert missing["ok"] is False and missing["error_code"] == "INVALID_PARAMS"
        gone = session.call(4, "get_ui_tree", {"window": 9223372036854775806})
        assert gone["ok"] is False and gone["error_code"] in {"WINDOW_GONE", "INTERNAL_ERROR"}
        stop_targets(processes)
        time.sleep(0.2)
        closed = session.call(5, "get_ui_tree", {"window": window["hwnd"]})
        assert closed["ok"] is False and closed["error_code"] in {"WINDOW_GONE", "INTERNAL_ERROR"}
    finally:
        finish(processes, session)


def test_wait_for_delayed_element_and_detach_invalidation(tmp_path):
    processes, session, window = ready_session(tmp_path)
    try:
        attached = session.call(3, "attach", {"hwnd": window["hwnd"]})
        token = attached["data"]["token"]
        started = time.monotonic()
        result = session.call(4, "wait_for_element", {"token": token, "name": "R1 Delayed", "timeout": 5})
        assert result["ok"] is True, result
        assert result["data"]["status"] == "ok"
        assert result["data"]["element"]["name"] == "R1 Delayed"
        assert 0.5 <= result["data"]["elapsed"] <= 5
        assert time.monotonic() - started < 5.5
        detached = session.call(5, "detach", {"token": token})
        assert detached["ok"] is True
        reused = session.call(6, "wait_for_element", {"token": token, "name": "R1 Accept", "timeout": 0.1})
        assert reused["ok"] is False and reused["error_code"] == "NO_BINDING"
    finally:
        finish(processes, session)


def test_wait_for_element_inflight_cancellation(tmp_path):
    processes, session, window = ready_session(tmp_path)
    try:
        token = session.call(3, "attach", {"hwnd": window["hwnd"]})["data"]["token"]
        session.send({"jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": {
            "name": "wait_for_element", "arguments": {"token": token, "name": "R1 Never", "timeout": 5},
        }})
        session.send({"jsonrpc": "2.0", "method": "notifications/cancelled", "params": {"requestId": 4}})
        response = session.response(4, timeout=2)
        assert response["error"]["code"] == -32800
    finally:
        finish(processes, session)
