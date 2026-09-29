"""ISS-0092 急停共享状态机写回失败健壮性测试(问题单 §4 v0.1)。

层级:fg03 单元(允许打桩,断言在桩记录/线程存活直出)。

入口(设计):main._corner_loop 线程体——公开装配入口(模块级函数视为
公开入口)。

断言出处:审计事件=记录桩直出(单元层);线程存活 =
threading.Thread.is_alive() 直出;调用不抛 = 无 pytest.raises 包装。

ISS-0093 §11 退役登记:fg01(TestResetOrder,req 消费次序)/fg05
(TestEndToEndUnfreeze,req 半链端到端)随 req 邮箱整体删除而退役——
不再探测「req 消费可靠性」,该面缺陷随通道消亡(ISS-0093 §6 已登记,
无被掩盖缺陷);fg05 的端到端防回归由 TC-93-12(新全链,零 req)接替。

ISS-0120 退役登记(状态文件通道整体废除,冻结标志纯内存态):
- fg02(TestWriteResilience,写回重试/终败审计/清孤儿 tmp)退役——
  无文件即无写回,健壮性对象消失;「零状态文件落地」由 TC-120-05 钉守;
- fg04(TestSharedReconcile,共享对账修复)随 ISS-0093 §9.4 对账机制
  一并退役——无文件即无对账对象,E7 旁路从根上消失;
- fg03(甩角线程守卫)保留——线程守卫语义与文件通道无关,桩接口随
  _corner_loop 摘除对账调用而同步(不再备 sync_local_with_shared_state)。
"""

from __future__ import annotations

import threading
import time

from deskpilot.main import _corner_loop

from deskpilot.audit_events import EV_CORNER_LOOP_ERROR


class _AuditRec:
    """审计记录桩(单元层允许打桩;断言直读 records)。"""

    def __init__(self) -> None:
        self.records: list[tuple[str, str]] = []

    def record_event(self, event: str, detail: str = "") -> None:
        self.records.append((event, detail))

    def events(self) -> list[str]:
        return [e for e, _ in self.records]


class _EstopStub:
    """estop 桩:冻结态可控,dialog_reset 副作用可编排(逐一消费)。"""

    def __init__(self, frozen: bool, reset_effects: list | None = None) -> None:
        self._frozen = frozen
        self._reset_effects = list(reset_effects or [])
        self.reset_calls = 0
        self.corner_calls: list[tuple[int, int]] = []

    def is_frozen(self) -> bool:
        return self._frozen

    def dialog_reset(self) -> None:
        self.reset_calls += 1
        if self._reset_effects:
            effect = self._reset_effects.pop(0)
            if isinstance(effect, BaseException):
                raise effect

    def check_corner(self, x: int, y: int) -> None:
        self.corner_calls.append((x, y))


class _NotifierStub:
    """notifier 桩(fg03 甩角循环用):退出码消费为空调用并记录次数。

    ISS-0093 v0.6 适配登记:消费方法随设计更名 check_reset_request →
    check_dialog_exit(§9.2 监听循环挂点替换),桩接口跟随,计数语义不变。
    ISS-0120 适配登记:sync_local_with_shared_state 随对账机制退役从桩
    接口摘除(_corner_loop 不再调用)——桩面与生产面同步收窄。"""

    def __init__(self) -> None:
        self.consume_calls = 0

    def check_dialog_exit(self, estop) -> None:
        self.consume_calls += 1


class TestCornerLoopGuard:
    """fg03:整改①甩角线程守卫——单轮异常不杀线程。"""

    def test_fg03_loop_survives_round_exception(self, monkeypatch):
        """fg03(单元,整改①):首轮 pyautogui.position 抛异常 → 线程存活
        继续轮询+审计「甩角轮询异常」;stop 置位后干净收口。

        红态(P1 空壳):_corner_loop 循环体无守卫(main.py 循环体裸奔)
        → 首轮异常即线程死亡,is_alive=False、check_corner 计数停摆。
        """
        import pyautogui

        position_calls = {"n": 0}

        def _flaky_position():
            position_calls["n"] += 1
            if position_calls["n"] == 1:
                raise Exception("桩:首轮爆炸")
            return pyautogui.Point(10, 10)

        monkeypatch.setattr(pyautogui, "position", _flaky_position)
        estop = _EstopStub(frozen=False)
        notifier = _NotifierStub()
        audit = _AuditRec()
        stop = threading.Event()
        t = threading.Thread(
            target=_corner_loop, args=(estop, notifier),
            kwargs={"audit": audit, "sleep": lambda s: None,
                    "stop": stop.is_set},
            daemon=True)
        t.start()
        try:
            deadline = time.monotonic() + 5.0
            while time.monotonic() < deadline:
                if estop.corner_calls or not t.is_alive():
                    break
                time.sleep(0.01)
            assert t.is_alive() is True          # 线程不许死(直出)
            assert len(estop.corner_calls) >= 1  # 异常轮之后仍有调用(桩记录)
            assert EV_CORNER_LOOP_ERROR in audit.events()
        finally:
            stop.set()
            t.join(timeout=2.0)
        assert t.is_alive() is False             # stop 收口(直出)
