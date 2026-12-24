"""REQ-013 冻结哨兵钉测试族(TC-S1-01~05 / TC-S2-01~03 / TC-S3-01~06 单元
+ TC-A1~A3 装配,测试设计 §1;对抗十条见 scripts/adversarial_req013.py,
需提权,不进 CI 默认层)。

层级:单元(替身缝全在最末端——替身管道会话/替身核验面/替身进程表/
替身解冻管;选择逻辑由真件贯通)+装配(形态/行为钉)。
入口(设计):deskpilot.sentinel.sentinel(S1)/card(S2)/client(S3)、
run_deskpilot.py 与 deskpilot.main 子命令分发、scripts/install.ps1。
断言出处:状态机直出/替身记录直出/SDDL ACE 直读/审计替身记录直出/
源码形态钉直读。

红态预期(施工前):deskpilot.sentinel 包不存在(ImportError 系列)。
"""

from __future__ import annotations

import json
from pathlib import Path
from unittest.mock import Mock

import pytest

ROOT = Path(__file__).resolve().parent.parent


# ---------- 替身(最末端缝) ----------

class FakeSession:
    """替身管道会话(末端缝):recv 依 frames 逐帧吐出,穷尽后 EOF;
    send 记录全部上行消息;close 记录。"""

    def __init__(self, frames=(), recv_error=None):
        self._frames = list(frames)
        self._recv_error = recv_error
        self.sent: list[dict] = []
        self.closed = False

    def recv(self) -> dict:
        if self._recv_error is not None:
            err, self._recv_error = self._recv_error, None
            raise err
        if not self._frames:
            raise EOFError("对端关闭")
        return self._frames.pop(0)

    def send(self, msg: dict) -> None:
        self.sent.append(msg)

    def close(self) -> None:
        self.closed = True


class FakeAudit:
    """审计替身:记录 (event, detail) 对。"""

    def __init__(self):
        self.events: list[tuple[str, str]] = []

    def record_event(self, event: str, detail: str = "") -> None:
        self.events.append((event, detail))

    def names(self) -> list[str]:
        return [e for e, _ in self.events]


def _make_client(session=None, connect_error=None, verifier=lambda s: True,
                 task_present=lambda: True, audit=None, **kw):
    """装配替身客户端(末端缝:connector/verifier/task_present)。"""
    from deskpilot.sentinel import client as cm

    if connect_error is not None:
        def connector():
            raise connect_error
    else:
        holder = {"s": session}

        def connector():
            return holder["s"]
    return cm.SentinelClient(
        connector=connector, verifier=verifier, task_present=task_present,
        audit=audit if audit is not None else FakeAudit(), **kw)


# ---------- TC-S1 哨兵(持旗状态机/协议面) ----------

