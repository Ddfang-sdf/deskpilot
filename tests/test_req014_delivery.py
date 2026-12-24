"""REQ-014 候选交付件黑盒测试。

执行前设置 DESKPILOT_REQ014_CANDIDATE_ZIP 为包含 deskpilot.exe/policy.yml 的
候选 ZIP。未提供时属于未执行，不代表通过；Python 基线候选与后续 Rust 候选分别留证。
"""

from __future__ import annotations

import hashlib
import json
import os
import socket
import subprocess
import threading
import zipfile
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[1]
INSTALLER = ROOT / "scripts" / "install.ps1"
CANDIDATE = os.environ.get("DESKPILOT_REQ014_CANDIDATE_ZIP", "")
OLD_ZIP = os.environ.get("DESKPILOT_REQ014_OLD_ZIP", str(ROOT / "release" / "deskpilot-v0.2.0-windows-x64.zip"))

pytestmark = [
    pytest.mark.integration,
    pytest.mark.skipif(not CANDIDATE or not Path(CANDIDATE).is_file(), reason="未提供候选 ZIP，交付测试未执行"),
]


def _install(zip_path: str, install_dir: Path, daemon=False):
    command = ["powershell", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File", str(INSTALLER), "-LocalZip", zip_path, "-InstallDir", str(install_dir), "-Client", "none"]
    if daemon:
        command.append("-WithDaemon")
    return subprocess.run(command, capture_output=True, text=True, encoding="utf-8", errors="replace", timeout=120)


def _sha256(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def test_zip_layout_and_clean_stdio_initialize(tmp_path):
    with zipfile.ZipFile(CANDIDATE) as archive:
        assert {"deskpilot.exe", "policy.yml"}.issubset(set(archive.namelist()))
        archive.extractall(tmp_path / "candidate")
    exe = tmp_path / "candidate" / "deskpilot.exe"
    process = subprocess.Popen([str(exe)], cwd=exe.parent, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, encoding="utf-8")
    try:
        request = {"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": {"name": "req014-delivery", "version": "1"}}}
        process.stdin.write(json.dumps(request) + "\n")
        process.stdin.flush()
        response = json.loads(process.stdout.readline())
        assert response["result"]["serverInfo"]["name"] == "deskpilot"
        assert response["result"]["protocolVersion"] == "2025-11-25"
        assert Path(process.args[0]).name.lower() == "deskpilot.exe"
    finally:
        process.kill()
        process.wait(timeout=5)


def test_failed_upgrade_rolls_back_and_preserves_user_data(tmp_path):
    if not Path(OLD_ZIP).is_file():
        pytest.skip("缺少旧版 ZIP，回滚对照未执行")
    install_dir = tmp_path / "install"
    old_install = _install(OLD_ZIP, install_dir)
    assert old_install.returncode == 0, old_install.stdout + old_install.stderr
    exe = install_dir / "deskpilot.exe"
    old_hash = _sha256(exe)
    local = install_dir / "policy.local.yml"
    audit = install_dir / "audit" / "logs" / "history.jsonl"
    profile = install_dir / "browser-profile" / "marker.txt"
    local.write_text("whitelist:\n  - {process: custom.exe, max_level: L2}\n", encoding="utf-8")
    audit.parent.mkdir(parents=True)
    audit.write_text('{"event":"synthetic"}\n', encoding="utf-8")
    profile.parent.mkdir(parents=True)
    profile.write_text("keep", encoding="utf-8")
    with zipfile.ZipFile(CANDIDATE) as candidate:
        candidate.extract("deskpilot.exe", tmp_path / "new")
    assert _sha256(tmp_path / "new" / "deskpilot.exe") != old_hash, "新旧 exe 相同，回滚测试无鉴别力"

    blocker = socket.socket()
    blocker.bind(("127.0.0.1", 0))
    blocker.listen(1)
    port = blocker.getsockname()[1]
    previous_port = os.environ.get("DESKPILOT_DAEMON_PORT")
    os.environ["DESKPILOT_DAEMON_PORT"] = str(port)
    try:
        failed = _install(CANDIDATE, install_dir, daemon=True)
        assert failed.returncode != 0, "占住独立测试端口后升级应失败"
    finally:
        blocker.close()
        if previous_port is None:
            os.environ.pop("DESKPILOT_DAEMON_PORT", None)
        else:
            os.environ["DESKPILOT_DAEMON_PORT"] = previous_port
    assert _sha256(exe) == old_hash, "升级失败后必须恢复旧 exe"
    assert local.read_text(encoding="utf-8").find("custom.exe") >= 0
    assert audit.read_text(encoding="utf-8") == '{"event":"synthetic"}\n'
    assert profile.read_text(encoding="utf-8") == "keep"


def test_foreign_health_response_does_not_validate_installed_daemon(tmp_path):
    class HealthHandler(BaseHTTPRequestHandler):
        def do_GET(self):
            body = b'{"status":"ok","dpi_mode":"pmv2"}'
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def log_message(self, *args):
            pass

    server = ThreadingHTTPServer(("127.0.0.1", 0), HealthHandler)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    previous_port = os.environ.get("DESKPILOT_DAEMON_PORT")
    os.environ["DESKPILOT_DAEMON_PORT"] = str(server.server_port)
    try:
        result = _install(CANDIDATE, tmp_path / "install", daemon=True)
        assert result.returncode != 0, "其他进程的健康响应不能冒充目标 daemon"
        assert not (tmp_path / "install" / "deskpilot.exe").exists()
    finally:
        server.shutdown(); server.server_close(); thread.join(timeout=2)
        if previous_port is None:
            os.environ.pop("DESKPILOT_DAEMON_PORT", None)
        else:
            os.environ["DESKPILOT_DAEMON_PORT"] = previous_port


def test_uninstall_public_entry_and_process_cleanup_contract(tmp_path):
    text = INSTALLER.read_text(encoding="utf-8")
    assert "Uninstall" in text, "安装器缺少与卸载验收对应的公开入口"
    install_dir = tmp_path / "install"
    installed = _install(CANDIDATE, install_dir)
    assert installed.returncode == 0, installed.stdout + installed.stderr
    exe = install_dir / "deskpilot.exe"
    local = install_dir / "policy.local.yml"
    profile = install_dir / "browser-profile" / "marker.txt"
    local.write_text("whitelist:\n", encoding="utf-8")
    profile.parent.mkdir(parents=True)
    profile.write_text("keep", encoding="utf-8")
    removed = subprocess.run(["powershell", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File", str(INSTALLER), "-Uninstall", "-InstallDir", str(install_dir)], capture_output=True, text=True, encoding="utf-8", errors="replace", timeout=30)
    assert removed.returncode == 0, removed.stdout + removed.stderr
    assert not exe.exists()
    assert local.is_file() and profile.read_text(encoding="utf-8") == "keep"
