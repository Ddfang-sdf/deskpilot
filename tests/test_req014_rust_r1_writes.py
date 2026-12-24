"""REQ-014 R1-S6 首批 UIA 写操作与强制审计链黑盒。"""

from __future__ import annotations

import ctypes
from ctypes import wintypes
import datetime
import hashlib
import json
import shutil
from pathlib import Path

import pytest

from .test_req014_rust_r1 import Stdio
from .test_req014_rust_r1_security import policy_env
from .test_req014_rust_r1_uia import finish, ready_session

pytestmark = pytest.mark.integration


def dlg_text(hwnd, control_id):
    user32 = ctypes.windll.user32
    user32.GetDlgItem.argtypes = [wintypes.HWND, ctypes.c_int]
    user32.GetDlgItem.restype = wintypes.HWND
    child = user32.GetDlgItem(hwnd, control_id)
    assert child, (hwnd, control_id)
    buffer = ctypes.create_unicode_buffer(1024)
    user32.SendMessageW.argtypes = [wintypes.HWND, wintypes.UINT, ctypes.c_size_t, ctypes.c_void_p]
    user32.SendMessageW.restype = ctypes.c_ssize_t
    length = user32.SendMessageW(child, 0x000D, len(buffer), ctypes.cast(buffer, ctypes.c_void_p))
    return buffer.value[:length]


def attach(session, hwnd):
    result = session.call(10, "attach", {"hwnd": hwnd})
    assert result["ok"] is True, result
    return result["data"]["token"]


def audit_records(tmp_path):
    day = datetime.datetime.now().strftime("%Y%m%d")
    path = tmp_path / "audit" / "logs" / f"audit-{day}.jsonl"
    return [json.loads(line) for line in path.read_text(encoding="utf-8").splitlines()]


def test_invoke_click_has_real_side_effect_and_jpeg_evidence(tmp_path):
    processes, session, window = ready_session(tmp_path)
    try:
        token = attach(session, window["hwnd"])
        result = session.call(11, "click_element", {"token": token, "name": "R1 Accept"})
        assert result["ok"] is True, result
        assert result["data"]["element"]["name"] == "R1 Accept"
        assert dlg_text(window["hwnd"], 1004) == "clicks=1"
        before = Path(result["data"]["before_shot"])
        after = Path(result["data"]["after_shot"])
        assert before.is_file() and after.is_file()
        assert before.suffix == after.suffix == ".jpg"
        assert before.read_bytes().startswith(b"\xff\xd8")
        assert after.read_bytes().startswith(b"\xff\xd8")
        records = [entry for entry in audit_records(tmp_path) if entry.get("tool") == "click_element"]
        assert [entry["result"] for entry in records[-2:]] == ["执行中", "ok"]
        assert records[-1]["before_shot"] == str(before)
        assert records[-1]["after_shot"] == str(after)
        assert records[-1]["binding_token"] == hashlib.sha256(token.encode()).hexdigest()[:12]
    finally:
        finish(processes, session)


def test_value_pattern_sets_unicode_and_reads_back(tmp_path):
    processes, session, window = ready_session(tmp_path)
    try:
        token = attach(session, window["hwnd"])
        text = "REQ014 中文写值✓\nsecond line"
        result = session.call(12, "type_element", {
            "token": token, "automation_id": "1003", "text": text,
        })
        assert result["ok"] is True, result
        assert dlg_text(window["hwnd"], 1003) == text, result
        records = [entry for entry in audit_records(tmp_path) if entry.get("tool") == "type_element"]
        assert records[-1]["params_full"] == f"<redacted:length={len(text)}>"
    finally:
        finish(processes, session)


def test_write_locator_errors_have_no_click_side_effect(tmp_path):
    processes, session, window = ready_session(tmp_path)
    try:
        token = attach(session, window["hwnd"])
        cases = [
            ({"token": "invalid", "name": "R1 Accept"}, "NO_BINDING"),
            ({"token": token}, "INVALID_PARAMS"),
            ({"token": token, "name": "R1 Never"}, "ELEMENT_NOT_FOUND"),
            ({"token": token, "name": "R1 Duplicate"}, "ELEMENT_AMBIGUOUS"),
            ({"token": token, "name": "R1 Disabled"}, "ELEMENT_DISABLED"),
            ({"token": token, "name": "R1 Accept", "text": "x"}, "ELEMENT_UNSUPPORTED"),
        ]
        for index, (params, code) in enumerate(cases, 20):
            tool = "type_element" if "text" in params else "click_element"
            result = session.call(index, tool, params)
            assert result["ok"] is False and result["error_code"] == code, result
        assert dlg_text(window["hwnd"], 1004) == "clicks=0"
    finally:
        finish(processes, session)


def test_audit_failure_blocks_physical_side_effect(tmp_path):
    processes, session, window = ready_session(tmp_path)
    try:
        token = attach(session, window["hwnd"])
        logs = tmp_path / "audit" / "logs"
        shutil.rmtree(logs)
        logs.write_text("audit path blocker", encoding="utf-8")
        result = session.call(30, "click_element", {"token": token, "name": "R1 Accept"})
        assert result["ok"] is False and result["error_code"] == "AUDIT_FAILURE", result
        assert dlg_text(window["hwnd"], 1004) == "clicks=0"
    finally:
        finish(processes, session)