class TestS1FlagMachine:
    def test_tc_s1_01_flag_lifecycle(self):
        """TC-S1-01:旗状态机主线——未冻结→report(true)→冻结→unfreeze→
        未冻结。断言:状态直出。"""
        from deskpilot.sentinel.sentinel import FlagMachine
        m = FlagMachine()
        assert m.frozen is False
        assert m.report(True, "鼠标甩角", "2026-09-30T10:00:00") is True
        assert m.frozen is True
        assert m.frame()["source"] == "鼠标甩角"
        assert m.unfreeze() is True
        assert m.frozen is False

    def test_tc_s1_02_report_idempotent(self):
        """TC-S1-02:report 幂等——已冻结再 report(true):状态不变,
        零副作用(拉卡计数不增/订阅推送不重复)。断言:状态+拉卡计数直出。"""
        from deskpilot.sentinel.sentinel import FlagMachine
        m = FlagMachine()
        spawns = []
        m.on_freeze_edge = lambda: spawns.append(1)
        pushes = []
        m.subscribe(pushes.append)
        assert m.report(True, "s", "t") is True
        assert m.report(True, "s", "t") is False   # 幂等:无翻转
        assert m.frozen is True
        assert len(spawns) == 1                     # 卡拉起仅一次(直出)
        # 推送:首帧 1 次 + 冻结边沿 1 次;重复 report 不再推
        assert len(pushes) == 2

    def test_tc_s1_03_message_whitelist(self):
        """TC-S1-03:消息白名单——未知字段/未知指令/超长包/畸形 JSON/
        report(false)(协议无解冻)一律丢弃+审计,处理函数不抛(连接不断),
        旗不变。断言:状态+审计记录直出。"""
        from deskpilot.sentinel import MAX_MESSAGE
        from deskpilot.sentinel.sentinel import FlagMachine, handle_message
        from deskpilot.audit_events import EV_SENTINEL_MSG_DISCARDED
        m = FlagMachine()
        audit = FakeAudit()
        bad = [
            b'{"cmd": "query", "evil": 1}',          # 未知字段
            b'{"cmd": "unfreeze"}',                  # 公共管无解冻指令
            b'{"cmd": "report", "frozen": false}',   # 协议无解冻翻转
            b'{"cmd": "report", "frozen": true, "source": 1}',  # 类型错
            b"x" * (MAX_MESSAGE + 1),                # 超长
            b"{not json",                            # 畸形 JSON
            b'[1, 2]',                               # 非对象
        ]
        for data in bad:
            assert handle_message(m, data, audit) is None, data
        assert m.frozen is False                    # 旗不变(直出)
        discards = [e for e in audit.names()
                    if e == EV_SENTINEL_MSG_DISCARDED]
        assert len(discards) == len(bad)            # 逐条审计(直出)
        # 对照组:合法 query/report 正常应答
        reply = json.loads(handle_message(m, b'{"cmd": "query"}', audit))
        assert reply["frozen"] is False
        ok = json.loads(handle_message(
            m, b'{"cmd": "report", "frozen": true, "source": "s", "ts": "t"}',
            audit))
        assert ok["ok"] is True and m.frozen is True

    def test_tc_s1_04_first_frame_push(self):
        """TC-S1-04:首帧订阅推送——新订阅会话接入立即收到当前旗。
        断言:会话记录直出。"""
        from deskpilot.sentinel.sentinel import FlagMachine
        m = FlagMachine()
        m.report(True, "s", "t")
        got = []
        m.subscribe(got.append)
        assert got and got[0]["frozen"] is True     # 首帧即当前旗(直出)

    def test_tc_s1_05_pipe_acls(self):
        """TC-S1-05:管道 ACL——公共管=已认证用户可读写;
        解冻管=仅 SYSTEM+Administrators。断言:DACL ACE SID 直读。"""
        win32security = pytest.importorskip("win32security")
        from deskpilot.sentinel import sentinel as s1

        def ace_sids(sa):
            dacl = sa.SECURITY_DESCRIPTOR.GetSecurityDescriptorDacl()
            return {win32security.ConvertSidToStringSid(
                dacl.GetAce(i)[2]) for i in range(dacl.GetAceCount())}

        pub = ace_sids(s1.public_pipe_security())
        assert "S-1-5-11" in pub                    # 已认证用户(直读)
        priv = ace_sids(s1.unfreeze_pipe_security())
        assert priv <= {"S-1-5-18", "S-1-5-32-544"}  # SYSTEM+Administrators
        assert "S-1-5-11" not in priv               # 中权限准入即拒(直读)


# ---------- TC-S2 冻结卡(逻辑件,替身缝) ----------

class TestS2Card:
    def test_tc_s2_01_click_uplink_close(self):
        """TC-S2-01:卡点击上行——点击→unfreeze 经替身解冻管上行→自闭;
        上行失败不自闭(人类 fail-open:卡留着可再点)。
        断言:替身发送记录直出。"""
        from deskpilot.sentinel.card import CardLogic
        sent, closed = [], []
        logic = CardLogic(uplink=lambda: sent.append("unfreeze") or True,
                          close=lambda: closed.append(1))
        logic.click()
        assert sent == ["unfreeze"]                 # 上行(直出)
        assert closed == [1]                        # 自闭(直出)
        # 上行失败:卡保留(人类可再点,fail-open)
        sent2, closed2 = [], []
        logic2 = CardLogic(uplink=lambda: sent2.append(1) and False,
                           close=lambda: closed2.append(1))
        logic2.click()
        assert sent2 and closed2 == []

    def test_tc_s2_02_card_zero_downlink(self):
        """TC-S2-02:卡零下行——消息面直读:无任何接收控制消息的通道
        (无管道读/无 socket 收/无服务端监听)。断言:源码钉。"""
        src = (ROOT / "deskpilot" / "sentinel" / "card.py").read_text(
            encoding="utf-8")
        for forbidden in ("ReadFile", "recv(", "ConnectNamedPipe",
                          "accept(", "socket"):
            assert forbidden not in src, f"卡存在下行通道: {forbidden}"

    def test_tc_s2_03_high_il_daemon_warning(self):
        """TC-S2-03:高 IL daemon 警示——替身进程表(daemon High IL)
        →警示判定真;Medium IL→假。断言:替身进程表直出。"""
        from deskpilot.sentinel.card import daemon_high_il
        high = daemon_high_il(enum_daemons=lambda: [1234],
                              il_of=lambda pid: "S-1-16-12288")
        assert high is True                         # High IL(直出)
        medium = daemon_high_il(enum_daemons=lambda: [1234],
                                il_of=lambda pid: "S-1-16-8192")
        assert medium is False
        dead = daemon_high_il(enum_daemons=lambda: [1234],
                              il_of=lambda pid: None)   # 进程已死
        assert dead is False


