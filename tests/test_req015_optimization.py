"""REQ-015 优化项的外部黑盒与真实系统验收；不导入 Rust 业务实现。"""
from __future__ import annotations

import base64
import hashlib
import json
import os
import socket
import subprocess
import time
import urllib.parse
from pathlib import Path

import pytest
import uiautomation as uia
import websocket

from .test_req014_rust_r1 import Stdio
from .test_req014_rust_r1_security import stop_targets
from .test_req014_rust_r1_writes import dlg_text
from .envguard import env_skip

ROOT = Path(__file__).resolve().parents[1]
pytestmark = pytest.mark.integration


def env_for(tmp_path, extra=None):
    root_policy = (ROOT / "policy.yml").read_text(encoding="utf-8")
    marker = "  - { process: msedge.exe, max_level: L2 }"
    root_policy = root_policy.replace(marker, marker + "\n  - { process: req015-large-uia.exe, max_level: L2 }\n  - { process: uia-window.exe, max_level: L2 }")
    policy = tmp_path / "policy.yml"
    policy.write_text(root_policy, encoding="utf-8")
    env = {
        "DESKPILOT_POLICY_PATH": str(policy),
        "DESKPILOT_LOCAL_POLICY_PATH": str(tmp_path / "policy.local.yml"),
        "DESKPILOT_AUDIT_DIR": str(tmp_path / "audit"),
    }
    env.update(extra or {})
    return env


def large_app(tmp_path):
    manifest = ROOT / "tests/fixtures/large-uia-window/Cargo.toml"
    subprocess.run(["cargo", "build", "--release", "--manifest-path", str(manifest)], check=True,
                   capture_output=True, env=dict(os.environ, CARGO_TARGET_DIR=str(tmp_path / "target")), timeout=180)
    exe = tmp_path / "req015-large-uia.exe"
    exe.write_bytes((tmp_path / "target/release/large-uia-window.exe").read_bytes())
    return subprocess.Popen([str(exe)], creationflags=subprocess.CREATE_NO_WINDOW)


def attach(session, title, session_id=None):
    for _ in range(50):
        found = session.call(10, "find_window", {"title": title})
        if found["data"]["windows"]:
            window = found["data"]["windows"][0]
            arguments = {"hwnd": window["hwnd"]}
            if session_id is not None:
                arguments["_aaw_session_id"] = session_id
            attached = session.call(11, "attach", arguments)
            assert attached["ok"] is True, attached
            return window, attached["data"]["token"]
        time.sleep(0.1)
    raise AssertionError(f"合成窗口未就绪: {title}")


def test_type_text_first_readback_and_confirmation(tmp_path):
    process = large_app(tmp_path)
    session = Stdio(env=env_for(tmp_path))
    try:
        session.initialize()
        _, token = attach(session, "REQ015 Large UIA")
        started = time.perf_counter()
        result = session.call(12, "type_text", {"token": token, "text": "中A"}, timeout=5)
        elapsed = (time.perf_counter() - started) * 1000
        assert result["ok"] is True, result
        assert result["data"]["confirmation"]["status"] == "confirmed"
        assert elapsed < 250, f"首次读回仍为固定等待: {elapsed:.1f} ms"
    finally:
        session.process.kill(); session.process.wait(timeout=3)
        stop_targets([process])


def test_screenshot_unchanged_and_changed(tmp_path):
    process = large_app(tmp_path)
    session = Stdio(env=env_for(tmp_path))
    try:
        session.initialize()
        _, token = attach(session, "REQ015 Large UIA")
        activated = session.call(131, "activate_window", {"token": token})
        assert activated["ok"] is True, activated
        focused = session.call(132, "key", {"token": token, "key": "tab"})
        assert focused["ok"] is True, focused
        time.sleep(0.5)
        first = session.call(13, "screenshot", {"scope": "region", "rect": [100, 80, 800, 640]})
        assert first["ok"] is True
        second = session.call(14, "screenshot", {"scope": "region", "rect": [100, 80, 800, 640], "since_observation_id": first["data"]["observation_id"]})
        assert second["data"]["status"] == "unchanged"
        assert second["data"].get("path") is None
        clicked = session.call(15, "click_element", {"token": token, "name": "Item 299"})
        assert clicked["ok"] is True
        third = None
        for _ in range(20):
            third = session.call(16, "screenshot", {"scope": "region", "rect": [100, 80, 800, 640], "since_observation_id": first["data"]["observation_id"]})
            if third["data"]["status"] == "full":
                break
            time.sleep(0.05)
        assert third["data"]["status"] == "full"
    finally:
        session.process.kill(); session.process.wait(timeout=3)
        stop_targets([process])


