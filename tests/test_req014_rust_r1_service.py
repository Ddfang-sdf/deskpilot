"""REQ-014 daemon 生命周期与管理端点黑盒。"""

import json
import os
import socket
import subprocess
import time
import urllib.request

import pytest
import yaml

from .test_req014_rust_r1 import EXE
from .test_req014_rust_r1_security import build_target, policy_env, stop_targets

pytestmark = pytest.mark.integration


def port():
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


def daemon(tmp_path, idle):
    env = dict(os.environ, **policy_env(tmp_path), DESKPILOT_DAEMON_PORT=str(port()))
    policy = tmp_path / "policy.yml"
    policy.write_text(policy.read_text(encoding="utf-8").replace("wait_timeout_max: 300", f"wait_timeout_max: 300\n  idle_timeout_minutes: {idle}"), encoding="utf-8")
    process = subprocess.Popen([str(EXE), "--daemon"], env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    base = f"http://127.0.0.1:{env['DESKPILOT_DAEMON_PORT']}"
    for _ in range(100):
        try:
            with urllib.request.urlopen(base + "/health", timeout=0.2):
                return process, base
        except OSError:
            time.sleep(0.05)
    raise AssertionError("daemon 未就绪")


def call(base, tool, params):
    request = urllib.request.Request(base + "/call", data=json.dumps({"tool": tool, "params": params}).encode(),
                                     headers={"Content-Type": "application/json"}, method="POST")
    with urllib.request.urlopen(request, timeout=10) as response:
        return json.loads(response.read())


def test_idle_timeout_and_binding_exemption(tmp_path):
    processes = build_target(tmp_path)
    process, base = daemon(tmp_path, 0.02)
    try:
        time.sleep(0.5)
        windows = call(base, "find_window", {"process": "wxwork.exe"})["data"]["windows"]
        attached = call(base, "attach", {"hwnd": windows[0]["hwnd"]})
        token = attached["data"]["token"]
        time.sleep(1.5)
        assert process.poll() is None
        assert call(base, "detach", {"token": token})["ok"] is True
        process.wait(timeout=5)
        assert process.returncode == 0
    finally:
        if process.poll() is None:
            process.kill(); process.wait(timeout=3)
        stop_targets(processes)


def test_whitelist_http_remove_writes_tombstone(tmp_path):
    process, base = daemon(tmp_path, 0)
    try:
        request = urllib.request.Request(base + "/whitelist/remove", data=b'{"process":"wxwork.exe"}',
                                         headers={"Content-Type": "application/json"}, method="POST")
        with urllib.request.urlopen(request, timeout=5) as response:
            body = json.loads(response.read())
        assert body["ok"] is True and body["removed"] is True
        with urllib.request.urlopen(base + "/whitelist", timeout=5) as response:
            snapshot = json.loads(response.read())
        assert "wxwork.exe" in snapshot["revoked"]
        local = yaml.safe_load((tmp_path / "policy.local.yml").read_text(encoding="utf-8"))
        assert local["whitelist"] == [{"process": "wxwork.exe", "max_level": None}]
    finally:
        process.kill(); process.wait(timeout=3)