# ---------- TC-S3 daemon 哨兵客户端 ----------

class TestS3Client:
    def test_tc_s3_01_path_unfrozen(self):
        """TC-S3-01:双路径·未冻结应答——替身哨兵首帧 frozen=false →
        正常放行;冻结翻转经 report 上行。断言:客户端状态+替身发送直出。"""
        session = FakeSession(frames=[{"frozen": False}])
        c = _make_client(session=session)
        assert c.handshake() is True
        assert c.state == "connected"
        assert c.frozen_effective() is False        # 路径二:放行(直出)
        c.report_freeze("热键 Ctrl+Shift+F12")
        assert session.sent[-1]["cmd"] == "report"
        assert session.sent[-1]["frozen"] is True

    def test_tc_s3_02_path_frozen(self):
        """TC-S3-02:双路径·冻结应答——首帧 frozen=true → 冻结态起跑;
        推送 true→false 边沿触发复位回调(推送复位)。
        断言:状态+复位回调计数直出。"""
        resets = []
        session = FakeSession(frames=[{"frozen": True}, {"frozen": False}])
        c = _make_client(session=session,
                         on_unfreeze=lambda: resets.append(1))
        assert c.handshake() is True
        assert c.frozen_effective() is True         # 冻结态起跑(直出)
        c.serve()                                   # 消费推送帧至断开
        assert resets == [1]                        # 推送复位恰一次(直出)
        assert c.frozen_effective() is True         # 断连→按冻结(直出)

    def test_tc_s3_02b_reconcile_after_sentinel_restart(self):
        """TC-S3-02 补格:哨兵重启丢旗——daemon 本地仍冻结,首帧 false
        →客户端补报 report(true) 复旗,不触发复位。断言:替身发送直出。"""
        resets = []
        session = FakeSession(frames=[{"frozen": False}])
        c = _make_client(session=session, local_frozen=lambda: True,
                         on_unfreeze=lambda: resets.append(1))
        assert c.handshake() is True
        assert any(m.get("cmd") == "report" and m.get("frozen") is True
                   for m in session.sent)           # 复旗上报(直出)
        assert resets == []                         # 本地冻结不被静默冲掉

    def test_tc_s3_03_unreachable_backoff(self):
        """TC-S3-03:双路径·不可达(曾连后断)——替身哨兵中途死 →
        按冻结+退避重连(1/2/5s 封顶)。断言:重连时刻序列直出。"""
        from deskpilot.sentinel import client as cm
        session = FakeSession(frames=[{"frozen": False}],
                              recv_error=EOFError("哨兵死"))
        c = _make_client(session=session)
        assert c.connect_once() is False
        assert c.state == "unreachable"
        assert c.frozen_effective() is True         # fail-closed(直出)
        # 退避序列:换固定失败的 connector,sleep 缝记 4 轮后停
        def dead():
            raise cm.PipeError("down")
        c._connector = dead
        sleeps: list[float] = []

        def fake_sleep(d):
            sleeps.append(d)
            if len(sleeps) >= 4:
                c.stop()
        c._sleep = fake_sleep
        c.run()
        assert sleeps == [1.0, 2.0, 5.0, 5.0]       # 退避封顶序列(直出)

    def test_tc_s3_04_degrade_never_installed(self):
        """TC-S3-04:降级·从未安装——管道名不存在且计划任务缺失 →
        单次确认后降级 ISS-0120,不反复重试。断言:审计+重试计数直出。"""
        from deskpilot.sentinel import client as cm
        audit = FakeAudit()
        c = _make_client(connect_error=cm.PipeNotFound("无此管道"),
                         task_present=lambda: False, audit=audit)
        sleeps: list[float] = []
        c._sleep = sleeps.append
        c.run()                                     # 应直接收口返回
        from deskpilot.audit_events import EV_SENTINEL_DEGRADED
        assert c.state == "degraded"
        assert c.frozen_effective() is False        # 降级=ISS-0120 现状
        assert c.retries == 0                       # 零重试(直出)
        assert sleeps == []
        assert EV_SENTINEL_DEGRADED in audit.names()

    def test_tc_s3_05_verify_accept(self):
        """TC-S3-05:身份核验全符——替身核验面(PID/镜像/IL 全正)→
        信任应答。断言:核验记录直出。"""
        seen = []
        session = FakeSession(frames=[{"frozen": False}])
        audit = FakeAudit()
        c = _make_client(session=session,
                         verifier=lambda s: seen.append(s) or True,
                         audit=audit)
        assert c.handshake() is True
        assert seen == [session]                    # 核验经手真会话(直出)
        from deskpilot.audit_events import EV_SENTINEL_VERIFY_FAILED
        assert EV_SENTINEL_VERIFY_FAILED not in audit.names()

    @pytest.mark.parametrize("case", ["pid", "image", "il"])
    def test_tc_s3_06_verify_reject(self, case):
        """TC-S3-06:身份核验三格否决——PID 伪/镜像非 deskpilot/IL 非
        SYSTEM 各一格(替身核验面否决),每格都按冻结+审计告警。
        断言:核验记录+客户端状态直出。"""
        session = FakeSession(frames=[{"frozen": False}])
        audit = FakeAudit()
        c = _make_client(session=session,
                         verifier=lambda s: False,   # 三格之一否决
                         audit=audit)
        assert c.handshake() is False
        assert c.frozen_effective() is True         # 按冻结(直出)
        from deskpilot.audit_events import EV_SENTINEL_VERIFY_FAILED
        assert EV_SENTINEL_VERIFY_FAILED in audit.names()
        assert session.closed is True               # 伪连接即断(直出)