def test_uia_second_click_uses_strong_identity_cache(tmp_path):
    process = large_app(tmp_path)
    session = Stdio(env=env_for(tmp_path))
    try:
        session.initialize()
        _, token = attach(session, "REQ015 Large UIA")
        first = session.call(17, "click_element", {"token": token, "name": "Item 299"})
        assert first["ok"] is True
        started = time.perf_counter()
        second = session.call(18, "click_element", {"token": token, "name": "Item 299"})
        elapsed = (time.perf_counter() - started) * 1000
        assert second["ok"] is True
        assert elapsed < 100, f"第二次仍重复全树: {elapsed:.1f} ms"
        assert dlg_text((session.call(19, "find_window", {"title": "REQ015 Large UIA"})["data"]["windows"][0]["hwnd"]), 9000) == "clicks=2"
    finally:
        session.process.kill(); session.process.wait(timeout=3)
        stop_targets([process])


def test_bounded_queue_backpressure(tmp_path):
    session = Stdio(env=env_for(tmp_path))
    responses = []
    try:
        session.initialize()
        for index in range(40):
            session.send({"jsonrpc": "2.0", "id": 100 + index, "method": "tools/call", "params": {"name": "wait_for_window", "arguments": {"target": f"req015-no-such-{index}", "timeout": 10}}})
        for index in range(40):
            session.send({"jsonrpc": "2.0", "method": "notifications/cancelled", "params": {"requestId": 100 + index}})
        for index in range(40):
            response = session.response(100 + index, timeout=15)
            responses.append(response)
        assert any("BACKPRESSURE" in json.dumps(response) for response in responses), "当前无界队列仍接受全部请求"
    finally:
        session.process.kill(); session.process.wait(timeout=3)


