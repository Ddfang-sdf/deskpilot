"""测试基建：固件窗口替身、假探测、假审批通道、假执行层、测试时钟。

所有替身均实现设计文档定义的公开接口（WindowProbe / ApprovalChannel / Executor），
测试断言只基于被调方法的返回值或持久化数据（审计 JSONL）。
"""

from __future__ import annotations

import json
from pathlib import Path
from typing import Any

import pytest
import yaml


# ---------- ISS-0025 A：真机集成默认跳过/显式开关 ----------

def pytest_addoption(parser):
    parser.addoption("--run-integration", action="store_true", default=False,
                     help="运行真机集成用例（会开启真实应用窗口）")


def pytest_collection_modifyitems(config, items):
    """无 --run-integration 时跳过全部 integration 用例（默认零副作用）。"""
    if config.getoption("--run-integration"):
        return
    skip = pytest.mark.skip(reason="真机集成用例，需 --run-integration")
    for item in items:
        if "integration" in item.keywords:
            item.add_marker(skip)

from deskpilot import models
from deskpilot.approval import ApprovalManager
from deskpilot.audit import AuditLogger
from deskpilot.binding import BindingManager
from deskpilot.enforcement import Enforcement
from deskpilot.errors import ExecutorError
from deskpilot.estop import EstopMonitor
from deskpilot.policy import load_policy
from deskpilot.tools import ToolContext

FIXTURE_HWND = 1001
FIXTURE_RECT = (100, 100, 800, 600)
FIXTURE_HWND_B = 1002
FIXTURE_RECT_B = (100, 100, 900, 700)


class FakeClock:
    def __init__(self, t: float = 1000.0):
        self.t = t

    def __call__(self) -> float:
        return self.t

    def advance(self, seconds: float) -> None:
        self.t += seconds


class FakeProbe:
    """窗口探测替身（实现 binding.WindowProbe 公开接口）。"""

    def __init__(self):
        self.alive = {FIXTURE_HWND: True, FIXTURE_HWND_B: True}
        self.processes = {FIXTURE_HWND: "notepad.exe", FIXTURE_HWND_B: "notepad.exe"}
        self.rects = {FIXTURE_HWND: FIXTURE_RECT, FIXTURE_HWND_B: FIXTURE_RECT_B}
        self.foreground = FIXTURE_HWND          # 默认绑定窗口已在前台
        self.activate_result = True

    def hwnd_alive(self, hwnd: int) -> bool:
        return self.alive.get(hwnd, False)

    def process_of(self, hwnd: int) -> str:
        return self.processes.get(hwnd, "")

    def rect_of(self, hwnd: int):
        return self.rects.get(hwnd, (0, 0, 0, 0))

    def is_foreground(self, hwnd: int) -> bool:
        return hwnd == self.foreground

    def activate(self, hwnd: int) -> bool:
        if not self.activate_result:
            return False
        self.foreground = hwnd
        return True


class FakeApprover:
    """模拟审批通道（实现 approval.ApprovalChannel 公开接口，同步裁决语义）。

    decision 为 "approve" / "deny" / "timeout"；也可赋可调用对象——
    在裁决返回前执行副作用（关窗/触发急停），模拟"延迟批准"场景（ISS-0003）。
    """

    def __init__(self):
        self.decision: Any = "deny"      # 同步裁决结果或可调用对象
        self.requests: list[dict] = []  # 送达通道的审批请求

    def request(self, description: str, fingerprint: str,
                image_path: str | None = None,
                target_rect: tuple | None = None,
                enroll: str | None = None) -> str:
        self.requests.append({"description": description,
                              "fingerprint": fingerprint,
                              "image_path": image_path,
                              "target_rect": target_rect,
                              "enroll": enroll})
        d = self.decision
        return d() if callable(d) else d


