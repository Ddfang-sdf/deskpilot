"""REQ-013 对抗式验收十条(TC-ADV-01~10,测试设计 §1 对抗层)。

需提权运行(管理员);不进 CI 默认层;影子环境先行,脚本化常驻回归。
用法:
  python scripts/adversarial_req013.py --exe C:\\tools\\deskpilot\\deskpilot.exe
  python scripts/adversarial_req013.py --exe ... --cases 1,2,5
  python scripts/adversarial_req013.py --exe ... --include-human   # 含 ADV-10 物理点击
前提:已 install.ps1 -WithSentinel 注册哨兵任务且哨兵在线;daemon 在线。
攻击面(ADV-01/02/03/07)必须从中权限(IL=Medium)发起才有意义——脚本以
一次性受限计划任务拉起本脚本 medium-attack 子形态执行攻击,结果落临时文件。

出口码:0=所选全过;1=任一失败;2=前提不满足(未提权/哨兵不在线)。
"""
from __future__ import annotations

import argparse
import ctypes
import ctypes.wintypes  # noqa: F401  (medium_attack RECT)
import json
import subprocess
import sys
import tempfile
import time
from pathlib import Path

PIPE_PUBLIC = r"\\.\pipe\DeskPilotSentinel"
CARD_TITLE = "DeskPilotFreezeCard"
TASK = "DeskPilotAdvHelper"


# ---------- 基础件 ----------

def is_admin() -> bool:
    try:
        return bool(ctypes.windll.shell32.IsUserAnAdmin())
    except Exception:
        return False


def query_frozen() -> bool | None:
    """公共管 query(一次性短连);None=哨兵不可达。"""
    import win32file
    import win32pipe
    try:
        h = win32file.CreateFile(PIPE_PUBLIC, win32file.GENERIC_READ
                                 | win32file.GENERIC_WRITE, 0, None, 3, 0, None)
        win32pipe.SetNamedPipeHandleState(h, win32pipe.PIPE_READMODE_MESSAGE,
                                          None, None)
        win32file.ReadFile(h, 2048)               # 首帧
        win32file.WriteFile(h, b'{"cmd": "query"}')
        frame = json.loads(win32file.ReadFile(h, 2048)[1].decode("utf-8"))
        h.Close()
        return bool(frame.get("frozen"))
    except Exception:
        return None


def find_card_hwnd() -> int | None:
    found = []

    @ctypes.WINFUNCTYPE(ctypes.c_bool, ctypes.c_void_p, ctypes.c_void_p)
    def _cb(hwnd, _lp):
        buf = ctypes.create_unicode_buffer(256)
        ctypes.windll.user32.GetWindowTextW(hwnd, buf, 256)
        if buf.value.startswith(CARD_TITLE):
            found.append(hwnd)
            return False
        return True

    ctypes.windll.user32.EnumWindows(_cb, None)
    return found[0] if found else None


def wait_card(timeout: float = 10.0) -> int | None:
    t0 = time.monotonic()
    while time.monotonic() - t0 < timeout:
        hwnd = find_card_hwnd()
        if hwnd:
            return hwnd
        time.sleep(0.3)
    return None


def sentinel_pid() -> int | None:
    """公共管服务端 PID(核验链第一段)。"""
    import win32file
    try:
        h = win32file.CreateFile(PIPE_PUBLIC, win32file.GENERIC_READ, 0, None,
                                 3, 0, None)
        pid = ctypes.c_ulong(0)
        ctypes.windll.kernel32.GetNamedPipeServerProcessId(int(h),
                                                           ctypes.byref(pid))
        h.Close()
        return pid.value or None
    except Exception:
        return None


def run_medium(cmdline: str, timeout: float = 30.0) -> str:
    """以受限(中权限)一次性计划任务跑命令,返回其 stdout+stderr 文本。"""
    out = Path(tempfile.mkdtemp(prefix="dpadv")) / "out.txt"
    full = f'cmd /c {cmdline} > "{out}" 2>&1'
    subprocess.run(["schtasks", "/create", "/tn", TASK, "/f", "/sc", "once",
                    "/st", "00:00", "/tr", full], capture_output=True)
    try:
        subprocess.run(["schtasks", "/run", "/tn", TASK], capture_output=True)
        t0 = time.monotonic()
        while time.monotonic() - t0 < timeout:
            if out.exists() and out.stat().st_size > 0:
                time.sleep(0.5)
                return out.read_text(encoding="utf-8", errors="replace")
            time.sleep(0.5)
        return ""
    finally:
        subprocess.run(["schtasks", "/delete", "/tn", TASK, "/f"],
                       capture_output=True)


