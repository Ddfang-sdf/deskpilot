"""REQ-013 S1 冻结哨兵(deskpilot --sentinel,SYSTEM 计划任务登录拉起)。

职责(功能设计 §2.2,代码量预算 <400 行——管理员权限代码必须可通读):
- 内存持旗(冻结标志唯一权威,零持久化,不落任何用户可写介质);
- 双管道服务:公共管(query/report+订阅推送,已认证用户可连)与
  解冻管(unfreeze 单指令,ACL 仅 SYSTEM+Administrators);
- 冻结边沿 WTS 代拉冻结卡进用户会话(穿刺 11 实证链),卡死守护重拉;
- 事件审计落管理员独占目录(install.ps1 建目录+收紧 ACL)。
协议无解冻指令:解冻事件只来自卡的物理点击经解冻管上行(UIPI 保真)。
零输入钩子/零拦截(ISS-0122 红线);一切异常 fail-open 向人类。
"""

from __future__ import annotations

import json
import os
import sys
import threading
import time
from datetime import datetime
from pathlib import Path

from . import (CMDS_PUBLIC, MAX_MESSAGE, MSG_FIELDS, PIPE_PUBLIC,
               PIPE_UNFREEZE)
from ..audit_events import (EV_SENTINEL_CARD_SPAWN, EV_SENTINEL_FLAG,
                            EV_SENTINEL_MSG_DISCARDED)

AUDIT_DIR = Path(os.environ.get("ProgramFiles", r"C:\Program Files")) \
    / "DeskPilot" / "sentinel-audit"     # 管理员独占(install.ps1 收紧 ACL)
CARD_BACKOFF = (1.0, 2.0, 5.0)           # 卡守护重拉退避(防风暴)


class SentinelAudit:
    """哨兵事件审计:管理员独占目录 JSONL;写失败静默(人类 fail-open,
    审计故障不得影响持旗/解冻)。"""

    def __init__(self, audit_dir: Path | str | None = None):
        self._dir = Path(audit_dir) if audit_dir else AUDIT_DIR

    def record_event(self, event: str, detail: str = "") -> None:
        try:
            self._dir.mkdir(parents=True, exist_ok=True)
            line = json.dumps({"timestamp": datetime.now().astimezone()
                               .isoformat(), "event": event, "detail": detail},
                              ensure_ascii=False)
            with open(self._dir / "sentinel.jsonl", "a", encoding="utf-8") as f:
                f.write(line + "\n")
        except OSError:
            pass


class FlagMachine:
    """持旗状态机(详设 §3.1):未冻结→report(true)→冻结→卡上行 unfreeze→
    未冻结;重复 report 幂等(不重复拉卡/推送);旗纯内存,本对象即唯一权威。"""

    def __init__(self):
        self._frozen = False
        self._source = ""
        self._ts = ""
        self._lock = threading.Lock()
        self._subscribers: list = []       # 订阅会话(长连推送)
        self.on_freeze_edge = None         # 卡拉起回调(装配注入)

    @property
    def frozen(self) -> bool:
        return self._frozen

    def frame(self) -> dict:
        with self._lock:
            return {"frozen": self._frozen, "source": self._source,
                    "ts": self._ts}

    def subscribe(self, fn) -> None:
        """新订阅会话接入:登记并立即推送当前旗(首帧,详设 §3.1 行为表)。"""
        with self._lock:
            self._subscribers.append(fn)
        fn(self.frame())

    def _push(self) -> None:
        with self._lock:
            subs = list(self._subscribers)
        frame = self.frame()
        for fn in subs:
            try:
                fn(frame)
            except Exception:                       # noqa: BLE001
                with self._lock:                    # 死会话摘除
                    if fn in self._subscribers:
                        self._subscribers.remove(fn)

    def report(self, frozen: bool, source: str, ts: str) -> bool:
        """冻结上报:仅 true 落旗(协议无解冻翻转);幂等。返回是否翻转。"""
        with self._lock:
            if not frozen or self._frozen:
                return False
            self._frozen, self._source, self._ts = True, source, ts
        if self.on_freeze_edge is not None:         # 冻结边沿:拉起卡
            try:
                self.on_freeze_edge()
            except Exception:                       # noqa: BLE001
                pass                                # 卡失败不损旗
        self._push()
        return True

    def unfreeze(self) -> bool:
        """解冻落旗:唯一来源=卡点击经解冻管上行。返回是否翻转。"""
        with self._lock:
            if not self._frozen:
                return False
            self._frozen = False
        self._push()
        return True


