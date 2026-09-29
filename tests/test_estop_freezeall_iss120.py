"""ISS-0120 冻结语义升级「全拒」(含 L0)+ ISS-0119 收口测试(TC-120-01~06)。

背景:sdfang 2026-09-29 裁定——冻结=拒绝**所有** MCP 操作(L0/L1/L2/L3
全等级,统一 EMERGENCY_STOP),`l0_during_freeze` 放行口废止;冻结标志
纯内存态,estop-state.json 文件通道彻底废除(文件=AI 可读写的旁路面,
重启即解冻为裁定接受的已知代价)。ISS-0119(冻结期 move 走 `_L0_L1_DIRECT`
直调裸奔)随本单一处收口。

层级:TC-120-01~04 单元(executor/enforcement/secure_guard 桩允许,
断言在 ToolResult 返回值/桩记录直出);TC-120-05/06 单元(真
FreezeNotifier+EstopMonitor,替身 spawn/DialogService/Popen,断言在
桩记录/属性/盘上 glob 直读)。

入口(设计):tools.call_tool 统一调度(冻结闸所在——与 ISS-0087 安全
桌面闸同位置同形态,全禁含 L0)/ FreezeNotifier.on_state_change /
FreezeNotifier._default_spawn(spawn argv 与 DialogService payload)。

红态预期:TC-120-01/02 红(直调路径无冻结闸,screenshot/move 照常执行);
TC-120-03/04 红期即绿(submit G0 回归钉+非冻结不误伤钉);TC-120-05 红
(on_state_change 仍落 estop-state.json);TC-120-06 红(spawn 只收
audit_dir,拉起参数无 source/ts)。
"""

from __future__ import annotations

import sys
import time

from deskpilot import errors
from deskpilot.estop import EstopMonitor
from deskpilot.freeze_notify import FreezeNotifier
from deskpilot.models import Decision
from deskpilot.tools import ToolContext, call_tool

# 冻结闸拒绝消息(与 enforcement G0 同文案,单源字面量钉)
FREEZE_MSG = "急停冻结中：一切操作已拒绝，等待人类复位"


class _GuardOff:
    """安全桌面守卫桩:恒非安全桌面(本单被测对象是冻结闸,非 sd 闸)。"""

    def check(self) -> bool:
        return False


class _ExecStub:
    """执行层桩:L0/L1 直调记录接触(闸门生效时断言零接触)。"""

    def __init__(self) -> None:
        self.calls: list[str] = []

    def screenshot(self, *a, **k) -> dict:
        self.calls.append("screenshot")
        return {"path": "stub.png", "width": 1, "height": 1}

    def move(self, x: int, y: int) -> dict:
        self.calls.append("move")
        return {"x": x, "y": y}


class _EnfStub:
    """enforcement 桩:记录 submit 接触(入口闸生效时断言零接触)。"""

    def __init__(self) -> None:
        self.submits: list = []

    def submit(self, request) -> Decision:
        self.submits.append(request)
        return Decision(True, "", "ok", "L2")


def _ctx(policy, estop, ex, enf) -> ToolContext:
    return ToolContext(policy=policy, enforcement=enf, executor=ex,
                       estop=estop, secure_guard=_GuardOff())


class TestFreezeBansAllLevels:
    """TC-120-01/02/03:冻结期 L0/L1/L2 一律拒 EMERGENCY_STOP(全等级钉)。"""

    def test_tc120_01_frozen_screenshot_refused(self, policy, estop):
        """TC-120-01(单元):冻结期 screenshot(L0 直调路径)拒
        EMERGENCY_STOP,执行层零接触。
        红态(现状):L0 直调裸奔 → ok=True 立红。"""
        estop.on_trigger_hotkey()                # 前提:真实冻结(公开入口)
        ex = _ExecStub()
        r = call_tool(_ctx(policy, estop, ex, _EnfStub()),
                      "screenshot", {"scope": "fullscreen"})
        assert r.ok is False                     # 返回值直出
        assert r.error_code == errors.EMERGENCY_STOP
        assert r.message == FREEZE_MSG           # 文案钉(全拒语义,直出)
        assert ex.calls == []                    # 执行层零接触(桩记录直出)

    def test_tc120_02_frozen_move_refused(self, policy, estop):
        """TC-120-02(单元,ISS-0119 收口钉):冻结期 move(L1 直调路径)拒
        EMERGENCY_STOP,执行层零接触——不再仅靠 pyautogui FAILSAFE 兜底。
        红态(现状):move 直调裸奔 → ok=True 立红。"""
        estop.on_trigger_hotkey()
        ex = _ExecStub()
        r = call_tool(_ctx(policy, estop, ex, _EnfStub()),
                      "move", {"x": 100, "y": 100})
        assert r.ok is False
        assert r.error_code == errors.EMERGENCY_STOP
        assert r.message == FREEZE_MSG
        assert ex.calls == []

    def test_tc120_03_frozen_click_refused_g0_intact(self, policy, estop):
        """TC-120-03(单元,回归钉):冻结期 click(L2)仍拒 EMERGENCY_STOP
        ——既有 submit G0 语义不破(入口闸先拒,强制层零接触)。
        红期即绿(G0 已拒;入口闸补位后强制层接触归零)。"""
        estop.on_trigger_hotkey()
        enf = _EnfStub()
        r = call_tool(_ctx(policy, estop, _ExecStub(), enf),
                      "click", {"token": "t", "x": 1, "y": 2})
        assert r.ok is False
        assert r.error_code == errors.EMERGENCY_STOP
        assert enf.submits == []                 # 强制层零接触(桩记录直出)


