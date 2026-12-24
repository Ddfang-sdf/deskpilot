"""REQ-014 R1-S1 策略、绑定与审计的 Rust 外部黑盒验收。"""

from __future__ import annotations

import datetime
import hashlib
import json
import os
import shutil
import socket
import subprocess
import time
import urllib.request
from pathlib import Path

import pytest

from .test_req014_rust_r1 import EXE, Stdio

ROOT = Path(__file__).resolve().parents[1]
FIXTURE = ROOT / "tests" / "fixtures" / "blind-window" / "Cargo.toml"

pytestmark = pytest.mark.integration


def build_target(directory: Path, process_name="wxwork.exe", count=1):
    target = ROOT / "audit" / "req014-rust" / "test-apps-target"
    subprocess.run(["cargo", "build", "--release", "--manifest-path", str(FIXTURE)],
                   check=True, capture_output=True, env=dict(os.environ, CARGO_TARGET_DIR=str(target)), timeout=120)
    exe = directory / process_name
    shutil.copy2(target / "release" / "blind-window.exe", exe)
    processes = [subprocess.Popen([str(exe)], cwd=directory) for _ in range(count)]
    return processes


def stop_targets(processes):
    for process in processes:
        subprocess.run(["taskkill", "/PID", str(process.pid), "/T", "/F"], capture_output=True, timeout=10)
    for process in processes:
        try:
            process.wait(timeout=3)
        except subprocess.TimeoutExpired:
            pass


def policy_env(tmp_path: Path, local_text=None, cap=None):
    text = (ROOT / "policy.yml").read_text(encoding="utf-8")
    if cap is not None:
        text = text.replace("{ process: wxwork.exe, max_level: L2 }", f"{{ process: wxwork.exe, max_level: {cap} }}")
    policy = tmp_path / "policy.yml"
    policy.write_text(text, encoding="utf-8")
    local = tmp_path / "policy.local.yml"
    if local_text is not None:
        local.write_text(local_text, encoding="utf-8")
    return {
        "DESKPILOT_POLICY_PATH": str(policy),
        "DESKPILOT_LOCAL_POLICY_PATH": str(local),
        "DESKPILOT_AUDIT_DIR": str(tmp_path / "audit"),
    }


def target_windows(session, process, count=1):
    deadline = time.monotonic() + 8
    while time.monotonic() < deadline:
        found = session.call(3, "find_window", {"process": process})["data"]["windows"]
        found = [w for w in found if w["title"] == "REQ014 全盲合成窗口"]
        if len(found) >= count:
            return found
        time.sleep(0.05)
    raise AssertionError(f"合成窗口 {process} 未在 8 秒内就绪")


def attach_result(session, hwnd):
    return session.call(20, "attach", {"hwnd": hwnd})


def test_attach_detach_and_token_invalidation(tmp_path):
    processes = build_target(tmp_path)
    session = Stdio(env=policy_env(tmp_path))
    try:
        session.initialize()
        target = target_windows(session, "wxwork.exe")[0]
        attached = attach_result(session, target["hwnd"])
        assert attached["ok"] is True, attached
        assert attached["message"] == "attach 成功"
        assert attached["data"]["hwnd"] == target["hwnd"]
        assert attached["data"]["process"] == "wxwork.exe"
        assert attached["data"]["rect"] == target["rect"]
        assert len(attached["data"]["token"]) == 32
        token = attached["data"]["token"]
        detached = session.call(21, "detach", {"token": token})
        assert detached == {"ok": True, "error_code": "", "message": "已解绑", "data": None}
        reused = session.call(22, "detach", {"token": token})
        assert reused["ok"] is False and reused["error_code"] == "NO_BINDING"
    finally:
        session.process.kill(); session.process.wait(timeout=3)
        stop_targets(processes)


def test_ambiguous_attach_returns_candidates_without_binding(tmp_path):
    processes = build_target(tmp_path, count=2)
    session = Stdio(env=policy_env(tmp_path))
    try:
        session.initialize()
        target_windows(session, "wxwork.exe", count=2)
        result = session.call(2, "attach", {"process": "wxwork.exe"})
        assert result["ok"] is False and result["error_code"] == "AMBIGUOUS_TARGET"
        assert len(result["data"]["candidates"]) == 2
        assert "token" not in result["data"]
    finally:
        session.process.kill(); session.process.wait(timeout=3)
        stop_targets(processes)


