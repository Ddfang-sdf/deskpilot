"""冻结通知 owner 侧（详细设计 §11.6，ISS-0004 / ISS-0006 / ISS-0092 /
ISS-0093;ISS-0120 纯内存化重构）。

estop 持有进程（daemon / 本地直跑）装配本类：

ISS-0120（sdfang 2026-09-29 追加裁定）：冻结标志纯内存态，状态文件通道
（estop-state.json）整体废除——「写到文件里面等于开了一个解冻的漏洞」，
文件通道本身就是 AI 可读写的旁路面;持久性让位于封闭性,重启即解冻为
裁定接受的已知代价。由此：
- on_state_change：seq 纯内存单调自增（测试观测口保留）;置位边沿拉起
  弹窗——触发源/时间戳经拉起参数传递（spawn argv / 进程内 payload），
  不再落任何文件;复位边沿解散弹窗（子进程形态=terminate;进程内形态
  由弹窗轮询 is_frozen 回调自行滑出）；
- check_dialog_exit：由甩角轮询线程 50ms tick 兼任调用（ISS-0093 §9.2
  退出码通道——子进程点「立即解冻」= 关窗 + 退出码 EXIT_RESET(73)；
  零文件、零 socket、零命名管道）；
- ISS-0092 ②写回重试 / ISS-0093 §9.4 共享对账（sync_local_with_shared_state）
  随文件通道一并退役——无文件即无对账对象，E7 旁路从根上消失。
"""

from __future__ import annotations

import os
import subprocess
import sys
from datetime import datetime

from .policy import DEFAULT_FREEZE_REMIND_INTERVAL

# ISS-0061:弹窗心跳锁两常量已删(孤儿死代码)——弹窗单例自 ISS-0046 B
# 起收口到命名互斥体,锁文件机制整体退役,勿再引入
# ISS-0120:STATE_FILE/_write_shared_state/_read_shared_state/
# _read_shared_seq/sync_local_with_shared_state/_repair_shared_frozen
# 与 state_reads 观测口随状态文件通道整体删除,勿再引入


class FreezeNotifier:
    """冻结通知装配器：弹窗单例拉起/解散 + 解冻退出码消费（零文件）。"""

    def __init__(self, spawn=None,
                 remind_interval: float = DEFAULT_FREEZE_REMIND_INTERVAL,
                 dialog_service=None, on_reset=None):
        self._spawn = spawn or self._default_spawn
        self._remind = remind_interval
        self._dialog_service = dialog_service   # ISS-0008 P6：线程弹窗（可选）
        # ISS-0093 §9.1：进程内形态「立即解冻」直调回调（装配侧注入
        # estop.dialog_reset）；§9.2：本轮子进程 Popen 句柄（退出码通道,
        # 只存属主内存,每轮冻结新起新句柄=一次性）
        self.on_reset = on_reset
        # ISS-0120：进程内弹窗复位感知回调（装配侧注入 estop.is_frozen,
        # 弹窗 250ms 轮询自行滑出;子进程形态无此回调,复位=属主 terminate）
        self.is_frozen = None
        self._dialog_proc = None
        self._seq = 0

    @property
    def seq(self) -> int:
        """当前状态序号（纯内存单调自增,测试观测口）。"""
        return self._seq

    def on_state_change(self, frozen: bool, source: str) -> None:
        """estop 状态变化回调：seq 纯内存自增;置位边沿拉起弹窗（owner
        不做存活猜测,单例由子进程互斥兜底,ISS-0006;触发源/时间戳经
        拉起参数传递,零文件落地,ISS-0120）;复位边沿解散弹窗。
        """
        self._seq += 1
        ts = datetime.now().astimezone().isoformat()
        if frozen:
            # ISS-0093 §9.2：持有本轮 Popen 句柄(一次性;spawn 替身/线程
            # 弹窗形态返回 None,退出码消费自然空转)
            self._dialog_proc = self._spawn(source, ts)
        else:
            self._dismiss_dialog()

    def _dismiss_dialog(self) -> None:
        """复位边沿解散弹窗：子进程形态 terminate（进程内形态由弹窗
        轮询 is_frozen 回调自行滑出,无需属主动作）。弹窗是通知层,
        解散失败不影响复位语义（容错不上抛）。"""
        proc = self._dialog_proc
        self._dialog_proc = None                # 一次性：复位边沿即释放
        if proc is None:
            return
        try:
            if proc.poll() is None:
                proc.terminate()
        except Exception:                       # noqa: BLE001
            pass

    def check_dialog_exit(self, estop) -> None:
        """50ms tick：子进程弹窗退出码消费（ISS-0093 §9.2，定案通道）。

        poll 本轮 Popen 句柄：退出码==EXIT_RESET(73)=人类点击「立即解冻」
        → estop.dialog_reset()；其余退出码（关窗/snooze/被杀/属主解散）
        与 None（仍在运行）不具解冻语义，维持既有重提醒逻辑。句柄一次性：
        进程终态即消费完毕释放，等下轮冻结边沿新起。
        """
        proc = self._dialog_proc
        if proc is None:
            return
        from .freeze_dialog import EXIT_RESET
        code = proc.poll()
        if code is None:
            return                              # 子进程仍在运行
        self._dialog_proc = None                # 一次性：终态即消费
        if code == EXIT_RESET:
            estop.dialog_reset()

    def _default_spawn(self, source: str, ts: str):
        """拉起弹窗（ISS-0008 P6：有 DialogService 走共享线程；
        否则回退子进程——onefile 经打包入口分发；剥离 _MEIPASS2，
        与 approval_ui 同款约束）。

        ISS-0120：触发源 source 与时间戳 ts 经拉起参数传递（进程内=
        payload 字段;子进程=argv）,弹窗不再读任何状态文件。
        返回值（ISS-0093 §9.2）：子进程形态返回 Popen 句柄（属主持有,
        退出码通道+复位边沿 terminate 解散）；线程弹窗形态返回 None。
        """
        if self._dialog_service is not None:
            # ISS-0093 §9.1：freeze payload 注入进程内回调 on_reset
            # （模式同构 enroll_notice 的 payload["on_undo"] 先例）;
            # ISS-0120：is_frozen 回调同路注入(复位感知轮询)
            self._dialog_service.show(
                "freeze", {"source": source, "ts": ts,
                           "interval": self._remind,
                           "target_screen": self._mouse_screen(),
                           "on_reset": self.on_reset,
                           "is_frozen": self.is_frozen})
            return None
        if getattr(sys, "frozen", False):
            cmd = [sys.executable, "--freeze-notify", source, ts,
                   f"{self._remind:.0f}"]
            env = {k: v for k, v in os.environ.items() if k != "_MEIPASS2"}
        else:
            cmd = [sys.executable, "-m", "deskpilot.freeze_dialog", source,
                   ts, f"{self._remind:.0f}"]
            env = None
        try:
            return subprocess.Popen(cmd, env=env)
        except OSError:
            return None             # 弹窗是通知层，拉起失败不影响冻结语义

    @staticmethod
    def _mouse_screen() -> dict | None:
        """ISS-0097 裁定(2026-09-20 sdfang):冻结弹窗一律主屏——废止
        ISS-0007 B 的鼠标所在屏跟随(方法名留兼容,语义已改)。"""
        from .monitors import enum_monitors
        mons = enum_monitors()
        return next((m for m in mons if m.get("is_primary")),
                    mons[0] if mons else None)
