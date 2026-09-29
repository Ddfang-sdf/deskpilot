"""冻结人类通知（ISS-0004 / ISS-0005 / ISS-0006）单元测试。

覆盖：TC-N-EST-10～15（测试设计说明书 §3.8）、
TC-ISS6-05（ISS-0006 §6：spawn 不猜测）。
入口：FreezeNotifier（on_state_change）、freeze_dialog 纯逻辑函数
（should_remind / next_action / slide_*）、样式常量表 STYLE
与色键 CHROMA、EstopMonitor 公开复位入口。
断言值来源：纯内存 seq 观测口 / 桩调用记录 / 审计 JSONL / 纯函数返回值。

ISS-0093 §11 退役登记:TC-ISS6-04(TestResetRequestProtocol 五条,
req 解冻协议)随 req 邮箱整体删除而退役——不再探测「req 消费可靠性」,
该面缺陷随通道消亡(ISS-0093 §6 已登记,无被掩盖缺陷);「急停复位/冻结
提示弹窗」事件语义由 TC-93-01 继承。TC-ISS6-07(TestSharedSyncReset)
随复位方向同步关闭(E7)退役,新单向语义由 TC-93-03 覆盖。

ISS-0120 适配登记(状态文件通道整体废除,冻结标志纯内存态):
- TC-N-EST-07(TestStateFile 两条,状态文件翻转/原子 JSON)退役——
  无文件即无翻转对象;零文件落地语义由 TC-120-05 继承钉守;
- TC-ISS6-06(TestSharedSeq,seq 共享跨进程单调)退役——seq 改纯内存
  计数(无文件即无跨进程共享对象),内存单调性由 TC-120-05 钉守;
- TC-ISS6-05(spawn 不猜测)语义不变,装配形参随 FreezeNotifier
  纯内存化更新(不再传 audit_dir)。
"""

from __future__ import annotations

import re

import pytest

from deskpilot.estop import EstopMonitor
from deskpilot.freeze_dialog import (CHROMA, STYLE, next_action, should_remind,
                                     slide_in_frames, slide_in_xs,
                                     slide_out_frames, slide_out_xs)
from deskpilot.freeze_notify import FreezeNotifier


@pytest.fixture
def spawn_log():
    return []


@pytest.fixture
def notifier(spawn_log):
    return FreezeNotifier(spawn=lambda *a: spawn_log.append(a))


@pytest.fixture
def estop_n(policy, clock, audit_log, notifier):
    """挂接冻结通知钩子的 estop（按 main 装配形态）。"""
    return EstopMonitor(policy.corner_hold_ms, clock, audit_log,
                        on_state_change=notifier.on_state_change)


class TestSpawnOnEveryFrozenEdge:
    """TC-ISS6-05 owner 不做存活猜测（方案 A：子进程互斥兜底）。

    ISS-0093 §11 适配:复位手段 cli_reset→dialog_reset(载体更名,行为钉不动)。
    ISS-0120 适配:行为钉不动(每冻结边沿 spawn 一次),seq/状态文件断言
    随文件通道废除下线(见头部登记)——本类只守 spawn 边沿语义。"""

    def test_each_frozen_edge_spawns(self, notifier, estop_n, spawn_log):
        estop_n.on_trigger_hotkey()
        estop_n.dialog_reset()
        estop_n.on_trigger_hotkey()
        estop_n.dialog_reset()
        estop_n.on_trigger_hotkey()
        assert len(spawn_log) == 3


class TestRemindLogic:
    """TC-N-EST-10 稍后提醒重弹判定。"""

    def test_remind_only_after_interval_and_still_frozen(self):
        t0 = 1000.0
        assert should_remind(t0, t0 + 179, True, 180.0) is False
        assert should_remind(t0, t0 + 180, True, 180.0) is True
        assert should_remind(t0, t0 + 180, False, 180.0) is False


