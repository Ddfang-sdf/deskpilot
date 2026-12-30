"""AAW 内置迁移的 DeskPilot 宿主通道与 CDP 写入黑盒。"""
from __future__ import annotations

import json
import subprocess
import threading
import time
import urllib.parse
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

import pytest
import websocket

from .test_req014_rust_r1 import Stdio, EXE
from .test_req014_rust_r1_security import stop_targets
from .test_req015_optimization import env_for, large_app, attach
from .test_req014_rust_r1_browser import navigate

pytestmark = pytest.mark.integration


class HostApprovalHandler(BaseHTTPRequestHandler):
    requests = []
    decision = "approve_once"

    def do_POST(self):
        body = self.rfile.read(int(self.headers.get("Content-Length", "0")))
        type(self).requests.append(json.loads(body))
        response = json.dumps({"decision": type(self).decision}).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(response)))
        self.end_headers()
        self.wfile.write(response)

    def log_message(self, *args):
        pass


def test_host_approval_uses_aaw_session(tmp_path):
    HostApprovalHandler.requests = []
    HostApprovalHandler.decision = "deny"
    server = ThreadingHTTPServer(("127.0.0.1", 0), HostApprovalHandler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    process = large_app(tmp_path)
    env = env_for(tmp_path, {
        "DESKPILOT_AAW_APPROVAL_URL": f"http://127.0.0.1:{server.server_port}/approval",
        "DESKPILOT_AAW_APPROVAL_TOKEN": "synthetic-host-token",
    })
    policy = tmp_path / "policy.yml"
    policy.write_text(policy.read_text(encoding="utf-8").replace("  - { process: req015-large-uia.exe, max_level: L2 }\n", ""), encoding="utf-8")
    session = Stdio(env=env)
    try:
        session.initialize()
        _, token = attach(session, "REQ015 Large UIA", session_id="session-a")
        result = session.call(10, "click_element", {"token": token, "name": "Item 299", "_aaw_session_id": "session-a"})
        assert result["ok"] is True, result
        assert HostApprovalHandler.requests == []
        _, second_token = attach(session, "REQ015 Large UIA", session_id="session-b")
        assert second_token != token
        first = session.call(12, "key", {"token": token, "key": "alt+f4", "_aaw_session_id": "session-a"})
        second = session.call(13, "key", {"token": second_token, "key": "alt+f4", "_aaw_session_id": "session-b"})
        assert first["error_code"] == second["error_code"] == "APPROVAL_DENIED"
        assert [request["session_id"] for request in HostApprovalHandler.requests] == ["session-a", "session-b"]
        records = []
        for log in (tmp_path / "audit" / "logs").glob("*.jsonl"):
            records.extend(json.loads(line) for line in log.read_text(encoding="utf-8").splitlines())
        attach_sessions = [record.get("aaw_session_id") for record in records if record.get("tool") == "attach"]
        assert attach_sessions == ["session-a", "session-b"]
        session.send({"jsonrpc": "2.0", "id": 11, "method": "host/pause"})
        assert session.response(11)["result"]["status"] == "ok"
        session.send({"jsonrpc": "2.0", "id": 12, "method": "host/resume"})
        assert session.response(12)["result"]["status"] == "ok"
    finally:
        session.process.kill(); session.process.wait(timeout=3)
        stop_targets([process])
        server.shutdown(); server.server_close()


def test_host_configuration_fails_closed(tmp_path):
    cases = [
        ({"DESKPILOT_AAW_APPROVAL_URL": "http://127.0.0.1:9/approval"}, "必须同时配置"),
        ({"DESKPILOT_AAW_APPROVAL_TOKEN": "synthetic-token"}, "必须同时配置"),
        ({"DESKPILOT_AAW_APPROVAL_URL": "http://192.0.2.1:80/approval", "DESKPILOT_AAW_APPROVAL_TOKEN": "synthetic-token"}, "回环地址"),
    ]
    for overrides, message in cases:
        environment = env_for(tmp_path, overrides)
        result = subprocess.run(
            [str(EXE)], cwd=EXE.parent, env=environment,
            stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
            text=True, encoding="utf-8", timeout=5,
        )
        assert result.returncode != 0
        assert message in result.stderr


def test_host_uia_extended_patterns_and_no_physical_fallback(tmp_path):
    HostApprovalHandler.decision = "approve_once"
    server = ThreadingHTTPServer(("127.0.0.1", 0), HostApprovalHandler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    fixture = Path(__file__).resolve().parents[1] / "tests" / "fixtures" / "uia-patterns.ps1"
    process = subprocess.Popen(["powershell.exe", "-STA", "-NoProfile", "-File", str(fixture)])
    env = env_for(tmp_path, {
        "DESKPILOT_AAW_APPROVAL_URL": f"http://127.0.0.1:{server.server_port}/approval",
        "DESKPILOT_AAW_APPROVAL_TOKEN": "synthetic-host-token",
    })
    session = Stdio(env=env)
    try:
        session.initialize()
        attached = {}
        deadline = time.monotonic() + 20
        while time.monotonic() < deadline:
            attached = session.call(90, "attach", {"title": "DeskPilot UIA Patterns", "_aaw_session_id": "patterns"})
            if attached["ok"]:
                break
            time.sleep(0.25)
        assert attached["ok"], attached
        token = attached["data"]["token"]

        toggled = session.call(91, "click_element", {"token": token, "name": "Toggle Target", "control_type": "CheckBoxControl", "_aaw_session_id": "patterns"})
        assert toggled["ok"] is True, toggled
        assert toggled["data"]["confirmation"]["source"] == "TogglePattern"
        assert toggled["data"]["toggle_state"] == 1
        expanded = session.call(92, "click_element", {"token": token, "name": "Expand Target", "control_type": "TreeItemControl", "_aaw_session_id": "patterns"})
        assert expanded["ok"] is True, expanded
        assert expanded["data"]["confirmation"]["source"] == "ExpandCollapsePattern"
        assert expanded["data"]["expand_collapse_state"] == 1
        ranged = session.call(93, "type_element", {"token": token, "name": "Range Target", "control_type": "SliderControl", "text": "37", "_aaw_session_id": "patterns"})
        assert ranged["ok"] is True, ranged
        assert ranged["data"]["value"] == 37
        assert ranged["data"]["confirmation"]["source"] == "RangeValuePattern"
        scrolled = session.call(94, "scroll", {"token": token, "name": "Scroll Target", "direction": "down", "amount": 2, "_aaw_session_id": "patterns"})
        assert scrolled["ok"] is True, scrolled
        assert scrolled["data"]["confirmation"]["source"] == "ScrollPattern"
        assert scrolled["data"]["after_percent"] > scrolled["data"]["before_percent"]

        before = session.call(95, "get_cursor")["data"]
        rejected = session.call(96, "click_element", {"token": token, "name": "Plain Text", "_aaw_session_id": "patterns"})
        after = session.call(97, "get_cursor")["data"]
        assert rejected["error_code"] == "TAKEOVER_REQUIRED", rejected
        assert [after["x"], after["y"]] == [before["x"], before["y"]]
    finally:
        session.process.kill(); session.process.wait(timeout=3)
        process.kill(); process.wait(timeout=3)
        server.shutdown(); server.server_close()


def cdp_connect(profile):
    port, path = (profile / "DevToolsActivePort").read_text().splitlines()[:2]
    ws = websocket.create_connection(f"ws://127.0.0.1:{port}{path}", suppress_origin=True)
    state = {"id": 0}

    def command(method, params=None, session=None):
        state["id"] += 1
        message = {"id": state["id"], "method": method}
        if params is not None:
            message["params"] = params
        if session:
            message["sessionId"] = session
        ws.send(json.dumps(message))
        while True:
            response = json.loads(ws.recv())
            if response.get("id") == state["id"]:
                return response["result"]

    return ws, command


def test_browser_click_and_type_respect_target_frame(tmp_path):
    local = tmp_path / "local"
    env = env_for(tmp_path, {"LOCALAPPDATA": str(local)})
    session = Stdio(env=env)
    profile = local / "DeskPilot/browser-profile"
    client = None
    try:
        session.initialize()
        assert session.call(20, "browser_snapshot", timeout=30)["ok"] is True
        frame_url = "data:text/html," + urllib.parse.quote("<button id='frame-target' onclick=\"document.getElementById('frame-count').textContent='1'\">Frame</button><span id='frame-count'>0</span>")
        html = "<!doctype html><title>AAW</title><button id='main-target' onclick=\"document.getElementById('main-count').textContent='1'\">Hit main</button><span id='main-count'>0</span><input id='main-input' /><iframe src='" + frame_url + "'></iframe>"
        page_url = "data:text/html;charset=utf-8," + urllib.parse.quote(html)
        navigate(profile, page_url)
        client, command = cdp_connect(profile)
        page = next(target for target in command("Target.getTargets")["targetInfos"] if target["type"] == "page")
        target_id = page["targetId"]
        cdp_session = command("Target.attachToTarget", {"targetId": target_id, "flatten": True})["sessionId"]
        second_id = command("Target.createTarget", {"url": page_url, "background": True})["targetId"]
        time.sleep(0.8)
        observed = session.call(24, "browser_snapshot", {"target_id": second_id})
        assert observed["data"]["target_id"] == second_id
        assert {target["target_id"] for target in observed["data"]["targets"]} >= {target_id, second_id}
        assert observed["data"]["frames"][0]["frame_id"]
        clicked = session.call(21, "browser_click", {"name": "Hit main", "target_id": second_id})
        assert clicked["ok"] is True, clicked
        main_count = command("Runtime.evaluate", {"expression": "document.getElementById('main-count').textContent", "returnByValue": True}, cdp_session)["result"]["value"]
        second_session = command("Target.attachToTarget", {"targetId": second_id, "flatten": True})["sessionId"]
        second_count = command("Runtime.evaluate", {"expression": "document.getElementById('main-count').textContent", "returnByValue": True}, second_session)["result"]["value"]
        assert main_count == "0" and second_count == "1"
        typed = session.call(22, "browser_type", {"name": "", "text": "中文CDP", "control_type": "EditControl", "target_id": second_id})
        assert typed["ok"] is True, typed
        value = command("Runtime.evaluate", {"expression": "document.getElementById('main-input').value", "returnByValue": True}, second_session)["result"]["value"]
        assert value == "中文CDP"
        tree = command("Page.getFrameTree", {}, second_session)["frameTree"]
        frame_id = tree["childFrames"][0]["frame"]["id"]
        frame_clicked = session.call(23, "browser_click", {"name": "Frame", "index": 0, "target_id": second_id, "frame_id": frame_id})
        assert frame_clicked["ok"] is True, frame_clicked
        world_id = command("Page.createIsolatedWorld", {"frameId": frame_id, "worldName": "validation"}, second_session)["executionContextId"]
        frame_count = command("Runtime.evaluate", {"expression": "document.getElementById('frame-count').textContent", "returnByValue": True, "contextId": world_id}, second_session)["result"]["value"]
        assert frame_count == "1"
    finally:
        if client:
            client.close()
        session.process.kill(); session.process.wait(timeout=3)
