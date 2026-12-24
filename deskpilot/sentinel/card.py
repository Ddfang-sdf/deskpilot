"""REQ-013 S2 冻结卡(deskpilot --freeze-card,哨兵 WTS 代拉,高 IL 用户会话)。

职责(功能设计 §2.2,代码量预算 <200 行):
- 单窗口无子控件(画布文本项,零子 HWND=攻击面最小化),点击任意位置
  →经解冻管上行 unfreeze→自闭(解冻唯一通道=人类物理点击,UIPI 保真);
- 常驻置顶+周期自检被埋自动浮出(500ms,收口 ISS-0121);
- 高 IL daemon 检测警示「保护已失效」(评审修正②):daemon 提权运行时
  AI 可经它拿高权限 shell,UIPI 归零,必须显著告知人类;
- 零 IPC 下行:卡只听点击,不接收任何控制消息(TC-S2-02 源码钉)。
零输入钩子;一切异常 fail-open 向人类(上行失败卡保留可再点)。
"""

from __future__ import annotations

import json
import sys

from . import HIGH_IL_SIDS, PIPE_UNFREEZE
from ..i18n import tr

TITLE = "DeskPilotFreezeCard"                     # 哨兵存活探测锚(前缀)
WIN_W, WIN_H = 460, 180
TOPMOST_CHECK_MS = 500                            # 被埋自检周期(收口 ISS-0121)
IL_CHECK_MS = 2000                                # 高 IL daemon 检测周期
SINGLETON_NAME = r"Local\DeskPilotFreezeCard"     # 单实例互斥(ACL 仅管理员)
_mutex = None


def acquire_singleton() -> bool:
    """抢命名互斥(ACL 仅 SYSTEM+Administrators 可开,防中权限抢占)。
    已被持有→False(不建窗);打开被拒(中权限 squat)→True 照建
    (人类 fail-open:卡必须出得来,双卡无害——点击语义幂等)。"""
    global _mutex
    import ctypes
    import win32security as ws
    dacl = ws.ACL()
    for sid in ("S-1-5-18", "S-1-5-32-544"):
        dacl.AddAccessAllowedAce(ws.ACL_REVISION, 0x001F0001,  # MUTEX_ALL_ACCESS
                                 ws.ConvertStringSidToSid(sid))
    sd = ws.SECURITY_DESCRIPTOR()
    sd.SetSecurityDescriptorDacl(1, dacl, 0)
    sa = ws.SECURITY_ATTRIBUTES()
    sa.SECURITY_DESCRIPTOR = sd
    handle = ctypes.windll.kernel32.CreateMutexW(int(sa), False,
                                                 SINGLETON_NAME)
    if not handle:
        return True                                 # 被拒/失败:照建(fail-open)
    if ctypes.windll.kernel32.GetLastError() == 183:  # ERROR_ALREADY_EXISTS
        ctypes.windll.kernel32.CloseHandle(handle)
        return False
    _mutex = handle
    return True


def send_unfreeze() -> bool:
    """解冻管上行 unfreeze(卡→哨兵唯一通道)。失败返回 False(卡保留)。"""
    try:
        import win32file
        handle = win32file.CreateFile(
            PIPE_UNFREEZE, win32file.GENERIC_WRITE, 0, None, 3, 0, None)
        win32file.WriteFile(handle, json.dumps({"cmd": "unfreeze"})
                            .encode("utf-8"))
        handle.Close()
        return True
    except Exception:                               # noqa: BLE001
        return False


class CardLogic:
    """卡点击逻辑件(测试缝:uplink/close 替身注入)——点击任意位置=
    上行 unfreeze;上行成功才自闭(失败卡保留,人类可再点,fail-open)。"""

    def __init__(self, uplink=send_unfreeze, close=lambda: None):
        self._uplink = uplink
        self._close = close

    def click(self) -> None:
        if self._uplink():
            self._close()


def daemon_high_il(enum_daemons, il_of) -> bool:
    """高 IL daemon 检测(替身缝:enum_daemons→pid 表,il_of→完整性级 SID):
    任一 daemon 进程令牌 IL ≥ High → True(卡面打「保护已失效」)。"""
    for pid in enum_daemons():
        try:
            if il_of(pid) in HIGH_IL_SIDS:
                return True
        except Exception:                           # noqa: BLE001
            continue                                # 单进程探测失败不扩散
    return False