class TestDismissLogic:
    """TC-N-EST-11 复位后弹窗收尾判定（热键解冻自动消窗的逻辑层）。

    ISS-0120 适配:复位感知由「状态文件 frozen=false」改为「is_frozen
    回调返回 False」(进程内形态轮询),纯逻辑钉(next_action)不动。"""

    def test_shown_state_unfrozen_slides_out_and_exits(self):
        assert next_action("SHOWN", False) == "slide_out_exit"

    def test_shown_state_frozen_waits(self):
        assert next_action("SHOWN", True) == "wait"


class TestSlideSymmetry:
    """TC-N-EST-12 滑入滑出动画对称。"""

    def test_slide_out_is_reverse_of_slide_in(self):
        in_xs = slide_in_xs(2560, 440)
        out_xs = slide_out_xs(2560, 440)
        assert out_xs == list(reversed(in_xs))
        assert len(in_xs) * 16 == 240              # 16ms × 15 帧 = 240ms

    def test_slide_in_starts_offscreen_ends_at_margin(self):
        in_xs = slide_in_xs(2560, 440)
        assert in_xs[0] >= 2560                    # 起点：屏外右缘
        assert in_xs[-1] == 2560 - 440 - 16        # 终点：右下角右边距 16


class TestSlideFadeFrames:
    """TC-N-EST-13 滑入滑出透明度复合动画（ISS-0005）。"""

    def test_alpha_ramps_0_to_1_monotonic(self):
        frames = slide_in_frames(2560, 440)
        assert frames[0][1] == 0.0                 # 首帧全透明
        assert frames[-1][1] == 1.0                # 末帧不透明
        alphas = [a for _, a in frames]
        assert all(0.0 <= a <= 1.0 for a in alphas)
        assert all(b >= a for a, b in zip(alphas, alphas[1:]))  # 单调不减

    def test_slide_out_frames_is_reverse(self):
        assert slide_out_frames(2560, 440) == list(
            reversed(slide_in_frames(2560, 440)))

    def test_duration_unchanged_240ms(self):
        assert len(slide_in_frames(2560, 440)) * 16 == 240

    def test_x_regression_matches_legacy_trajectory(self):
        """位移回归：动画升级不改变轨迹与落位。"""
        assert [x for x, _ in slide_in_frames(2560, 440)] == slide_in_xs(2560, 440)
        assert [x for x, _ in slide_out_frames(2560, 440)] == slide_out_xs(2560, 440)


class TestStyleConstants:
    """TC-N-EST-14 样式常量完整性与可区分性（ISS-0005）。"""

    _HEX = re.compile(r"^#[0-9A-Fa-f]{6}$")

    def test_required_keys_complete(self):
        for k in ("card_bg", "card_border", "accent", "title_fg",
                  "source_fg", "body_fg", "hint_fg"):
            assert k in STYLE
        for k in ("bg", "fg", "hover_bg", "pressed_bg",
                  "disabled_bg", "disabled_fg"):
            assert k in STYLE["primary"]
        for k in ("bg", "fg", "border", "hover_bg"):
            assert k in STYLE["secondary"]

    def test_button_states_distinguishable(self):
        p = STYLE["primary"]
        assert len({p["bg"], p["hover_bg"], p["pressed_bg"],
                    p["disabled_bg"]}) == 4        # 主按钮四态可区分
        s = STYLE["secondary"]
        assert s["bg"] != s["hover_bg"]            # 次按钮悬停有反馈

    def test_all_colors_valid_hex(self):
        groups = [STYLE, STYLE["primary"], STYLE["secondary"]]
        colors = [v for g in groups for v in g.values() if isinstance(v, str)]
        assert colors and all(self._HEX.match(c) for c in colors)


class TestChromaKeyCollision:
    """TC-N-EST-15 色键透明冲突守卫（ISS-0005）。"""

    def test_chroma_not_used_by_any_style_color(self):
        colors = {v for v in STYLE.values() if isinstance(v, str)}
        colors |= set(STYLE["primary"].values()) | set(STYLE["secondary"].values())
        assert CHROMA not in colors