def test_cold_initialize_uses_native_task_query(tmp_path):
    durations = []
    for _ in range(6):
        session = Stdio(env=env_for(tmp_path))
        started = time.perf_counter()
        session.initialize()
        durations.append((time.perf_counter() - started) * 1000)
        session.close()
    durations.sort()
    assert durations[len(durations) // 2] < 50, f"冷启动仍受外部任务查询影响: {durations}"


def owned_records(tmp_path):
    script = "$p=$env:REQ015_PROFILE; Get-CimInstance Win32_Process | Where-Object { ($_.Name -eq 'msedge.exe' -or $_.Name -eq 'chrome.exe') -and $_.CommandLine -and $_.CommandLine.IndexOf($p, [StringComparison]::OrdinalIgnoreCase) -ge 0 } | Select-Object ProcessId,ParentProcessId,CommandLine | ConvertTo-Json -Depth 3"
    output = subprocess.check_output(["powershell.exe", "-NoProfile", "-Command", script], text=True, env=dict(os.environ, REQ015_PROFILE=str(tmp_path / "local/DeskPilot/browser-profile")))
    records = json.loads(output) if output.strip() else []
    return [records] if isinstance(records, dict) else records


def assert_owned_cleanup(tmp_path):
    deadline = time.monotonic() + 10
    records = owned_records(tmp_path)
    while records and time.monotonic() < deadline:
        time.sleep(0.1)
        records = owned_records(tmp_path)
    for record in records:
        if "--type=" not in record["CommandLine"]:
            subprocess.run(["taskkill", "/PID", str(record["ProcessId"]), "/T", "/F"], capture_output=True)
    assert not records, f"隔离浏览器未回收: {len(records)}"


def test_cdp_cold_start_and_owned_cleanup(tmp_path):
    session = Stdio(env=env_for(tmp_path, {"LOCALAPPDATA": str(tmp_path / "local")}))
    try:
        session.initialize()
        result = session.call(20, "browser_snapshot", timeout=30)
        assert result["ok"] is True, result
    finally:
        session.process.kill(); session.process.wait(timeout=3)
        assert_owned_cleanup(tmp_path)


def fake_cdp_server(port):
    server = socket.socket()
    server.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    server.bind(("127.0.0.1", port))
    server.listen(1)
    def run():
        for _ in range(2):
            connection, _ = server.accept()
            data = b""
            while b"\r\n\r\n" not in data:
                chunk = connection.recv(4096)
                if not chunk:
                    break
                data += chunk
            if not data:
                connection.close()
                continue
            key = next(line.split(b":", 1)[1].strip() for line in data.split(b"\r\n") if line.lower().startswith(b"sec-websocket-key:"))
            accept = base64.b64encode(hashlib.sha1(key + b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11").digest()).decode()
            connection.sendall(("HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: " + accept + "\r\n\r\n").encode())
            time.sleep(10)
            connection.close()
        server.close()
    import threading
    threading.Thread(target=run, daemon=True).start()


def test_cdp_read_cancellation(tmp_path):
    owner = Stdio(env=env_for(tmp_path, {"LOCALAPPDATA": str(tmp_path / "local")}))
    client = None
    try:
        owner.initialize()
        warm = owner.call(21, "browser_snapshot", timeout=30)
        assert warm["ok"] is True, warm
        fake_port = 49322
        fake_cdp_server(fake_port)
        (tmp_path / "local/DeskPilot/browser-profile/DevToolsActivePort").write_text(f"{fake_port}\n/devtools/browser/fake")
        client = Stdio(env=env_for(tmp_path, {"LOCALAPPDATA": str(tmp_path / "local")}))
        client.initialize()
        client.send({"jsonrpc": "2.0", "id": 22, "method": "tools/call", "params": {"name": "browser_snapshot", "arguments": {}}})
        time.sleep(0.1)
        started = time.perf_counter()
        client.send({"jsonrpc": "2.0", "method": "notifications/cancelled", "params": {"requestId": 22}})
        response = client.response(22, timeout=10)
        elapsed = (time.perf_counter() - started) * 1000
        assert elapsed < 500, f"CDP 取消未生效: {elapsed:.1f} ms, {response}"
        assert response["error"]["code"] == -32800
    finally:
        if client:
            client.process.kill(); client.process.wait(timeout=3)
        owner.process.kill(); owner.process.wait(timeout=3)
        assert_owned_cleanup(tmp_path)


def test_cdp_partial_rect_complex_page(tmp_path):
    session = Stdio(env=env_for(tmp_path, {"LOCALAPPDATA": str(tmp_path / "local")}))
    client = None
    try:
        session.initialize()
        warm = session.call(26, "browser_snapshot", timeout=30)
        assert warm["ok"] is True, warm
        port_file = tmp_path / "local/DeskPilot/browser-profile/DevToolsActivePort"
        port, path = port_file.read_text().splitlines()[:2]
        client = websocket.create_connection(f"ws://127.0.0.1:{port}{path}", suppress_origin=True)
        sequence = 0

        def command(method, params=None, cdp_session=None):
            nonlocal sequence
            sequence += 1
            message = {"id": sequence, "method": method}
            if params is not None:
                message["params"] = params
            if cdp_session:
                message["sessionId"] = cdp_session
            client.send(json.dumps(message))
            while True:
                response = json.loads(client.recv())
                if response.get("id") == sequence:
                    return response["result"]

        page = next(target for target in command("Target.getTargets")["targetInfos"] if target["type"] == "page")
        cdp_session = command("Target.attachToTarget", {"targetId": page["targetId"], "flatten": True})["sessionId"]
        html = '<!doctype html><title>Complex</title><button id="main-target">Hit main</button>' + "".join(f"<button>Button {index}</button>" for index in range(1000))
        command("Page.navigate", {"url": "data:text/html;charset=utf-8," + urllib.parse.quote(html)}, cdp_session)
        time.sleep(0.5)
        durations = []
        for _ in range(10):
            started = time.perf_counter()
            result = session.call(27, "browser_get_rect", {"name": "Hit main", "control_type": "ButtonControl"}, timeout=15)
            if not result["ok"] and result["error_code"] == "WINDOW_GONE" and "主窗口未就绪" in result["message"]:
                env_skip("CDP 可用但当前会话没有可测坐标的浏览器主窗口")
            durations.append((time.perf_counter() - started) * 1000)
            assert result["ok"] is True, result
            assert result["data"]["element"]["observation_scope"] == "cdp-partial-axtree"
            left, top, right, bottom = result["data"]["rect"]
            assert left >= 0 and top >= 0 and right > left and bottom > top
        durations.sort()
        assert durations[-1] < 50, f"局部 CDP 定位退化为全树: {durations}"
    finally:
        if client:
            client.close()
        session.process.kill(); session.process.wait(timeout=3)
        assert_owned_cleanup(tmp_path)


def test_audit_redacts_secrets_and_token(tmp_path):
    process = large_app(tmp_path)
    session = Stdio(env=env_for(tmp_path))
    secret = "REQ015-PASSWORD-7f3c9a"
    try:
        session.initialize()
        _, token = attach(session, "REQ015 Large UIA")
        assert session.call(23, "type_text", {"token": token, "text": secret})["ok"] is True
        log = "\n".join(path.read_text(encoding="utf-8") for path in (tmp_path / "audit/logs").glob("*.jsonl"))
        assert secret not in log, "审计仍含秘密正文"
        assert token not in log, "审计仍含原始绑定令牌"
    finally:
        session.process.kill(); session.process.wait(timeout=3)
        stop_targets([process])


def test_repeat_guard_opt_in(tmp_path):
    process = large_app(tmp_path)
    extra = env_for(tmp_path)
    policy = tmp_path / "policy.yml"
    policy.write_text(policy.read_text(encoding="utf-8") + "\nprogress_guard_enabled: true\n", encoding="utf-8")
    session = Stdio(env=extra)
    try:
        session.initialize()
        _, token = attach(session, "REQ015 Large UIA")
        result = None
        for _ in range(4):
            result = session.call(24, "click_element", {"token": token, "name": "Item 299"})
        assert result["ok"] is False and result["error_code"] == "REPEAT_ACTION_BLOCKED", result
        assert dlg_text((session.call(25, "find_window", {"title": "REQ015 Large UIA"})["data"]["windows"][0]["hwnd"]), 9000) == "clicks=3"
    finally:
        session.process.kill(); session.process.wait(timeout=3)
        stop_targets([process])