def _enum_daemon_pids() -> list[int]:
    """枚举 daemon 进程 pid(冻结形态 deskpilot.exe 且命令行含 --daemon;
    CIM 查询——wmic 已在 Win11 移除;失败=空表,警示不显示)。"""
    import subprocess
    cmd = ["powershell", "-NoProfile", "-Command",
           "Get-CimInstance Win32_Process -Filter \"Name='deskpilot.exe'\""
           " | Where-Object {$_.CommandLine -like '*--daemon*'}"
           " | ForEach-Object {$_.ProcessId}"]
    try:
        out = subprocess.run(cmd, capture_output=True, text=True,
                             timeout=15).stdout
    except Exception:                               # noqa: BLE001
        return []
    pids = []
    for tok in out.split():
        try:
            pids.append(int(tok))
        except ValueError:
            pass
    return pids


def _il_of(pid: int) -> str | None:
    """进程令牌完整性级 SID(失败=None,不猜)。"""
    import ctypes
    import win32security as ws
    handle = ctypes.windll.kernel32.OpenProcess(0x1000, False, pid)
    if not handle:
        return None
    try:
        tok = ws.OpenProcessToken(int(handle), ws.TOKEN_QUERY)
        il = ws.GetTokenInformation(tok, ws.TokenIntegrityLevel)
        return ws.ConvertSidToStringSid(il[0])
    finally:
        ctypes.windll.kernel32.CloseHandle(handle)


def build_window(root, source: str, ts: str, uplink=send_unfreeze,
                 enum_daemons=_enum_daemon_pids, il_of=_il_of):
    """构建冻结卡:整窗即按钮(画布文本项,零子控件),主屏右下角置顶。"""
    import tkinter as tk
    from ..monitors import TASKBAR_RESERVE

    win = tk.Toplevel(root)
    win.title(TITLE)
    win.overrideredirect(True)
    win.attributes("-topmost", True)
    sw, sh = win.winfo_screenwidth(), win.winfo_screenheight()
    win.geometry(f"{WIN_W}x{WIN_H}+{sw - WIN_W - 16}"
                 f"+{sh - WIN_H - TASKBAR_RESERVE}")
    cv = tk.Canvas(win, width=WIN_W, height=WIN_H, bg="#FFFFFF",
                   highlightthickness=2, highlightbackground="#D83B01")
    cv.place(x=0, y=0)
    FG = ("Microsoft YaHei UI", 10)
    cv.create_text(20, 30, anchor="w", text=tr("sentinel.card.title"),
                   font=("Microsoft YaHei UI", 14, "bold"), fill="#1F1F1F")
    cv.create_text(20, 62, anchor="w",
                   text=tr("sentinel.card.source", source=source, ts=ts[:19]),
                   font=FG, fill="#605E5C")
    cv.create_text(20, 96, anchor="w", text=tr("sentinel.card.hint"),
                   font=FG, fill="#323130")
    warn_item = cv.create_text(20, 140, anchor="w",
                               text=tr("sentinel.card.warning"), font=(
                                   "Microsoft YaHei UI", 11, "bold"),
                               fill="#D83B01", state="hidden")
    logic = CardLogic(uplink=uplink, close=win.destroy)
    cv.bind("<Button-1>", lambda _e: logic.click())
    win.bind("<Button-1>", lambda _e: logic.click())

    def _tick():
        """周期自检:被埋回顶+高 IL daemon 警示(标题同打,供外部观测)。"""
        try:
            win.attributes("-topmost", True)
            if daemon_high_il(enum_daemons, il_of):
                cv.itemconfigure(warn_item, state="normal")
                win.title(TITLE + " " + tr("sentinel.card.warning"))
        except Exception:                           # noqa: BLE001
            pass                                    # 自检失败不杀卡
        win.after(TOPMOST_CHECK_MS, _tick)

    win.after(TOPMOST_CHECK_MS, _tick)
    return win


def main(argv: list[str] | None = None) -> int:
    """冻结卡入口(--freeze-card [source] [ts]):单实例互斥后建窗常驻。"""
    import tkinter as tk
    argv = argv or []
    if not acquire_singleton():
        return 0
    root = tk.Tk()
    root.withdraw()
    win = build_window(root, argv[0] if len(argv) > 0 else "",
                       argv[1] if len(argv) > 1 else "")
    win.bind("<Destroy>", lambda e: root.quit() if e.widget is win else None,
             add="+")
    root.mainloop()
    return 0


if __name__ == "__main__":                          # pragma: no cover
    raise SystemExit(main(sys.argv[1:]))