# ---------- TC-A 装配/形态层 ----------

class TestAssembly:
    def test_tc_a0_line_budget(self):
        """REQ-013 红线形态钉:哨兵 <400 行、卡 <200 行(管理员/SYSTEM
        代码必须可人工通读,需求分析 §3.6)。断言:行数直出。"""
        base = ROOT / "deskpilot" / "sentinel"
        s1 = len((base / "sentinel.py").read_text(
            encoding="utf-8").splitlines())
        s2 = len((base / "card.py").read_text(
            encoding="utf-8").splitlines())
        assert s1 < 400, f"哨兵 {s1} 行超预算(直出)"
        assert s2 < 200, f"卡 {s2} 行超预算(直出)"

    def test_tc_a1_subcommand_dispatch(self, monkeypatch):
        """TC-A1:--sentinel / --freeze-card 入口接线钉——冻结入口脚本
        (run_deskpilot.py) 与 python -m deskpilot(main.py) 双通道
        分发到真模块真函数(非空壳:函数存在且被调用)。
        断言:分发命中记录直出 + 源码钉。"""
        import importlib.util
        import sys

        import deskpilot.sentinel.card as card_mod
        import deskpilot.sentinel.sentinel as s1_mod

        calls = []
        monkeypatch.setattr(s1_mod, "sentinel_main",
                            lambda argv=None: calls.append("sentinel") or 0)
        monkeypatch.setattr(card_mod, "main",
                            lambda argv=None: calls.append("card") or 0)

        entry = ROOT / "run_deskpilot.py"
        for argv, mark in ((["deskpilot.exe", "--sentinel"], "sentinel"),
                           (["deskpilot.exe", "--freeze-card"], "card")):
            spec = importlib.util.spec_from_file_location(
                f"entry_{mark}", entry)
            mod = importlib.util.module_from_spec(spec)
            monkeypatch.setattr(sys, "argv", argv)
            with pytest.raises(SystemExit) as ei:
                spec.loader.exec_module(mod)
            assert ei.value.code == 0
        assert calls == ["sentinel", "card"]        # 双通道命中(直出)

        # python -m deskpilot 通道(main() 前置分发,不加载策略)
        import deskpilot.main as dm
        calls.clear()
        for argv, mark in ((["deskpilot", "--sentinel"], "sentinel"),
                           (["deskpilot", "--freeze-card"], "card")):
            monkeypatch.setattr(sys, "argv", argv)
            assert dm.main() == 0
        assert calls == ["sentinel", "card"]

    def test_tc_a2_daemon_assembles_client(self, audit_log, monkeypatch):
        """TC-A2:daemon 装配 S3 非空(R3 纪律)——哨兵在场:estop 外旗缝
        生效(本地未冻结仍按哨兵旗冻结)、冻结翻转上报接线、旧冻结卡让位、
        复位热键降级为召唤(审计);哨兵缺席(builder→None):全链保持
        ISS-0120 现状(降级)。断言:替身客户端记录+estop 状态直出。"""
        import deskpilot.main as m
        from deskpilot.audit_events import EV_SENTINEL_RESET_DEFERRED
        from deskpilot.estop import EstopMonitor
        from deskpilot.freeze_notify import FreezeNotifier
        from .conftest import FakeClock, read_audit

        class FakeClient:
            def __init__(self):
                self.started = False
                self.reports: list[str] = []
                self._flag = True                   # 哨兵旗=冻结

            def start(self):
                self.started = True

            def frozen_effective(self):
                return self._flag

            def report_freeze(self, source):
                self.reports.append(source)

        estop = EstopMonitor(1000, FakeClock(), audit_log)
        old_spawn = Mock(name="old_freeze_dialog_spawn")
        notifier = FreezeNotifier(spawn=old_spawn)
        fake = FakeClient()
        client, reset_handler = m._stage_sentinel(
            estop, notifier, audit_log, builder=lambda e, a: fake)
        assert client is fake                       # 装配非空(直出)
        assert fake.started is True
        assert estop.is_frozen() is True            # 外旗缝生效(直出)
        assert estop.frozen_local() is False        # 本地旗未动(直出)
        estop.on_trigger_hotkey()                   # 冻结翻转上报接线
        assert fake.reports == ["热键 Ctrl+Shift+F12"]
        notifier.on_state_change(True, "x")         # 旧卡让位:不再拉起
        assert old_spawn.call_count == 0
        reset_handler()                             # 复位热键=召唤哨兵卡
        events = [e["event"] for e in read_audit(audit_log._dir)]
        assert EV_SENTINEL_RESET_DEFERRED in events
        # 生产接线形态钉:_stage_dialogs 必须经 _stage_sentinel 装配
        src = (ROOT / "deskpilot" / "main.py").read_text(encoding="utf-8")
        assert "_stage_sentinel(" in src and "reset_handler" in src

    def test_tc_a2b_degraded_keeps_iss0120(self, audit_log):
        """TC-A2 降级亚型:builder→None(哨兵缺席)→ 客户端 None、
        外旗缝不挂、旧冻结卡 spawn 不动(ISS-0120 现状保持)。
        断言:装配产物+estop 状态直出。"""
        import deskpilot.main as m
        from deskpilot.estop import EstopMonitor
        from deskpilot.freeze_notify import FreezeNotifier
        from .conftest import FakeClock

        estop = EstopMonitor(1000, FakeClock(), audit_log)
        notifier = FreezeNotifier(spawn=lambda s, t: "SPAWNED")
        client, reset_handler = m._stage_sentinel(
            estop, notifier, audit_log, builder=lambda e, a: None)
        assert client is None and reset_handler is None
        assert estop.is_frozen() is False           # 外旗缝缺席(直出)
        assert notifier._spawn("s", "t") == "SPAWNED"   # 旧卡通道保持

    def test_tc_a3_install_ps1_task(self):
        """TC-A3:install.ps1 任务注册钉(形态)——DeskPilotSentinel 任务
        含 SYSTEM/onlogon/HIGHEST 三要素+卸载摘除+管理员独占审计目录
        (ACL 收紧)。断言:源码文本直读。"""
        src = (ROOT / "scripts" / "install.ps1").read_text(encoding="utf-8")
        low = src.lower()
        assert "deskpilotsentinel" in low
        assert "system" in low                      # /ru SYSTEM
        assert "onlogon" in low                     # /sc onlogon
        assert "highest" in low                     # /rl HIGHEST
        assert "/delete" in low or "unregister-scheduledtask" in low
        assert "icacls" in low                      # 审计目录 ACL 收紧
