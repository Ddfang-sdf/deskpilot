"""REQ-013 S3 daemon 哨兵客户端(详设 §3.3)。

职责:daemon 启动问询(双路径)+冻结翻转上报+长连订阅推送复位+
连接身份核验(防 squatting:PID→镜像路径→令牌 IL 三段链,穿刺 6)。

双路径(评审修正③,验收单列):
- 「哨兵不可达/核验失败」=按冻结处理(fail-closed)+退避重连(1/2/5s 封顶);
- 「哨兵应答未冻结」=正常放行。
降级两亚型(D3):「从未安装」(管道名不存在且计划任务缺失)=单次确认后
降级 ISS-0120 现状语义,不反复重试;「曾连后断」=按冻结+退避重连。
源码形态(非冻结 exe)整体降级 ISS-0120(详设 §5:身份核验依赖发布路径)。
"""

from __future__ import annotations

import json
import subprocess
import sys
import threading
import time
from datetime import datetime

from . import MAX_MESSAGE, PIPE_PUBLIC, SYSTEM_IL_SID, TASK_NAME
from ..audit_events import (EV_SENTINEL_DEGRADED, EV_SENTINEL_PUSH_RESET,
                            EV_SENTINEL_UNREACHABLE, EV_SENTINEL_VERIFY_FAILED)

BACKOFF = (1.0, 2.0, 5.0)                         # 退避重连封顶序列


class PipeNotFound(Exception):
    """管道名不存在(哨从未启动/未安装)——降级判定的输入之一。"""


class PipeError(Exception):
    """管道连接/读写失败(不可达路径一)。"""


class _PipeSession:
    """真实公共管会话(消息模式):send/recv JSON 帧。"""

    def __init__(self, handle):
        self.handle = handle

    def send(self, msg: dict) -> None:
        import win32file
        win32file.WriteFile(self.handle, json.dumps(msg).encode("utf-8"))

    def recv(self) -> dict:
        import pywintypes
        import win32file
        try:
            _, data = win32file.ReadFile(self.handle, MAX_MESSAGE)
        except pywintypes.error as e:
            raise EOFError(str(e)) from e
        return json.loads(data.decode("utf-8"))

    def close(self) -> None:
        try:
            self.handle.Close()
        except Exception:                           # noqa: BLE001
            pass


def _connect() -> _PipeSession:
    """连公共管(末端缝):管道名不存在→PipeNotFound;其余失败→PipeError。"""
    import pywintypes
    import win32file
    import win32pipe
    try:
        handle = win32file.CreateFile(
            PIPE_PUBLIC, win32file.GENERIC_READ | win32file.GENERIC_WRITE,
            0, None, 3, 0, None)
    except pywintypes.error as e:
        if e.winerror == 2:                         # ERROR_FILE_NOT_FOUND
            raise PipeNotFound(str(e)) from e
        raise PipeError(str(e)) from e
    win32pipe.SetNamedPipeHandleState(
        handle, win32pipe.PIPE_READMODE_MESSAGE, None, None)
    return _PipeSession(handle)


def verify_server(session) -> bool:
    """服务端身份核验(防 squatting,穿刺 6 实证链):管道服务端 PID→
    镜像路径=本 exe→令牌完整性级=SYSTEM。任一不符=False(按冻结处理)。"""
    import ctypes
    import win32security as ws
    try:
        k32 = ctypes.windll.kernel32
        pid = ctypes.c_ulong(0)
        if not k32.GetNamedPipeServerProcessId(int(session.handle),
                                               ctypes.byref(pid)):
            return False
        hp = k32.OpenProcess(0x1000, False, pid.value)  # QUERY_LIMITED_INFO
        if not hp:
            return False
        try:
            buf = ctypes.create_unicode_buffer(512)
            size = ctypes.c_ulong(512)
            if not k32.QueryFullProcessImageNameW(int(hp), 0, buf,
                                                  ctypes.byref(size)):
                return False
            import os
            if os.path.normcase(buf.value) != os.path.normcase(sys.executable):
                return False
            tok = ws.OpenProcessToken(int(hp), ws.TOKEN_QUERY)
            il = ws.GetTokenInformation(tok, ws.TokenIntegrityLevel)
            return ws.ConvertSidToStringSid(il[0]) == SYSTEM_IL_SID
        finally:
            k32.CloseHandle(hp)
    except Exception:                               # noqa: BLE001
        return False                                # 核验异常=不信任


def _task_present() -> bool:
    """计划任务 DeskPilotSentinel 是否已注册(末端缝;schtasks 只读查询)。"""
    try:
        rc = subprocess.run(["schtasks", "/query", "/tn", TASK_NAME],
                            capture_output=True, timeout=10).returncode
        return rc == 0
    except Exception:                               # noqa: BLE001
        return False                                # 查不到按缺失(降级)


