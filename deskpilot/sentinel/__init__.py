"""REQ-013 冻结哨兵包(详设 §2):S1 哨兵(sentinel.py,SYSTEM 持旗)、
S2 冻结卡(card.py,高 IL 用户会话)、S3 daemon 客户端(client.py)。

红线(需求分析 §2.3/详设红线):
- 零输入钩子/零输入拦截(ISS-0122 事故封禁);
- 冻结标志纯内存(哨兵),不落任何 AI 可写介质;
- 人类永远 fail-open:任何异常分支不得影响人类键鼠与解冻通道。

管道协议常量单源(详设 §4 接口契约):消息=JSON,字段白名单
cmd/frozen/source/ts;公共管指令集={query, report}(协议无解冻指令);
解冻管单指令 unfreeze(卡点击上行)。
"""

PIPE_PUBLIC = r"\\.\pipe\DeskPilotSentinel"      # 公共管:query/report+订阅推送
PIPE_UNFREEZE = r"\\.\pipe\DeskPilotSentinelU"   # 解冻管:仅 SYSTEM+Administrators
MAX_MESSAGE = 2048                                # 消息限长(字节,超长即丢弃)
MSG_FIELDS = frozenset({"cmd", "frozen", "source", "ts"})
CMDS_PUBLIC = frozenset({"query", "report"})
TASK_NAME = "DeskPilotSentinel"                   # 计划任务名(install.ps1 注册)
SYSTEM_IL_SID = "S-1-16-16384"
# 注:详设 §3.3 误植 SYSTEM 完整性级为 S-1-16-8192——8192 是 Medium;
# SYSTEM 进程令牌真实完整性级=System Mandatory Level S-1-16-16384
# (穿刺3 客户端实证链同一 API)。身份核验按真值 16384 判定。
HIGH_IL_SIDS = frozenset({"S-1-16-12288", "S-1-16-16384"})  # High/System