def parse_message(data: bytes) -> dict | None:
    """严格解析:JSON 对象+字段白名单+指令集;任何不符返回 None(丢弃)。"""
    if not data or len(data) > MAX_MESSAGE:
        return None
    try:
        msg = json.loads(data.decode("utf-8"))
    except (UnicodeDecodeError, ValueError):
        return None
    if not isinstance(msg, dict) or not set(msg) <= MSG_FIELDS:
        return None
    if msg.get("cmd") not in CMDS_PUBLIC | {"unfreeze"}:
        return None
    if "frozen" in msg and not isinstance(msg["frozen"], bool):
        return None
    for k in ("source", "ts"):
        if k in msg and not isinstance(msg[k], str):
            return None
    return msg


def handle_message(machine: FlagMachine, data: bytes,
                   audit: SentinelAudit) -> bytes | None:
    """公共管单条消息处理:畸形/超长/越权指令→丢弃+审计(连接不断,旗不变);
    query→当前旗帧;report(true)→落旗+确认。返回应答字节(None=无应答)。"""
    msg = parse_message(data)
    if (msg is None or msg["cmd"] not in CMDS_PUBLIC
            or (msg["cmd"] == "report" and msg.get("frozen") is not True)):
        audit.record_event(EV_SENTINEL_MSG_DISCARDED,
                           repr(bytes(data[:64])) if data else "empty")
        return None
    if msg["cmd"] == "query":
        return json.dumps(machine.frame()).encode("utf-8")
    if machine.report(True, msg.get("source", ""), msg.get("ts", "")):
        audit.record_event(EV_SENTINEL_FLAG, "frozen=true")
    return b'{"ok": true}'


# ---------- 管道 ACL(详设 §4:公共管已认证用户/解冻管仅管理员) ----------
def _pipe_security(sids: tuple[str, ...]):
    """构造限定 SID 集合可读写的管道 SECURITY_ATTRIBUTES(pywin32)。"""
    import win32file
    import win32security as ws
    dacl = ws.ACL()
    for sid in sids:
        dacl.AddAccessAllowedAce(ws.ACL_REVISION, win32file.GENERIC_READ
                                 | win32file.GENERIC_WRITE,
                                 ws.ConvertStringSidToSid(sid))
    sd = ws.SECURITY_DESCRIPTOR()
    sd.SetSecurityDescriptorDacl(1, dacl, 0)
    sa = ws.SECURITY_ATTRIBUTES()
    sa.SECURITY_DESCRIPTOR = sd
    return sa


def public_pipe_security():
    """公共管 ACL:已认证用户(S-1-5-11)可读写(daemon 中权限须能连)。"""
    return _pipe_security(("S-1-5-11",))


def unfreeze_pipe_security():
    """解冻管 ACL:仅 SYSTEM+Administrators(中权限连接即拒=准入防线)。"""
    return _pipe_security(("S-1-5-18", "S-1-5-32-544"))


# ---------- 管道服务(消息模式;超长包 ERROR_MORE_DATA 读完整条丢弃) ----------
def _read_message(handle) -> bytes | None:
    """读一条消息;超长读完丢弃返回 None;断开抛 EOFError。"""
    import pywintypes
    import win32file
    chunks = []
    while True:
        try:
            _, data = win32file.ReadFile(handle, MAX_MESSAGE)
            chunks.append(data)
            break
        except pywintypes.error as e:
            if e.winerror == 234:                   # ERROR_MORE_DATA:超长
                continue                            # 读完即弃
            raise EOFError(str(e)) from e
    data = b"".join(chunks)
    return data if len(data) <= MAX_MESSAGE else None