def test_local_tombstone_overrides_factory_whitelist(tmp_path):
    processes = build_target(tmp_path)
    env = policy_env(tmp_path, "whitelist:\n  - {process: wxwork.exe, max_level: null}\n")
    session = Stdio(env=env)
    try:
        session.initialize()
        target = target_windows(session, "wxwork.exe")[0]
        result = attach_result(session, target["hwnd"])
        assert result["ok"] is False and result["error_code"] == "REVOKED_BY_HUMAN"
        assert result["data"] is None
    finally:
        session.process.kill(); session.process.wait(timeout=3)
        stop_targets(processes)


def test_self_protection_and_policy_cap(tmp_path):
    protected_dir = tmp_path / "protected"
    protected_dir.mkdir()
    processes = build_target(protected_dir, process_name="deskpilot.exe")
    session = Stdio(env=policy_env(tmp_path))
    try:
        session.initialize()
        target = target_windows(session, "deskpilot.exe")[0]
        protected = attach_result(session, target["hwnd"])
        assert protected["ok"] is False and protected["error_code"] == "NOT_WHITELISTED"
        assert "不可加入白名单" in protected["message"]
    finally:
        session.process.kill(); session.process.wait(timeout=3)
        stop_targets(processes)

    processes = build_target(tmp_path)
    session = Stdio(env=policy_env(tmp_path, cap="L0"))
    try:
        session.initialize()
        target = target_windows(session, "wxwork.exe")[0]
        denied = attach_result(session, target["hwnd"])
        assert denied["ok"] is False and denied["error_code"] == "POLICY_VIOLATION"
    finally:
        session.process.kill(); session.process.wait(timeout=3)
        stop_targets(processes)


def test_daemon_shares_binding_and_writes_jsonl_audit(tmp_path):
    processes = build_target(tmp_path)
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        port = sock.getsockname()[1]
    env = dict(os.environ, **policy_env(tmp_path), DESKPILOT_DAEMON_PORT=str(port))
    process = subprocess.Popen([str(EXE), "--daemon"], cwd=EXE.parent, env=env,
                               stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, text=True)
    base = f"http://127.0.0.1:{port}"

    def call(tool, params):
        request = urllib.request.Request(base + "/call", data=json.dumps({"tool": tool, "params": params}).encode(),
                                         headers={"Content-Type": "application/json"}, method="POST")
        with urllib.request.urlopen(request, timeout=5) as response:
            return json.loads(response.read())

    try:
        deadline = time.monotonic() + 5
        while True:
            try:
                with urllib.request.urlopen(base + "/health", timeout=0.2):
                    break
            except OSError:
                if time.monotonic() >= deadline:
                    raise
                time.sleep(0.05)
        windows = call("find_window", {"process": "wxwork.exe"})["data"]["windows"]
        attached = call("attach", {"hwnd": windows[0]["hwnd"]})
        assert attached["ok"] is True, attached
        detached = call("detach", {"token": attached["data"]["token"]})
        assert detached["ok"] is True, detached
        day = datetime.datetime.now().strftime("%Y%m%d")
        log = tmp_path / "audit" / "logs" / f"audit-{day}.jsonl"
        records = [json.loads(line) for line in log.read_text(encoding="utf-8").splitlines()]
        attach = [entry for entry in records if entry.get("tool") == "attach"][-1]
        detach = [entry for entry in records if entry.get("tool") == "detach"][-1]
        for entry in (attach, detach):
            assert entry["decision"] == "放行" and entry["reason_code"] == ""
            assert entry["seq"] > 0 and entry["timestamp"] and entry["duration_ms"] >= 0
            assert set(entry) == {"seq", "timestamp", "tool", "params_digest", "params_full", "level",
                                  "decision", "reason_code", "result", "duration_ms", "before_shot",
                                  "after_shot", "binding_token"}
        assert attach["level"] == "L1" and detach["level"] == "L1"
        expected_digest = hashlib.sha256(attached["data"]["token"].encode()).hexdigest()[:12]
        assert detach["binding_token"] == expected_digest
        assert detach["binding_token"] != attached["data"]["token"]
    finally:
        process.kill(); process.wait(timeout=3)
        stop_targets(processes)