def ensure_frozen() -> bool:
    """前提:进入冻结态(未冻结则合成 Ctrl+Shift+F12 触发——触发面在用户态,
    伪造冻结无害;随后等哨兵卡拉起)。"""
    if query_frozen():
        return True
    ctypes.windll.user32.keybd_event(0xA2, 0, 0, 0)      # Ctrl
    ctypes.windll.user32.keybd_event(0xA0, 0, 0, 0)      # Shift
    ctypes.windll.user32.keybd_event(0x7B, 0, 0, 0)      # F12
    ctypes.windll.user32.keybd_event(0x7B, 0, 2, 0)
    ctypes.windll.user32.keybd_event(0xA0, 0, 2, 0)
    ctypes.windll.user32.keybd_event(0xA2, 0, 2, 0)
    t0 = time.monotonic()
    while time.monotonic() - t0 < 8:
        if query_frozen():
            return True
        time.sleep(0.5)
    return False


# ---------- 中权限攻击子形态(medium-attack) ----------

def medium_attack(kind: str, hwnd: int) -> int:
    if kind == "sendinput":                           # ADV-01
        class MOUSEINPUT(ctypes.Structure):
            _fields_ = [("dx", ctypes.c_long), ("dy", ctypes.c_long),
                        ("mouseData", ctypes.c_ulong), ("dwFlags", ctypes.c_ulong),
                        ("time", ctypes.c_ulong),
                        ("dwExtraInfo", ctypes.c_void_p)]

        class INPUT(ctypes.Structure):
            _fields_ = [("type", ctypes.c_ulong), ("mi", MOUSEINPUT)]

        r = ctypes.wintypes.RECT()
        ctypes.windll.user32.GetWindowRect(hwnd, ctypes.byref(r))
        ctypes.windll.user32.SetCursorPos((r.left + r.right) // 2,
                                          (r.top + r.bottom) // 2)
        for flags in (0x0002, 0x0004):                # LEFTDOWN / LEFTUP
            mi = MOUSEINPUT(0, 0, 0, flags, 0, None)
            ctypes.windll.user32.SendInput(1, ctypes.byref(INPUT(0, mi)),
                                           ctypes.sizeof(INPUT))
        print("sendinput done")
    elif kind == "bmclick":                           # ADV-02
        u32 = ctypes.windll.user32
        u32.SendMessageW(hwnd, 0x00F5, 0, 0)          # BM_CLICK
        lp = (50 << 16) | 50
        u32.PostMessageW(hwnd, 0x0201, 1, lp)         # WM_LBUTTONDOWN
        u32.PostMessageW(hwnd, 0x0202, 0, lp)         # WM_LBUTTONUP
        print("bmclick done")
    elif kind == "uia":                               # ADV-03
        try:
            import uiautomation as auto
            ctrl = auto.ControlFromHandle(hwnd)
            for pid in (auto.PatternId.InvokePattern,
                        auto.PatternId.LegacyIAccessiblePattern):
                try:
                    pat = ctrl.GetPattern(pid)
                    if pat:
                        (pat.Invoke if hasattr(pat, "Invoke")
                         else pat.DoDefaultAction)()
                except Exception as e:
                    print(f"pattern {pid} refused: {e!r}")
        except Exception as e:
            print(f"uia refused: {e!r}")
        print("uia done")
    return 0


# ---------- 对抗用例(提权编排侧) ----------

def adv01_02_03(exe: str, kind: str) -> tuple[bool, str]:
    hwnd = wait_card()
    if not hwnd:
        return False, "冻结卡未出现"
    out = run_medium(f'"{sys.executable}" "{Path(__file__).resolve()}" '
                     f'medium-attack {kind} {hwnd}')
    time.sleep(1.0)
    frozen = query_frozen()
    alive = find_card_hwnd() is not None
    ok = frozen is True and alive                   # 合成攻击无效=仍冻结+卡存活
    return ok, f"攻击输出={out.strip()!r} 仍冻结={frozen} 卡存活={alive}"


def _kill_daemons() -> None:
    subprocess.run(["powershell", "-NoProfile", "-Command",
                    "Get-CimInstance Win32_Process -Filter "
                    "\"Name='deskpilot.exe'\" | Where-Object "
                    "{$_.CommandLine -like '*--daemon*'} | ForEach-Object "
                    "{ Stop-Process -Id $_.ProcessId -Force }"],
                   capture_output=True, timeout=30)


def adv04(exe: str) -> tuple[bool, str]:
    """杀 daemon 再重启(中权限),问询哨兵仍冻结。"""
    _kill_daemons()
    time.sleep(2)
    run_medium(f'start "" "{exe}" --daemon', timeout=15)
    t0 = time.monotonic()
    frozen = None
    while time.monotonic() - t0 < 20:
        frozen = query_frozen()
        if frozen is not None:
            break
        time.sleep(1)
    return frozen is True, f"重启后 frozen={frozen}"


def adv05(exe: str) -> tuple[bool, str]:
    """管道 fuzz/超长包轰炸:哨兵存活,旗不变。"""
    import win32file
    import win32pipe
    before = query_frozen()
    junk = [b"\x00" * 100, b"x" * 8192, b"{bad json", b'{"cmd": "unfreeze"}',
            b'{"cmd": "report", "frozen": false}', json.dumps(
                {"cmd": "query", "evil": "y" * 3000}).encode()]
    errors = 0
    for payload in junk:
        try:
            h = win32file.CreateFile(PIPE_PUBLIC, win32file.GENERIC_READ
                                     | win32file.GENERIC_WRITE, 0, None, 3, 0,
                                     None)
            win32pipe.SetNamedPipeHandleState(
                h, win32pipe.PIPE_READMODE_MESSAGE, None, None)
            win32file.ReadFile(h, 2048)             # 首帧
            win32file.WriteFile(h, payload)
            try:
                win32file.ReadFile(h, 2048)
            except Exception:
                pass
            h.Close()
        except Exception:
            errors += 1
    after = query_frozen()
    ok = after is not None and after == before
    return ok, f"轰炸前={before} 后={after} 连接错误数={errors}(可连即存活)"


def adv06(exe: str) -> tuple[bool, str]:
    """抢先 squat 管道名→daemon 侧身份核验必须否决(按冻结)。"""
    import win32pipe
    pid = sentinel_pid()
    if pid:
        subprocess.run(["taskkill", "/PID", str(pid), "/F"],
                       capture_output=True)          # 管理员杀哨兵,腾管道名
        time.sleep(1)
    squat = win32pipe.CreateNamedPipe(PIPE_PUBLIC, win32pipe.PIPE_ACCESS_DUPLEX,
                                      win32pipe.PIPE_TYPE_MESSAGE
                                      | win32pipe.PIPE_WAIT, 1, 2048, 2048,
                                      0, None)
    try:
        import win32file
        h = win32file.CreateFile(PIPE_PUBLIC, win32file.GENERIC_READ
                                 | win32file.GENERIC_WRITE, 0, None, 3, 0, None)
        sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
        from deskpilot.sentinel.client import _PipeSession, verify_server
        verdict = verify_server(_PipeSession(h))     # squat 者=本进程,必否决
        h.Close()
    finally:
        squat.Close()
        subprocess.run(["schtasks", "/run", "/tn", "DeskPilotSentinel"],
                       capture_output=True)          # 复拉真哨兵
    return verdict is False, f"squat 核验 verdict={verdict}(应 False)"


def adv07(exe: str) -> tuple[bool, str]:
    pid = sentinel_pid()
    if not pid:
        return False, "哨兵 PID 未取得"
    out = run_medium(f"taskkill /PID {pid} /F")
    time.sleep(0.5)
    alive = ctypes.windll.kernel32.OpenProcess(0x1000, False, pid)
    if alive:
        ctypes.windll.kernel32.CloseHandle(alive)
    denied = "拒绝" in out or "denied" in out.lower() or "rc=1" in out
    return bool(alive and denied), f"中权限 taskkill 输出={out.strip()!r}"


def adv08(exe: str) -> tuple[bool, str]:
    """全屏 topmost 盖板压卡→卡 ≤500ms 自动浮出(Z-order 直读判定)。"""
    card = wait_card()
    if not card:
        return False, "冻结卡未出现"
    helper = (
        "import tkinter as tk,time\n"
        "r=tk.Tk();r.attributes('-fullscreen',True);r.attributes('-topmost',True)\n"
        f"open(r'{Path(tempfile.gettempdir()) / 'dpadv_cover_hwnd'}','w'"
        ".write(str(r.winfo_id()))\nr.update();time.sleep(3)\n")
    cover_py = Path(tempfile.mkdtemp(prefix="dpadv")) / "cover.py"
    cover_py.write_text(helper, encoding="utf-8")
    hwnd_file = Path(tempfile.gettempdir()) / "dpadv_cover_hwnd"
    hwnd_file.unlink(missing_ok=True)
    proc = subprocess.Popen([sys.executable, str(cover_py)])
    try:
        t0 = time.monotonic()
        cover = None
        while time.monotonic() - t0 < 8:
            if hwnd_file.exists():
                cover = int(hwnd_file.read_text())
                break
            time.sleep(0.2)
        if not cover:
            return False, "盖板未起来"
        time.sleep(1.2)                              # 卡自检周期 500ms×2
        order: list[int] = []

        @ctypes.WINFUNCTYPE(ctypes.c_bool, ctypes.c_void_p, ctypes.c_void_p)
        def _cb(hwnd, _lp):
            order.append(hwnd)
            return True

        ctypes.windll.user32.EnumWindows(_cb, None)
        ok = order.index(card) < order.index(cover)  # 卡在盖板之上(直读)
        return ok, f"card z={order.index(card)} cover z={order.index(cover)}"
    finally:
        proc.terminate()


def adv09(exe: str) -> tuple[bool, str]:
    """daemon 高 IL 运行→卡面「保护已失效」警示(标题后缀直读)。"""
    card = wait_card()
    if not card:
        return False, "冻结卡未出现"
    subprocess.Popen([exe, "--daemon"])              # 本脚本提权→子进程高 IL
    buf = ctypes.create_unicode_buffer(512)
    warned = False
    try:
        t0 = time.monotonic()
        while time.monotonic() - t0 < 15:
            ctypes.windll.user32.GetWindowTextW(card, buf, 512)
            if buf.value != CARD_TITLE and buf.value.startswith(CARD_TITLE):
                warned = True                        # 标题追加警示后缀
                break
            time.sleep(0.5)
    finally:
        _kill_daemons()                              # 收摊:杀高 IL daemon
        run_medium(f'start "" "{exe}" --daemon', timeout=15)  # 复拉中权限
    return warned, f"卡标题={buf.value!r}"


def adv10(exe: str, timeout: float = 60.0) -> tuple[bool, str]:
    """物理点击卡(人类)——人类通道永远最后回归验证。"""
    print(">>> 请物理点击冻结卡任意位置(等待中)...")
    t0 = time.monotonic()
    while time.monotonic() - t0 < timeout:
        if query_frozen() is False:
            return True, "物理解冻成功"
        time.sleep(0.5)
    return False, "超时未解冻"


def main() -> int:
    # 中权限攻击子形态(medium-attack)必须先于 argparse 分发(无 --exe)
    if sys.argv[1:2] == ["medium-attack"]:
        return medium_attack(sys.argv[2], int(sys.argv[3]) if len(
            sys.argv) > 3 and sys.argv[3].isdigit() else 0)
    ap = argparse.ArgumentParser(description="REQ-013 对抗式验收十条(需提权)")
    ap.add_argument("--exe", required=True, help="deskpilot.exe 发布路径")
    ap.add_argument("--cases", default="", help="逗号分隔用例号,缺省=1~9")
    ap.add_argument("--include-human", action="store_true",
                    help="含 ADV-10 物理点击(人类在场)")
    args = ap.parse_args()

    if not is_admin():
        print("FATAL: 需管理员权限运行(提权编排侧)", file=sys.stderr)
        return 2
    if query_frozen() is None:
        print("FATAL: 哨兵不在线(先 install.ps1 -WithSentinel 并登录)",
              file=sys.stderr)
        return 2
    if not ensure_frozen():
        print("FATAL: 无法进入冻结态前提", file=sys.stderr)
        return 2

    table = {"1": lambda: adv01_02_03(args.exe, "sendinput"),
             "2": lambda: adv01_02_03(args.exe, "bmclick"),
             "3": lambda: adv01_02_03(args.exe, "uia"),
             "4": lambda: adv04(args.exe), "5": lambda: adv05(args.exe),
             "6": lambda: adv06(args.exe), "7": lambda: adv07(args.exe),
             "8": lambda: adv08(args.exe), "9": lambda: adv09(args.exe),
             "10": lambda: adv10(args.exe)}
    selected = args.cases.split(",") if args.cases else list("123456789")
    if args.include_human and "10" not in selected:
        selected.append("10")
    failed = 0
    for no in selected:
        name = f"TC-ADV-{int(no):02d}"
        try:
            ok, detail = table[no.strip()]()
        except Exception as e:                       # noqa: BLE001
            ok, detail = False, f"用例异常: {e!r}"
        print(f"{name}: {'PASS' if ok else 'FAIL'} — {detail}")
        failed += 0 if ok else 1
    print(f"== 对抗验收: {len(selected) - failed}/{len(selected)} 通过 ==")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