class TestUnfrozenPassthrough:
    """TC-120-04:非冻结期 L0/L1 正常放行(不误伤钉)。"""

    def test_tc120_04_unfrozen_l0_l1_pass(self, policy, estop):
        """TC-120-04(单元,防过修):未冻结 → screenshot/move 照常执行。
        红期即绿(放行回归守卫)。"""
        assert estop.is_frozen() is False        # 前提:未冻结(返回值直出)
        ex = _ExecStub()
        ctx = _ctx(policy, estop, ex, _EnfStub())
        r1 = call_tool(ctx, "screenshot", {"scope": "fullscreen"})
        r2 = call_tool(ctx, "move", {"x": 3, "y": 4})
        assert r1.ok is True and r2.ok is True   # 返回值直出
        assert ex.calls == ["screenshot", "move"]  # 桩记录直出


class TestZeroStateFile:
    """TC-120-05:冻结/解冻翻转零文件落地,冻结标志纯内存态。"""

    def test_tc120_05_flip_lands_zero_file(self, tmp_path, policy, clock,
                                           audit_log):
        """TC-120-05(单元):真 EstopMonitor+FreezeNotifier(替身 spawn)
        冻结→解冻翻转 → audit 目录与共享目录全程零 estop-state.json(含
        .tmp)新增;seq 纯内存单调自增(1→2)。
        红态(现状):on_state_change 原子重写状态文件 → 盘上立现
        estop-state.json 立红。"""
        shared = tmp_path / "shared"
        shared.mkdir()
        spawned: list[tuple] = []
        notifier = FreezeNotifier(spawn=lambda *a: spawned.append(a))
        estop = EstopMonitor(policy.corner_hold_ms, clock, audit_log,
                             on_state_change=notifier.on_state_change)
        estop.on_trigger_hotkey()
        estop.dialog_reset()
        assert notifier.seq == 2                 # 纯内存计数(观测口直出)
        assert list(tmp_path.rglob("estop-state.json*")) == [], \
            "冻结/解冻翻转须零状态文件落地(盘上 glob 直读)"
        assert len(spawned) == 1                 # 冻结边沿弹窗照拉(桩记录)


class TestSpawnCarriesSourceTs:
    """TC-120-06:冻结卡拉起参数携带触发源/时间戳(替代状态文件读取)。"""

    def test_tc120_06_spawn_args_carry_source_ts(self, policy, clock,
                                                 audit_log):
        """TC-120-06a(单元):替身 spawn 收到 (source, ts)——触发源与
        ISO 时间戳经拉起参数传递,弹窗不再读任何状态文件。
        红态(现状):spawn 只收 audit_dir 一个参数 → 解包立红。"""
        spawned: list[tuple] = []
        notifier = FreezeNotifier(spawn=lambda *a: spawned.append(a))
        estop = EstopMonitor(policy.corner_hold_ms, clock, audit_log,
                             on_state_change=notifier.on_state_change)
        estop.on_trigger_hotkey()
        assert len(spawned) == 1
        source, ts = spawned[0]                  # 两参解包(红态=单参爆炸)
        assert "热键" in source                  # 触发源直出
        assert "T" in ts                         # ISO 时间戳直出

    def test_tc120_06b_dialog_payload_carries_source_ts(self, policy, clock,
                                                        audit_log):
        """TC-120-06b(单元):进程内形态(DialogService 桩)——freeze
        payload 含 source/ts/on_reset/is_frozen 四键。
        红态(现状):payload 只含 audit_dir/interval/target_screen/
        on_reset → 键缺席立红。"""
        payloads: list[dict] = []

        class _SvcStub:
            def show(self, kind, payload):
                payloads.append((kind, payload))

        notifier = FreezeNotifier(dialog_service=_SvcStub())
        estop = EstopMonitor(policy.corner_hold_ms, clock, audit_log,
                             on_state_change=notifier.on_state_change)
        notifier.on_reset = estop.dialog_reset
        notifier.is_frozen = estop.is_frozen     # 镜像 main.py 装配接线
        estop.on_trigger_hotkey()
        assert len(payloads) == 1 and payloads[0][0] == "freeze"
        p = payloads[0][1]
        assert "热键" in p["source"]             # payload 直出
        assert "T" in p["ts"]
        assert p["on_reset"] is not None and p["is_frozen"] is not None

    def test_tc120_06c_subprocess_argv_carries_source_ts(self, policy, clock,
                                                         audit_log,
                                                         monkeypatch):
        """TC-120-06c(单元):子进程形态(dialog_service=None+Popen 桩)
        ——argv 携带 source/ts(不再传 audit_dir)。
        红态(现状):argv=<exe> -m deskpilot.freeze_dialog <audit_dir>
        <interval> → source/ts 缺席立红。"""
        launched: list[list] = []

        class _PopenRec:
            def __init__(self, cmd, *a, **k):
                launched.append(list(cmd))

            def poll(self):
                return None                      # 仍在运行

            def terminate(self):
                pass

        monkeypatch.setattr("subprocess.Popen", _PopenRec)
        notifier = FreezeNotifier()              # 无 spawn/无 dialog_service
        estop = EstopMonitor(policy.corner_hold_ms, clock, audit_log,
                             on_state_change=notifier.on_state_change)
        estop.on_trigger_hotkey()
        assert len(launched) == 1
        cmd = launched[0]
        assert getattr(sys, "frozen", False) is False  # 源码形态前提(直出)
        assert cmd[1:3] == ["-m", "deskpilot.freeze_dialog"]
        assert any("热键" in str(a) for a in cmd), \
            f"argv 缺触发源(直出): {cmd}"
        assert any("T" in str(a) and ":" in str(a) for a in cmd[3:]), \
            f"argv 缺时间戳(直出): {cmd}"