def _write_message(handle, payload: bytes) -> None:
    import win32file
    win32file.WriteFile(handle, payload)


def _close_quiet(handle) -> None:
    try:
        import win32pipe
        win32pipe.DisconnectNamedPipe(handle)
    except Exception:                               # noqa: BLE001
        pass
    try:
        handle.Close()
    except Exception:                               # noqa: BLE001
        pass


def _make_pipe(name: str, security):
    import win32pipe
    return win32pipe.CreateNamedPipe(
        name, win32pipe.PIPE_ACCESS_DUPLEX,
        win32pipe.PIPE_TYPE_MESSAGE | win32pipe.PIPE_WAIT,
        win32pipe.PIPE_UNLIMITED_INSTANCES, MAX_MESSAGE, MAX_MESSAGE,
        0, security)


def _serve_public(machine: FlagMachine, audit: SentinelAudit,
                  stop: threading.Event) -> None:
    """公共管监听循环:每连接一个会话线程;首帧推送+长连订阅。"""
    import win32pipe
    while not stop.is_set():
        handle = _make_pipe(PIPE_PUBLIC, public_pipe_security())
        try:
            win32pipe.ConnectNamedPipe(handle, None)
        except Exception:                           # noqa: BLE001
            _close_quiet(handle)
            continue
        threading.Thread(target=_public_session,
                         args=(handle, machine, audit),
                         daemon=True).start()


def _public_session(handle, machine: FlagMachine,
                    audit: SentinelAudit) -> None:
    wlock = threading.Lock()

    def push(frame: dict) -> None:
        with wlock:
            _write_message(handle, json.dumps(frame).encode("utf-8"))

    machine.subscribe(push)                         # 首帧即当前旗
    try:
        while True:
            data = _read_message(handle)
            reply = None if data is None else handle_message(
                machine, data, audit)
            if data is None:
                audit.record_event(EV_SENTINEL_MSG_DISCARDED, "oversized")
            if reply is not None:
                with wlock:
                    _write_message(handle, reply)
    except Exception:                               # noqa: BLE001
        pass                                        # 断开=会话终(fail-open)
    finally:
        with machine._lock:
            if push in machine._subscribers:
                machine._subscribers.remove(push)
        _close_quiet(handle)


def _serve_unfreeze(machine: FlagMachine, audit: SentinelAudit,
                    stop: threading.Event) -> None:
    """解冻管监听循环(仅 SYSTEM+Administrators 可连):单指令 unfreeze。"""
    import win32pipe
    while not stop.is_set():
        handle = _make_pipe(PIPE_UNFREEZE, unfreeze_pipe_security())
        try:
            win32pipe.ConnectNamedPipe(handle, None)
            data = _read_message(handle)
            msg = parse_message(data) if data is not None else None
            if msg is not None and msg["cmd"] == "unfreeze":
                if machine.unfreeze():
                    audit.record_event(EV_SENTINEL_FLAG, "frozen=false(card)")
            else:
                audit.record_event(EV_SENTINEL_MSG_DISCARDED, "unfreeze-pipe")
        except Exception:                           # noqa: BLE001
            pass
        finally:
            _close_quiet(handle)


