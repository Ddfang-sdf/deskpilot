"""急停程序（详细设计 §11）。

独立线程监听热键（Ctrl+Shift+F12）与鼠标甩角；复位仅人类独占通道：
复位热键 Ctrl+Shift+F11 或冻结提示弹窗「立即解冻」进程内直调/退出码
通道（ISS-0093：CLI/HTTP/req 文件邮箱三通道已收口删除——文件的存在
不构成人类意愿的证明，持 MCP 的 AI 可自行复现）。复位组合键永不进入
任何按键许可表。
ISS-0120：冻结标志纯内存态（本类 _frozen 为唯一权威），estop-state.json
状态文件通道整体废除——文件=AI 可读写的旁路面;冻结期 MCP 工具面
全等级一律拒绝（tools.call_tool 入口闸 + enforcement G0 双检查）。
REQ-013：哨兵在场时本类增三道装配注入缝(全部缺省 None=ISS-0120 现状):
- sentinel_frozen:哨兵外旗读缝——is_frozen()=本地旗∨哨兵有效旗
  (哨兵不可达/问询未完按冻结,fail-closed);
- frozen_local():本地旗读口(哨兵重启丢旗时客户端对齐补报用,不经外旗);
- add_state_listener:状态翻转追加监听(冻结翻转实时上报哨兵)。
"""

from __future__ import annotations

from typing import Callable

from .audit import AuditLogger
from .audit_events import (EV_ESTOP_RESET, EV_ESTOP_TRIGGERED,
                           EV_RESET_NOOP_NOT_FROZEN)

TRIGGER_HOTKEY = "ctrl+shift+f12"   # 急停热键（规范化形）
RESET_HOTKEY = "ctrl+shift+f11"     # 复位热键（规范化形）
CORNER_X = 0                        # 甩角触发区域左上角
CORNER_Y = 0


class EstopMonitor:
    """冻结标志管理：置位（热键/甩角）与复位（本地人类通道）。"""

    def __init__(self, corner_hold_ms: int, clock: Callable[[], float],
                 audit_log: AuditLogger | None = None,
                 on_state_change: Callable[[bool, str], None] | None = None):
        self._corner_hold_ms = corner_hold_ms
        self._clock = clock
        self._audit = audit_log
        self._on_state_change = on_state_change   # 冻结通知钩子（ISS-0004）
        self._freeze_listeners: list[Callable[[], None]] = []  # REQ-001 冻结监听器
        self._frozen = False
        self._corner_since: float | None = None
        self._corner_inside: bool | None = None   # ISS-0049: None=首采未定基线
        # REQ-013:哨兵外旗缝(装配注入 Callable[[],bool]|None);None=无哨兵
        self.sentinel_frozen: Callable[[], bool] | None = None
        self._state_listeners: list[Callable[[bool, str], None]] = []

    def add_state_listener(self, fn: Callable[[bool, str], None]) -> None:
        """REQ-013:状态翻转追加监听(frozen, source)——哨兵上报用;
        与 on_state_change 并存,逐个独立容错。"""
        self._state_listeners.append(fn)

    def add_freeze_listener(self, fn: Callable[[], None]) -> None:
        """REQ-001：注册冻结触发监听器(无参)——执行层按下键强抬等追加消费方。
        与 on_state_change 并存:监听器逐个独立容错,单方异常不阻断其余。"""
        self._freeze_listeners.append(fn)

    def is_frozen(self) -> bool:
        """冻结查询（强制层与执行层写路径双检查）。
        REQ-013:哨兵在场时=本地旗∨哨兵有效旗(不可达 fail-closed)。"""
        if self._frozen:
            return True
        if self.sentinel_frozen is not None:
            try:
                return bool(self.sentinel_frozen())
            except Exception:                       # noqa: BLE001
                return True         # 外旗读异常=按冻结(fail-closed)
        return False

    def frozen_local(self) -> bool:
        """REQ-013:本地旗读口(不含哨兵外旗)——哨兵客户端对齐补报用。"""
        return self._frozen

    def on_trigger_hotkey(self) -> None:
        """急停热键回调（Ctrl+Shift+F12）：置位冻结标志并记审计。"""
        self._trigger("热键 Ctrl+Shift+F12")

    def on_reset_hotkey(self) -> None:
        """复位热键回调（Ctrl+Shift+F11）：复位并记审计。"""
        self._reset("复位热键 Ctrl+Shift+F11")

    def dialog_reset(self) -> None:
        """冻结提示弹窗"立即解冻"入口：复位并记审计（ISS-0004）。"""
        self._reset("冻结提示弹窗")

    def check_corner(self, x: int, y: int) -> None:
        """鼠标位置轮询回调：甩角边沿防抖判定(ISS-0049)。

        首采定基线:启动(或复位)后第一次采样只确立"在内/在外"基线——
        光标早已停在角落=压角残留,不是恐慌(恐慌甩角必从区域外闯入);
        仅"外→内"跳变起计停留,持续 ≥ corner_hold_ms 才触发;
        路过不停留不触发(详细设计 §11.6)。
        """
        inside = x <= CORNER_X and y <= CORNER_Y
        if self._corner_inside is None:
            self._corner_inside = inside            # 首采只定基线,不起计
            return
        if inside:
            if not self._corner_inside:
                self._corner_since = self._clock()  # 边沿:外→内,起计 hold
            elif (self._corner_since is not None
                  and self._clock() - self._corner_since
                  >= self._corner_hold_ms / 1000):
                self._trigger("鼠标甩角")
        else:
            self._corner_since = None
        self._corner_inside = inside

    def _trigger(self, source: str) -> None:
        if self._frozen:
            return
        self._frozen = True
        if self._audit is not None:
            self._audit.record_event(EV_ESTOP_TRIGGERED, source)
        if self._on_state_change is not None:
            self._on_state_change(True, source)
        for fn in self._freeze_listeners:       # REQ-001:冻结监听器(独立容错)
            try:
                fn()
            except Exception:                   # noqa: BLE001
                pass
        for fn in self._state_listeners:     # REQ-013:哨兵上报(独立容错)
            try:
                fn(True, source)
            except Exception:                   # noqa: BLE001
                pass

    def _reset(self, source: str) -> None:
        if not self._frozen:
            # 复位 no-op 也记审计（ISS-0002）：热键按没按、送到了谁必须可查
            if self._audit is not None:
                self._audit.record_event(EV_RESET_NOOP_NOT_FROZEN, source)
            return
        self._frozen = False
        self._corner_since = None
        self._corner_inside = None     # ISS-0049:复位再基线——压角残留不复活恐慌
        if self._audit is not None:
            self._audit.record_event(EV_ESTOP_RESET, source)
        if self._on_state_change is not None:
            self._on_state_change(False, source)
        for fn in self._state_listeners:     # REQ-013:哨兵上报(独立容错)
            try:
                fn(False, source)
            except Exception:                   # noqa: BLE001
                pass