class FakeExecutor:
    """假执行层（实现 executor.Executor 公开入口；记录收到的指令）。"""

    def __init__(self):
        self.instructions: list[dict] = []
        self.focus_type: str | None = "Edit"
        self.error: ExecutorError | None = None
        self.result = {"status": "ok", "before_shot": "shots/b.png",
                       "after_shot": "shots/a.png"}
        self.live_windows: list[dict] = []          # find_windows 数据源
        self.approval_shot_path = "shots/approval_fake.png"
        self.approval_shot_rects: list[tuple] = []   # 审批截图收到的窗口矩形
        self.approval_shot_error = False
        self.activate_calls: list[int] = []          # _activate_if_needed 收到的 hwnd

    def execute(self, instruction: dict) -> dict:
        if self.error is not None:
            raise self.error
        self.instructions.append(instruction)
        return dict(self.result)

    def focused_control_type(self) -> str | None:
        return self.focus_type

    def find_windows(self, title=None, process=None, hwnd=None,
                     include_hidden=False) -> list[dict]:
        if hwnd is None:
            return list(self.live_windows)
        return [w for w in self.live_windows if w.get("hwnd") == hwnd]

    def _activate_if_needed(self, hwnd: int) -> bool:
        self.activate_calls.append(hwnd)
        return True

    def capture_approval_shot(self, rect) -> str:
        if self.approval_shot_error:
            raise ExecutorError("INTERNAL_ERROR", "shot fail")
        self.approval_shot_rects.append(tuple(rect))
        return self.approval_shot_path


def make_policy(audit_dir: str = "", **overrides) -> models.Policy:
    """直接装配策略对象（测试布置用；策略加载行为本身由 test_policy 覆盖）。"""
    base = dict(
        whitelist={"notepad.exe": "L2", "explorer.exe": "L1"},
        terminal_apps=frozenset(
            {"cmd.exe", "powershell.exe", "pwsh.exe", "windowsterminal.exe", "wt.exe"}),
        # ISS-0072：撤回集缺省空——既有用例的"素未谋面"语义零变化
        revoked=frozenset(),
        l2_keys=frozenset(
            {"enter", "tab", "backspace", "home", "end", "pageup", "pagedown",
             "up", "down", "left", "right", "ctrl+c", "ctrl+v", "ctrl+x", "ctrl+z",
             "ctrl+y", "ctrl+s", "ctrl+home", "ctrl+end"}
            | {f"f{i}" for i in range(1, 13)}),
        l3_keys=frozenset({"delete", "escape", "alt+f4", "ctrl+w",
                           "ctrl+shift+escape",
                           # ISS-0022 C：浏览器组合全收 L3(与 policy.yml 同步)
                           "ctrl+t", "ctrl+n", "ctrl+l",
                           "ctrl+tab", "ctrl+shift+tab", "ctrl+r"}),
        input_scenario_keys=frozenset({"backspace"}),
        input_control_types=frozenset({"Edit", "Document"}),
        binding_ttl=600.0, approval_ttl=60.0, wait_poll_interval=0.5,
        wait_timeout_max=300.0, input_max_chars=65536,
        # ISS-0120 适配:l0_during_freeze 放行口废止(冻结=全拒),键除名
        corner_hold_ms=1000, freeze_remind_interval=180.0,
        audit_dir=audit_dir,
        logs_max_age_days=90.0, shots_max_age_days=90.0,
        shots_max_bytes=471859200,
    )
    base.update(overrides)
    return models.Policy(**base)


def policy_yaml_dict(audit_dir: str) -> dict:
    """合法策略文件内容（limits/estop/input_* 节缺省，用于验证默认值）。"""
    return {
        "whitelist": [{"process": "notepad.exe"},
                      {"process": "explorer.exe", "max_level": "L1"}],
        "terminal_apps": ["cmd.exe", "powershell.exe", "pwsh.exe",
                          "windowsterminal.exe", "wt.exe"],
        "keys": {
            "l2_allow": (["enter", "tab", "backspace", "home", "end", "pageup",
                          "pagedown", "up", "down", "left", "right"]
                         + [f"f{i}" for i in range(1, 13)]
                         + ["ctrl+c", "ctrl+v", "ctrl+x", "ctrl+z", "ctrl+y",
                            "ctrl+s", "ctrl+home", "ctrl+end"]),
            "l3_controlled": ["delete", "escape", "alt+f4", "ctrl+w",
                              "ctrl+shift+escape"],
        },
        "timeouts": {"binding_ttl": 600, "approval_ttl": 60,
                     "wait_poll_interval": 0.5, "wait_timeout_max": 300},
        "audit_dir": audit_dir,
    }