# ---------- 卡拉起(WTS 代拉,穿刺 11 实证链) ----------
def spawn_card() -> bool:
    """以活动控制台会话用户的链接受限令牌提升副本,在用户桌面拉起
    冻结卡(--freeze-card);失败返回 False(fail-open:不损旗)。
    WTS 代拉实证链(穿刺 11):WTSQueryUserToken→TokenLinkedToken→
    CreateProcessAsUser(winsta0\\default)。"""
    import win32con
    import win32process
    import win32security as ws
    import win32ts
    try:
        htok = win32ts.WTSQueryUserToken(
            win32ts.WTSGetActiveConsoleSessionId())
        try:
            linked = ws.GetTokenInformation(htok, ws.TokenLinkedToken)
        except Exception:                           # noqa: BLE001
            linked = None                           # 无链接令牌用主令牌
        si = win32process.STARTUPINFO()
        si.lpDesktop = "winsta0\\default"
        if getattr(sys, "frozen", False):
            cmd = f'"{sys.executable}" --freeze-card'
        else:
            cmd = f'"{sys.executable}" -m deskpilot --freeze-card'
        hp, ht, _pid, _tid = win32process.CreateProcessAsUser(
            linked or htok, None, cmd, None, None, False,
            win32con.CREATE_UNICODE_ENVIRONMENT, None, None, si)
        hp.Close()
        ht.Close()
        return True
    except Exception:                               # noqa: BLE001
        return False


class CardGuardian:
    """卡守护(详设 §3.1 卡拉起策略):冻结边沿拉起一次;运行期仍冻结且
    卡不在(标题不可寻)则退避重拉。spawn/card_alive 为末端缝。"""

    def __init__(self, machine: FlagMachine, audit: SentinelAudit,
                 spawn=spawn_card, card_alive=None, sleep=time.sleep):
        self._machine = machine
        self._audit = audit
        self._spawn = spawn
        self._alive = card_alive or _default_card_alive
        self._sleep = sleep
        self._stop = threading.Event()

    def on_freeze_edge(self) -> None:
        if not self._alive():
            if self._spawn():
                self._audit.record_event(EV_SENTINEL_CARD_SPAWN, "edge")

    def run(self) -> None:
        attempt = 0
        while not self._stop.wait(1.0):
            if not self._machine.frozen or self._alive():
                attempt = 0
                continue
            if self._spawn():
                self._audit.record_event(EV_SENTINEL_CARD_SPAWN, "guardian")
                attempt = 0
            else:
                self._sleep(CARD_BACKOFF[min(attempt, len(CARD_BACKOFF) - 1)])
                attempt += 1

    def stop(self) -> None:
        self._stop.set()


def _default_card_alive() -> bool:
    """卡存活探测:按卡窗口标题寻窗(零 IPC 下行,只读窗口列表)。"""
    import ctypes
    found = []

    @ctypes.WINFUNCTYPE(ctypes.c_bool, ctypes.c_void_p, ctypes.c_void_p)
    def _cb(hwnd, _lp):
        buf = ctypes.create_unicode_buffer(256)
        ctypes.windll.user32.GetWindowTextW(hwnd, buf, 256)
        if buf.value.startswith("DeskPilotFreezeCard"):
            found.append(hwnd)
            return False
        return True
    ctypes.windll.user32.EnumWindows(_cb, None)
    return bool(found)


def sentinel_main(argv: list[str] | None = None) -> int:
    """哨兵入口(--sentinel):持旗+双管道服务+卡守护,事件驱动常驻。"""
    argv = argv or []
    audit_dir = (argv[argv.index("--audit-dir") + 1]
                 if "--audit-dir" in argv
                 and argv.index("--audit-dir") + 1 < len(argv) else None)
    machine = FlagMachine()
    audit = SentinelAudit(audit_dir)
    guardian = CardGuardian(machine, audit)
    machine.on_freeze_edge = guardian.on_freeze_edge
    stop = threading.Event()
    for target in (_serve_public, _serve_unfreeze):
        threading.Thread(target=target, args=(machine, audit, stop),
                         daemon=True).start()
    threading.Thread(target=guardian.run, daemon=True).start()
    try:
        while True:                                 # 事件驱动,零轮询
            time.sleep(3600)
    except KeyboardInterrupt:
        guardian.stop()
        stop.set()
        return 0


if __name__ == "__main__":                          # pragma: no cover
    raise SystemExit(sentinel_main(sys.argv[1:]))
