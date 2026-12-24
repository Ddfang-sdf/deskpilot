"""REQ-014 共管浏览器 CDP 的隔离真实黑盒。"""

import json
import subprocess
import time

import pytest
import websocket

from .test_req014_rust_r1 import Stdio
from .test_req014_rust_r1_security import policy_env
from .envguard import env_skip

pytestmark = pytest.mark.integration


def navigate(profile, url):
    lines = (profile / "DevToolsActivePort").read_text(encoding="utf-8").splitlines()
    ws = websocket.create_connection(f"ws://127.0.0.1:{lines[0]}{lines[1]}", suppress_origin=True, timeout=5)
    try:
        next_id = 0

        def command(method, params=None, session=None):
            nonlocal next_id
            next_id += 1
            frame = {"id": next_id, "method": method}
            if params is not None:
                frame["params"] = params
            if session:
                frame["sessionId"] = session
            ws.send(json.dumps(frame))
            while True:
                reply = json.loads(ws.recv())
                if reply.get("id") == next_id:
                    return reply["result"]

        targets = command("Target.getTargets")["targetInfos"]
        page = next(target for target in targets if target["type"] == "page")
        session = command("Target.attachToTarget", {"targetId": page["targetId"], "flatten": True})["sessionId"]
        command("Page.navigate", {"url": url}, session)
    finally:
        ws.close()


def cleanup_profile(profile):
    command = (
        "Get-CimInstance Win32_Process | Where-Object "
        f"{{$_.CommandLine -and $_.CommandLine.Contains('{profile}')}} | "
        "ForEach-Object {Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue}"
    )
    subprocess.run(["powershell", "-NoProfile", "-Command", command], capture_output=True, timeout=15)


def test_managed_cdp_snapshot_and_element_rect(tmp_path):
    local = tmp_path / "isolated-localappdata"
    env = dict(policy_env(tmp_path), LOCALAPPDATA=str(local))
    profile = local / "DeskPilot" / "browser-profile"
    session = Stdio(env=env)
    try:
        session.initialize()
        first = session.call(70, "browser_snapshot", {}, timeout=30)
        assert first["ok"] is True, first
        assert first["data"]["source"] == "cdp"
        page = tmp_path / "target.html"
        page.write_text("<html><body><button>REQ014 Rust Button</button></body></html>", encoding="utf-8")
        navigate(profile, page.as_uri())
        time.sleep(0.7)
        snapshot = session.call(71, "browser_snapshot", {}, timeout=10)
        assert snapshot["ok"] is True, snapshot
        target = next(element for element in snapshot["data"]["elements"] if element["name"] == "REQ014 Rust Button")
        assert target["control_type"] == "ButtonControl" and target["interactable"] is True
        same_name = [element for element in snapshot["data"]["elements"] if element["name"] == "REQ014 Rust Button"]
        located = session.call(72, "browser_get_rect", {"name": "REQ014 Rust Button", "index": same_name.index(target)}, timeout=15)
        if not located["ok"] and located["error_code"] == "WINDOW_GONE" and "主窗口未就绪" in located["message"]:
            env_skip("CDP 可用但当前会话没有可测坐标的浏览器主窗口")
        assert located["ok"] is True, located
        left, top, right, bottom = located["data"]["rect"]
        assert right > left and bottom > top
        assert isinstance(located["data"]["occluded"], bool)
        assert "top_element" in located["data"]
        session.close()
    finally:
        if session.process.poll() is None:
            session.process.kill(); session.process.wait(timeout=3)
        cleanup_profile(profile)