class SentinelClient:
    """哨兵客户端:连接+核验+首帧/订阅推送+翻转上报+降级两亚型。

    末端缝(替身全打在这里):connector/verifier/task_present/sleep。
    on_unfreeze:推送 true→false 边沿回调(装配=estop.dialog_reset);
    local_frozen:daemon 本地旗读缝(哨兵重启丢旗时补报复旗)。
    """

    def __init__(self, connector=_connect, verifier=verify_server,
                 task_present=_task_present, audit=None, on_unfreeze=None,
                 local_frozen=None, sleep=time.sleep, backoff=BACKOFF):
        self._connector = connector
        self._verifier = verifier
        self._task_present = task_present
        self._audit = audit
        self._on_unfreeze = on_unfreeze
        self._local_frozen = local_frozen or (lambda: False)
        self._sleep = sleep
        self._backoff = backoff
        self._state = "unknown"        # unknown/connected/unreachable/degraded
        self._flag = False
        self._session = None
        self._retries = 0
        self._stop = threading.Event()
        self._thread = None

    @property
    def state(self) -> str:
        return self._state

    @property
    def retries(self) -> int:
        return self._retries

    def frozen_effective(self) -> bool:
        """有效冻结判定(estop 外旗缝):降级=False;已连接=哨兵旗;
        未知/不可达=True(问询未完前按冻结,详设 §3.3 路径一)。"""
        if self._state == "degraded":
            return False
        if self._state == "connected":
            return self._flag
        return True

    def report_freeze(self, source: str) -> None:
        """冻结翻转上报(仅上行冻结;协议无解冻,本地复位不上行)。"""
        session = self._session
        if session is None:
            return                                  # 无会话:重连后对齐补报
        try:
            session.send({"cmd": "report", "frozen": True, "source": source,
                          "ts": datetime.now().astimezone().isoformat()})
        except Exception:                           # noqa: BLE001
            pass                                    # 失败不阻断本地冻结

    def _apply_frame(self, frame: dict) -> None:
        if not isinstance(frame, dict) or not isinstance(
                frame.get("frozen"), bool):
            return                                  # 畸形帧丢弃(不炸读循环)
        prev, self._flag = self._flag, frame["frozen"]
        if prev and not self._flag and self._on_unfreeze is not None:
            try:
                self._audit_event(EV_SENTINEL_PUSH_RESET, "哨兵推送解冻")
                self._on_unfreeze()
            except Exception:                       # noqa: BLE001
                pass

    def _audit_event(self, event: str, detail: str = "") -> None:
        if self._audit is not None:
            try:
                self._audit.record_event(event, detail)
            except Exception:                       # noqa: BLE001
                pass

    def handshake(self) -> bool:
        """握手段:连接→核验→首帧→对齐全旗(哨兵重启丢旗补报)。
        成功=state connected 且会话持有(订阅读循环在 serve);失败按
        双路径落 unreachable/degraded。"""
        try:
            session = self._connector()
        except PipeNotFound:
            if self._task_present():
                return self._go_unreachable("管道缺席但任务在册")
            self._state = "degraded"                # 从未安装:单次确认即降级
            self._audit_event(EV_SENTINEL_DEGRADED,
                              "管道名不存在且计划任务缺失,降级 ISS-0120")
            return False
        except Exception:                           # noqa: BLE001
            return self._go_unreachable("连接失败")
        if not self._verifier(session):
            self._audit_event(EV_SENTINEL_VERIFY_FAILED,
                              "PID/镜像/完整性级任一不符,按冻结处理")
            session.close()
            return self._go_unreachable("身份核验失败")
        try:
            self._apply_frame(session.recv())       # 首帧=当前旗
        except Exception:                           # noqa: BLE001
            session.close()
            return self._go_unreachable("首帧读取失败")
        self._state = "connected"
        self._retries = 0
        self._session = session
        if self._local_frozen() and not self._flag:
            self.report_freeze("哨兵重启丢旗,本地冻结态对齐复旗")
        return True

    def serve(self) -> None:
        """长连订阅读循环(推送复位生效点):断开即落 unreachable(fail-closed)。"""
        session = self._session
        if session is None:
            return
        try:
            while not self._stop.is_set():
                self._apply_frame(session.recv())
        except Exception:                           # noqa: BLE001
            pass                                    # 断开=本轮终
        finally:
            session.close()
            self._session = None
        self._go_unreachable("连接中断")

    def connect_once(self) -> bool:
        """单轮连接周期=握手+服役(读循环至断开)。返回 True=握手成功。"""
        if not self.handshake():
            return False
        self.serve()
        return True

    def _go_unreachable(self, why: str) -> bool:
        if self._state != "unreachable":
            self._audit_event(EV_SENTINEL_UNREACHABLE, why)
        self._state = "unreachable"
        return False

    def run(self) -> None:
        """重连主循环:降级即收口(不反复重试);其余退避 1/2/5s 封顶。"""
        while not self._stop.is_set():
            self.connect_once()
            if self._state == "degraded":
                return
            self._retries += 1
            self._sleep(self._backoff[min(self._retries - 1,
                                          len(self._backoff) - 1)])

    def start(self) -> None:
        self._thread = threading.Thread(target=self.run, daemon=True,
                                        name="deskpilot-sentinel-client")
        self._thread.start()

    def stop(self) -> None:
        self._stop.set()


def build_daemon_client(audit=None, on_unfreeze=None,
                        local_frozen=None) -> SentinelClient | None:
    """生产装配(详设 §5):仅冻结 exe 形态构建(源码形态身份核验无
    发布路径可钉,整体降级 ISS-0120 现状语义)。"""
    if not getattr(sys, "frozen", False):
        return None
    return SentinelClient(audit=audit, on_unfreeze=on_unfreeze,
                          local_frozen=local_frozen)