def read_audit_text(audit_dir: str) -> str:
    """审计 JSONL 原文拼接（子串断言通道;ISS-0113 ①:文件读取单源,
    read_audit 与本通道共用,三处私有副本已收敛）。"""
    log_dir = Path(audit_dir) / "logs"
    if not log_dir.is_dir():
        return ""
    return "".join(p.read_text(encoding="utf-8")
                   for p in sorted(log_dir.glob("*.jsonl")))


def read_audit(audit_dir: str) -> list[dict]:
    """读取审计 JSONL（持久化数据断言通道;文件读取单源=read_audit_text)。"""
    return [json.loads(line)
            for line in read_audit_text(audit_dir).splitlines()
            if line.strip()]


# ---------- fixtures ----------

@pytest.fixture(autouse=True)
def pin_zh_locale(monkeypatch):
    """ISS-0111/2026-09-24 全局化:默认全模块钉 zh-CN 文案环境。

    中文文案钉的语义面=中文路径;CI 跑机 en-US 下文案走英文曾整族
    转红(ISS-0111)。`DESKPILOT_LOCALE` env 覆盖通道每次取词直读
    (i18n._detect_locale),故:①双语面模块(i18n_req07/approval_dialog_
    iss98/freeze_dialog_iss103 等)在测试体内自行 setenv 即自然豁免,
    无需标记;②本钉不影响非文案断言。
    """
    monkeypatch.setenv("DESKPILOT_LOCALE", "zh-CN")


@pytest.fixture
def visible_desktop(tmp_path):
    import time
    import pyautogui
    from .envguard import is_unoccluded_point, pick_unoccluded_desktop_icon
    from deskpilot.executor import Executor

    def wait_for_usable_icon():
        executor = Executor(None, str(tmp_path / "desktop-probe"))
        deadline = time.monotonic() + 8
        while time.monotonic() < deadline:
            items = executor.list_desktop_icons()["items"]
            for icon in items:
                if pick_unoccluded_desktop_icon([icon]) is None:
                    continue
                cell = icon["cell_rect"]
                cx = (cell[0] + cell[2]) // 2
                cy = (cell[1] + cell[3]) // 2
                if is_unoccluded_point(cx, cy):
                    return
            time.sleep(0.1)
        pytest.fail("Win+D 后 8 秒内没有图形区和文字区均未遮挡的桌面图标")

    pyautogui.hotkey("win", "d")
    wait_for_usable_icon()
    yield
    pyautogui.hotkey("win", "d")
    time.sleep(0.3)


@pytest.fixture
def clock() -> FakeClock:
    return FakeClock()


@pytest.fixture
def probe() -> FakeProbe:
    return FakeProbe()


@pytest.fixture
def policy(tmp_path) -> models.Policy:
    return make_policy(audit_dir=str(tmp_path / "audit"))


@pytest.fixture
def bindings(policy, probe, clock) -> BindingManager:
    return BindingManager(probe, policy.binding_ttl, clock)


@pytest.fixture
def approver() -> FakeApprover:
    return FakeApprover()


@pytest.fixture
def approvals(policy, approver, clock) -> ApprovalManager:
    return ApprovalManager(approver, policy.approval_ttl, clock)


@pytest.fixture
def audit_log(tmp_path) -> AuditLogger:
    return AuditLogger(str(tmp_path / "audit"))


@pytest.fixture
def estop(policy, clock, audit_log) -> EstopMonitor:
    return EstopMonitor(policy.corner_hold_ms, clock, audit_log)


@pytest.fixture
def executor() -> FakeExecutor:
    return FakeExecutor()


@pytest.fixture
def enforcement(policy, bindings, approvals, estop, executor, audit_log) -> Enforcement:
    return Enforcement(policy, bindings, approvals, estop, executor, audit_log)


@pytest.fixture
def ctx(policy, enforcement, estop) -> ToolContext:
    # ISS-0120 适配:冻结闸接线(estop 入 ctx)——生产装配同构
    return ToolContext(policy=policy, enforcement=enforcement, estop=estop)


@pytest.fixture
def bound_record(bindings) -> models.BindingRecord:
    """已建立的固件窗口绑定。"""
    return bindings.create(FIXTURE_HWND, "notepad.exe", FIXTURE_RECT)
