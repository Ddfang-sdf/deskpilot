"""REQ-014 白名单撤回的人类确认与墓碑黑盒。"""

import json

import pytest
import yaml

from .test_req014_rust_r1 import Stdio
from .test_req014_rust_r1_approval import click_button, wait_dialog
from .test_req014_rust_r1_security import policy_env
from .test_req014_rust_r1_uia import finish, ready_session

pytestmark = pytest.mark.integration


def test_human_revoke_writes_tombstone_and_blocks_reattach(tmp_path):
    processes, session, window = ready_session(tmp_path)
    try:
        session.send({"jsonrpc": "2.0", "id": 60, "method": "tools/call", "params": {
            "name": "request_remove_from_whitelist", "arguments": {"process": "wxwork.exe"},
        }})
        click_button(wait_dialog("DeskPilot 白名单撤回"), "移出")
        frame = session.response(60)
        result = json.loads(frame["result"]["content"][0]["text"])
        assert result["ok"] is True and result["data"]["removed"] is True, result
        local = yaml.safe_load((tmp_path / "policy.local.yml").read_text(encoding="utf-8"))
        assert local["whitelist"] == [{"process": "wxwork.exe", "max_level": None}]
        blocked = session.call(61, "attach", {"hwnd": window["hwnd"]})
        assert blocked["ok"] is False and blocked["error_code"] == "REVOKED_BY_HUMAN"
    finally:
        finish(processes, session)


def test_unknown_process_revoke_is_noop_without_dialog(tmp_path):
    session = Stdio(env=policy_env(tmp_path))
    try:
        session.initialize()
        result = session.call(62, "request_remove_from_whitelist", {"process": "unknown.exe"})
        assert result["ok"] is True and result["data"]["removed"] is False
        assert not (tmp_path / "policy.local.yml").exists()
    finally:
        session.process.kill(); session.process.wait(timeout=3)
