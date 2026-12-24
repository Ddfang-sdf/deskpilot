# MP-02 UIA 局部定位、缓存失效与后台能力穿刺报告

## 文档控制

| 项目 | 内容 |
| --- | --- |
| 文档编号 | DP-SP-REPORT-REQ-015-MP02 |
| 版本 | 0.1 |
| 状态 | 可执行穿刺完成；后台能力范围受 Provider 限制，设计约束明确 |
| 测量日期 | 2026-12-23 |
| 原始证据 | `audit/req015-mcp/mp02-uia/` |
| 借鉴映射 | DD-04 代次/陈旧拒绝、DD-07 审批后复核 |

## 1 结论

1. **局部缓存可行且收益显著**：311 节点全遍历 550.958 ms，原生 FindFirst p50 605.575 ms，缓存引用 p50 0.594 ms。FindFirst 本身不能解决大树成本，应采用有界局部定位 + 强身份缓存 + 执行前复核。
2. **缓存不能使用弱身份**：当前 `CUIAutomation` 对部分原生控件 `GetRuntimeId` 返回错误，原生子窗口 HWND 可作为强身份；无强身份的 Provider 必须重新观察，不能按名称/矩形弱匹配继续写入。
3. **失效拒绝成立**：窗口替换后新旧 HWND 不同，旧对象 Name 读取失败，未产生新增 Invoke；重名按钮返回 `ELEMENT_AMBIGUOUS`。
4. **UIA 后台能力不能全局承诺**：本合成原生 Provider 的 Invoke 和 SetValue 均改变前台。扩展 Pattern 只能按“应用/Provider + 控件 + Pattern + 当前状态”开放，未知组合返回需要其他通道，不能用真实写入试探。
5. **当前生产全树与取消均未达候选门槛**：树读取 p50 803.743 ms，点击 p50 849.364 ms；取消在途全树请求约 305.367 ms。取消可以终止，但 COM 调用粒度导致超过 100 ms 候选值，不能声称已全部及时取消。
6. **禁止用全局缓存替代 Provider 副作用判断**：缓存只减少定位成本，是否后台执行仍需独立的前台/焦点证据。

## 2 场景与直接证据

| 场景 | 直接结果 | 证据文件 |
| --- | --- | --- |
| 311 节点全遍历 | 550.958 ms | `full.json` |
| 原生 FindFirst，20 次 | p50 605.575 ms、p95 608.427 ms | `find.json` |
| 缓存引用，20 次 | p50 0.594 ms、p95 0.707 ms；Invoke 计数正确 | `cache.json` |
| 窗口替换 | RuntimeId/HWND 不同；旧 Name 读取失败；before/after clicks 均为 0，无新增动作 | `stale.json` |
| 原生 Invoke 前台对照 | `foreground_changed=true`，目标 clicks=1 | `provider.json` |
| 原生 SetValue 前台对照 | `foreground_changed=true`，中文读回正确 | `value-production.json` |
| 当前生产树读取，5 次 | p50 803.743 ms、p95 834.786 ms | `production.json` |
| 当前生产点击，5 次 | p50 849.364 ms、p95 891.172 ms；最终 clicks=5 | 同上 |
| 重名元素 | `ELEMENT_AMBIGUOUS`，无副作用 | 同上 |
| 全树取消 | 约 305.367 ms 后返回 `-32800` | 同上 |

## 3 对功能设计的强制输入

1. **两级身份模型**：优先窗口/容器和 RuntimeId；原生 HWND 可作为强身份。无法取得强身份时不进入写入缓存路径。
2. **有界局部定位**：默认窗口/容器子树，限制深度、节点、字节和时间；FindFirst 不能代替缓存，完整树只能是显式有界观察。
3. **执行前复核**：当前窗口、进程、强身份、可写状态、Pattern 和观察代次全部复核；审批、布局/DPI 变化、窗口替换、多命中后重新观察。
4. **后台能力矩阵**：Invoke/Value 及扩展 Toggle、ExpandCollapse、Selection、Scroll、RangeValue 均按 Provider 实测开放；本合成原生 Provider 的 Invoke/Value 不进入后台承诺。
5. **前台保护**：动作前后记录前台/焦点，Provider 改变前台时停止后续后台承诺并返回真实副作用，不能继续一串“理论上无抢占”的调用。
6. **取消诚实**：取消需覆盖遍历、Pattern、系统调用和读回；当前 305 ms 说明仅轮询不足，详设需评估 COM 工作隔离与终止/恢复边界，外层取消不能冒充内层立即停止。
7. **审批后复核**：沿用 DD-07，审批后目标和观察失效即拒绝，不能沿用审批前缓存执行。

## 4 不采用方案与原因

| 方案 | 不采用原因 |
| --- | --- |
| 仅把全树替换为 FindFirst | 实测仍有约 606 ms，不能解决连续动作成本 |
| 按名称/AutomationId/矩形缓存 | 多命中和窗口替换会写错目标 |
| Pattern 存在即后台执行 | 原生 Invoke/SetValue 均抢前台 |
| 无强身份也复用元素 | 无法证明目标未替换，fail-closed 重新观察 |
| 外层返回取消即宣称 COM 已停止 | 当前实测约 305 ms，必须保留真实取消边界 |
| 为提速移除执行前复核或证据 | 会破坏正确性和安全门禁 |

## 5 未覆盖与边界

- Office、Firefox、更多 Electron/商业自绘应用和干净 Windows 10/11 环境未在本轮覆盖；不得外推后台支持矩阵。
- 原 AAW SP-04 已证明 Notepad 可后台 Invoke/SetValue，而 WPF、计算器、资源管理器多个 Pattern 抢前台；该历史机制证据与本轮一致，作为分 Provider 约束使用。
- 本轮验证的是隔离原型与当前生产路径，未修改生产实现；缓存性能数字不能写成优化后已达标。

## 6 DeskDive 借鉴核对

- DD-04 的观察/代次和陈旧拒绝已落实为窗口/元素/服务身份及失效规则。
- DD-07 的审批后重新观察已纳入执行前复核。
- DeskDive 没有 DeskPilot 等价的 UIA 缓存实现，本方案主要来自 Windows 实测，未声称借鉴其 UIA 性能数字。
