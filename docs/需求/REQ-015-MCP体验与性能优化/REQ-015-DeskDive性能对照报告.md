# DeskPilot 与 DeskDive 同机性能对照报告及优化执行建议

## 文档控制

| 项目 | 内容 |
| --- | --- |
| 文档编号 | DP-SP-REPORT-REQ-015-MP01 |
| 版本 | 0.2 |
| 状态 | **MP-01 共同能力与直接鼠标键盘动作对照完成，结果与优化建议待用户审核；未修改生产实现** |
| 测量日期 | 2026-12-23 |
| DeskDive | 官方 v0.4.2；分析提交 `573fff6c02df0047941f2932989d369c7f1056e2` |
| DeskPilot | 当前 Rust Release；工作区提交 `d56071280496c831825acc5992dd17abf862fb8b` |
| 原始证据 | `audit/req015-mcp/`（Git 忽略） |
| 借鉴基线 | `REQ-015-DeskDive借鉴基线.md` DD-01～DD-09 |

## 1 执行摘要

本次不能支持“DeskPilot 全面比 DeskDive 慢”的判断。共同能力实测呈现以下分工：

1. **DeskPilot 区域截图明显更快、内存更低**：520×360 合成区域截图 p50 为 30.805 ms，DeskDive 全量观察为 67.873 ms；DeskPilot 耗时低 54.6%。DeskDive unchanged p50 仍需 63.301 ms，DeskPilot 每次都生成 PNG 仍比它快。
2. **DeskDive 的 unchanged 主要减少传输，没有等比例减少延迟**：unchanged 响应从 23,955 B 降至 522 B，减少 97.82%；耗时只减少 6.74%。它仍需完整抓屏和摘要计算。
3. **DeskPilot 冷启动较慢**：initialize p50 比 DeskDive 多 16.617 ms，慢 35.46%。同步 `schtasks /query` 实测 p50 25.286 ms，是强候选根因，但尚不能把全部差值归因于这一项。
4. **DeskPilot 的工具列举和控制响应有优势**：`tools/list` p50 0.749 ms，低于 DeskDive 的 0.970 ms；长操作中 ping 与取消均保持亚毫秒级响应。两者停止协议语义不同，不直接比较“停止成功”快慢。
5. **真正需要优先优化的是 CDP、UIA 重复定位和启动可靠性**：1000 按钮页面快照 p50 138.747 ms、响应约 115 KB；小型 UIA 树每次读取约 30 ms；CDP 冷启动还出现旧 PID 等待导致 10.481 s 后 `WINDOW_GONE` 和隔离浏览器残留。
6. **优化顺序应为正确性先行**：先修 CDP 冷启动进程归属与回收，再做 CDP 长连接/局部观察、冷启动外部命令、UIA 局部缓存和截图 unchanged。截图不需要照搬 DeskDive 的全桌面帧历史。
7. **直接鼠标键盘动作各有明显快慢**：DeskPilot 的 move、click、Space 比 DeskDive 快，Unicode 文本输入比 DeskDive 慢。DeskPilot `type_text` p50 为 397.327 ms，DeskDive `desktop_act(text)` 为 140.916 ms；文本读回策略是直接输入的首要优化项。

## 2 范围与可比性

### 2.1 测量对象

| 项目 | DeskDive | DeskPilot |
| --- | --- | --- |
| 可执行文件 | 官方 `deskdive.exe` v0.4.2 | 当前 `rust/target/release/deskpilot.exe` |
| 文件大小 | 15,596,544 B | 1,310,720 B |
| SHA256 | `6f9f7020538253a05368073ffdc0c824f06a67348df6f9bbb1ab80fb03f1879e` | `343f6e0d7958ee0602e84cf995fb01bf7febc9d9a223a1e7b5b2dd6986cf95a2` |
| 运行方式 | 独立 stdio、`mcp --headless`、brain disabled | 独立 stdio、隔离 policy/local/audit |
| 公共工具范围 | 6 个工具 | 32 个工具 |
| 图像公开行为 | JPEG 图像内容块，支持 since/unchanged | PNG 文件与路径文本，无 since/unchanged |
| 模型/网络 | 不调用模型 | 不调用模型；CDP 使用本地合成页面 |

DeskDive 官方 Windows ZIP 的 SHA256SUMS 检查为 OK。校验清单中另外四个未下载平台包显示缺失，不影响 Windows 包的校验结果。

### 2.2 环境

- Windows 10 Pro 2009，build 26300，64 位。
- Intel Core i7-8700 @3.20GHz，6 核 12 逻辑处理器，约 31.78 GiB 内存。
- 双显示器，虚拟桌面 3840×1081，测试区域 DPI scale 1.0。
- 合成窗口客户区 `[208,191,520,360]`，包含固定绿色块、中英文和受控 revision。
- 现有 `C:\tools\deskpilot\deskpilot.exe --daemon` 未停止或修改。

### 2.3 可比性边界

- 冷启动、工具列举、同一区域观察、长操作中 ping/停止、进程资源属于共同能力参考对照。
- DeskDive JPEG 与 DeskPilot PNG 的有损/无损质量不同；协议响应字节和实际图像文件字节分开报告，不把体积差异直接解释为质量优劣。
- UIA 与共管 CDP 没有 DeskDive 等价公开路径，相关数字只作 DeskPilot 自身热点基线，不进行双方排名。
- 直接动作覆盖 `move`、坐标 `click`、聚焦按钮后 `Space`、Unicode `text`。DeskDive 分为 `client_managed` 与 `automatic`；其 key/text 不支持 `client_managed`，仅测 `automatic`。DeskPilot 走现有 `move/click/key/type_text` 公开工具。
- 未测拖拽、滚轮、复杂组合键、IME 逐字提交、模型推理、语音、外部网络、真实业务网站、真实人工打断、多小时稳定性和完整 32 工具任务。
- 结果来自一台机器和有限样本，用于确定优化方向，不作为普遍 SLA。

## 3 方法与质量断言

1. 冷启动每个产品 8 次，交替启动顺序；initialize 计时从进程创建前到响应返回。
2. 区域观察先预热，再进行 20 轮全量交替采样和 20 轮重复观察采样；原始记录包含 22 个 DeskDive 全量、20 个 DeskDive unchanged、42 个 DeskPilot 全量样本。
3. DeskDive unchanged 链额外制造一次文本变化，必须返回 full，证明 unchanged 没有把变化吞掉。
4. 每张完整图像都校验尺寸、绿色标识和背景像素，共 65/65 通过合成窗口归属断言；探针调试阶段的一次真实桌面误采数据已删除，未进入正式样本。
5. 取消分别覆盖 1 个和 6 个 10 秒等待请求；ping 与 stop 并发发送，不让 ping 超时人为延迟 stop。
6. UIA 连续点击 10 次，最终读回 `clicks=10`；CDP 本地页面包含 1000 按钮，快照必须返回 CDP 来源且明确截断。
7. 直接动作以目标事实验收：move 读取真实光标，click/Space 读取 Win32 按钮计数，text 用独立 UIA `ValuePattern` 读取文本。每次文本只增加一份“中A”，DeskPilot 的剪贴板最终恢复。DeskDive observation_id 用于分析内部抓图次数。
8. p95 使用排序后的 nearest-rank；超时和失败不从原始记录删除。统计样本量随表格列出。
9. 正式共同能力记录 126 条，内部 UIA/CDP 记录 56 条，直接动作记录 152 条；直接动作含 37 项结果断言和 1 项剪贴板恢复断言，全部通过。共同能力样本无协议超时。

原始文件：

- `environment.json`、`samples.jsonl`、`summary.json`、`analysis.json`
- `internal-samples.jsonl`、`internal-summary.json`
- `dependency-measurements.json`
- `direct-action-samples.jsonl`、`direct-action-summary.json`、`direct-action-analysis.json`
- `direct-action-capability-note.json`
- `performance_probe.py`、`internal_profile.py`、`fixture_window.py`、`direct_action_probe.py`

## 4 共同能力结果

### 4.1 冷启动与工具发现

| 指标 | DeskDive p50 / p95 | DeskPilot p50 / p95 | 判断 |
| --- | ---: | ---: | --- |
| initialize，8 次 | 46.858 / 52.171 ms | 63.475 / 66.770 ms | DeskPilot p50 慢 35.46%，p95 慢 27.98% |
| tools/list，8 次 | 0.970 / 1.019 ms | 0.749 / 0.777 ms | DeskPilot p50 耗时低 22.78% |
| initialize 响应字节 | 165 B | 2459 B | instructions 不同，不构成延迟问题 |
| tools/list 响应字节 | 13,302 B | 17,064 B | 32 工具对 6 工具；DeskPilot 仍更快 |

结论：无需通过减少工具或压缩 Schema 解决 tools/list；冷启动初始化是独立优化项。

### 4.2 区域观察与重复观察

| 公开行为 | 样本 | p50 / p95 耗时 | 响应字节 p50 | 图像文件字节 p50 |
| --- | ---: | ---: | ---: | ---: |
| DeskDive 全量观察 | 22 | 67.873 / 70.580 ms | 23,955 B | 17,029 B（JPEG） |
| DeskDive unchanged | 20 | 63.301 / 64.567 ms | 522 B | 无 |
| DeskPilot 每次全量 PNG | 42 | 30.805 / 32.655 ms | 727 B | 9081 B（PNG） |

衍生结论：

- DeskPilot 全量截图耗时比 DeskDive 全量低 54.6%，比 DeskDive unchanged 低约 51.3%。
- DeskDive unchanged 将传输降低 97.82%，但耗时只降低 6.74%。它解决的是传输和模型输入成本，不是完整抓屏成本。
- DeskPilot 当前每次生成 PNG 文件，仍有重复抓图、编码、磁盘文件和模型重复读取成本；优化重点应是 unchanged 与文件/证据治理，而不是预设截图算法落后。

### 4.3 进程资源

| 产品 | 观察前 Working Set | 观察后 Working Set | 增量 |
| --- | ---: | ---: | ---: |
| DeskPilot | 9.32 MiB | 12.35 MiB | 3.03 MiB |
| DeskDive | 13.43 MiB | 78.40 MiB | 64.96 MiB |

DeskDive 的增量与其 64 MiB 帧历史上限同量级。DeskPilot 不应复制全桌面多帧缓存来换 unchanged，否则可能损失当前延迟和内存优势。

### 4.4 长操作中的 ping 与停止

| 产品 | 排队请求 | ping 返回 | stop 控制返回 | 首个原请求返回 |
| --- | ---: | ---: | ---: | ---: |
| DeskDive | 1 | 1.223 ms | 1.220 ms | 101.542 ms |
| DeskDive | 6 | 2.520 ms | 2.549 ms | 101.945 ms |
| DeskPilot | 1 | 0.266 ms | 通知发送，无响应帧 | 107.973 ms |
| DeskPilot | 6 | 0.252 ms | 通知发送，无响应帧 | 114.219 ms |

- DeskDive 的 `session_stop` 是工具请求并有响应；DeskPilot 的 `notifications/cancelled` 无独立 ACK，原请求返回 `-32800`。
- DeskDive 首个原请求返回稍快，DeskPilot ping 更快；两者取消到原请求返回均低于 REQ-015 的 100 ms 候选门槛（从 100 ms 发送点起算的增量均约 2～15 ms）。
- 本轮没有证明 DeskPilot 需要复制 DeskDive 的串行事件循环；现有独立取消读取路径应保留。

### 4.5 直接鼠标键盘动作

以下均为端到端 MCP 调用耗时，不含夹具准备时间；每个场景均先激活正确窗口，点击之间有固定 60 ms 间隔以避免 Windows 合并单击。

| 动作 | DeskPilot p50 / p95 | DeskDive client_managed p50 / p95 | DeskDive automatic p50 / p95 | 结果 |
| --- | ---: | ---: | ---: | --- |
| move，10 次 | 2.168 / 2.548 ms | 171.564 / 195.695 ms | 189.282 / 227.293 ms | DeskPilot 明显更快 |
| click，10 次 | 71.636 / 96.999 ms | 140.630 / 243.208 ms | 153.680 / 338.596 ms | DeskPilot p50 约低 49%～53% |
| Space，10 次 | 33.004 / 33.572 ms | 不支持 | 66.518 / 67.373 ms | DeskPilot p50 约低 50% |
| Unicode text，5 次 | 397.327 / 419.864 ms | 不支持 | 140.916 / 169.109 ms | DeskPilot p50 慢 181.96% |

目标结果：

- 双方 move 均到达指定虚拟桌面坐标；click/Space 均为 `clicks=10`；text 逐次增加一份“中A”，最终精确为 5 份。
- DeskPilot 文本输入使用剪贴板桥并恢复用户原剪贴板，恢复断言通过；DeskDive 使用 Unicode 注入。
- DeskDive observation_id 显示：client_managed move/click 每次产生一个新观察；automatic click/Space 首次产生两个、后续每次一个；automatic text 每次产生两个；automatic move 每次一个。它并非“完全不截图”。
- 直接动作后 DeskDive Working Set 约 93.8～94.0 MiB，DeskPilot 各动作进程约 10.3～22.2 MiB。

这组结果改变了优化优先级：DeskPilot 的基础物理输入和证据路径并不落后，当前最明显的动作瓶颈是 `type_text`；DeskDive 的观察链则使简单 move/click/key 也承担较高固定成本。

## 5 DeskPilot 自身热点

| 场景 | 样本 | p50 / p95 | 响应/质量事实 |
| --- | ---: | ---: | --- |
| 小型 UIA 树读取 | 10 | 30.369 / 35.639 ms | 14 个元素；每次重新读树 |
| UIA 点击，含双审计和前后证据 | 10 | 69.937 / 95.272 ms | `clicks=10` 读回正确 |
| 1000 按钮 CDP 快照 | 11 | 138.747 / 145.285 ms | 约 115,446 B；800 元素且 truncated=true |
| CDP get_rect | 10 成功 | 134.461 / 141.538 ms | 每次重新连接并再次读取 AXTree |

另有两项明确失败：

1. 首次隔离 CDP 冷启动在 10.481 s 后返回 `WINDOW_GONE`。Edge 兼容层重拉后，初始 PID 退出，DeskPilot 仍等待旧 PID 的主窗口；失败路径遗留本次隔离浏览器进程，随后已按测试进程树清理。
2. 一次 `browser_get_rect(name="Button 499")` 返回多命中，加入 `index=0` 后完成热路径测量。这属于目标歧义语义，原始失败保留，未计入成功样本。

另有一项证据时序发现：第 10 次 UIA 点击的即时 `after_shot` 仍显示 `clicks=9`，随后最终 UIA 树读回为 `clicks=10`。最终动作计数正确，但截图可能落后于目标 UI 更新，不能把 after-shot 单独等同于业务确认；该问题纳入 MP-07 证据时序复核，原始说明见 `evidence-quality-notes.json`。

## 6 差距原因分析

### 6.1 为什么 DeskDive 的区域观察和内存反而较差

源码与数据形成闭环：

1. DeskDive 在 `src/desktop/driver.rs:220-227` 先按显示器 bounds 抓图；ROI 在 `src/control/owner.rs:510-524` 只做范围校验，随后才在 `src/host/local.rs:101-109` 裁剪。因此 520×360 请求也付出 3840×1081 的抓图和帧处理成本。
2. `src/desktop/driver.rs:36-38` 定义 64 MiB 帧历史，`:287-303` 按容量保留帧；本次观察后内存增量 64.96 MiB 与该机制一致。
3. unchanged 在 `src/host/local.rs:101-121` 仍先抓图、裁剪并计算 token，相同才跳过 JPEG 编码和图像返回。因此传输大幅减少，延迟只小幅下降。

这是 DeskDive 的取舍，不需要 DeskPilot 跟进。DeskPilot 当前 `rust/src/screenshot.rs:218-280` 直接按请求区域创建位图和读取像素，路径更短。

### 6.2 DeskPilot 冷启动为什么慢

当前启动链为 `AppState::load` → `start_runtime` → `monitor::start` → `sentinel_platform::start_client`。当公共管道不存在时，`rust/src/sentinel_platform.rs:363-378` 同步执行 `schtasks /query /tn DeskPilotSentinel` 判断计划任务是否存在。

本机该外部命令 10 次 p50 为 25.286 ms、max 31.802 ms，而双方 initialize p50 差值为 16.617 ms。它是强候选根因；线程、审计、策略加载和其他初始化成本尚未分别计时，所以不做全量归因。

### 6.3 DeskPilot CDP 为什么成为主要热点

- `rust/src/browser.rs:386-390` 每次创建 WebSocket 并 attach，`:358-365` 选择第一个 page target。
- `rust/src/browser.rs:420-423` 每次读取完整 AXTree；`browser_get_rect` 在 `:665-668` 再次建连并读取 AXTree。
- 1000 按钮页被截断为 800 元素，但每次仍产生约 115 KB 响应和约 139 ms 快照耗时。
- 启动时 `rust/src/browser.rs:150-175` 保存 spawn 返回的 PID，兼容层重拉后没有跟随实际浏览器进程；失败发生在实例登记前，`app.shutdown()` 无法按 owned 实例回收。

因此 CDP 要同时解决正确目标、进程所有权、连接复用和局部读取，单纯减少一次握手不足以达到任务级目标。

### 6.4 DeskPilot UIA 和证据成本

`rust/src/uia.rs:509`、`:627` 在元素动作前重新 `read_tree`；`get_ui_tree` 也重复完整序列化。小窗口每次约 30 ms，旧穿刺的大树全遍历已达到秒级，说明局部定位价值更大。

每次点击还包含写前/写后 JPEG、执行前与终态审计：`rust/src/write.rs:350-435`。本轮约 70 ms 的点击耗时不能全部归因于 UIA；后续必须分解树读取、Pattern、截图编码和 `sync_all`，不得通过关闭证据获得虚假提速。

### 6.5 直接文本为什么 DeskPilot 更慢

`rust/src/operations.rs:330-371` 的 `type_text` 路径包含窗口激活、聚焦、剪贴板设置、Ctrl+V、读回和剪贴板恢复。当前每次粘贴后在 `:343-349` 先等待 300 ms 再首次读回，并且每次调用都会重新激活和聚焦；写操作还包含前后证据。

DeskDive `desktop_act(text)` 使用 Unicode 注入，当前 automatic 路径虽然每次产生两个观察，p50 仍为 140.916 ms。DeskPilot 约 397 ms 中固定首次读回等待占据明显部分，因此第一步应验证“立即读回 + 有界退避”，而不是简单接受当前 300 ms 固定等待。

另一方面，DeskPilot 的 move 只有约 2 ms、click 约 72 ms、Space 约 33 ms，说明 Win32 物理输入和现有局部证据不是普遍性瓶颈。优化必须按动作拆分，不能用文本输入的慢推断整个 MCP 都慢，也不能用 DeskDive 的观察慢推断其所有动作都慢。

## 7 可执行优化方案

### P0：先修 CDP 冷启动所有权与回收

**目标**：任何启动、重拉、失败和退出路径都不会误报窗口、丢失浏览器所有权或遗留实例。

- 以实际 CDP endpoint、进程树和浏览器主窗口身份共同确认实例，不能仅等待 spawn 初始 PID。
- spawn 后立即建立资源回收守卫，覆盖窗口等待失败、CDP 握手失败、页面导航失败和进程退出。
- 回收只针对本次 DeskPilot 拥有的隔离实例，不影响用户 Edge。
- 补充兼容层重拉、主窗口迟到、端口已存在、实例死亡、stdio 关闭和强杀场景。

**准出**：首次隔离启动成功；所有失败路径无 `req015` 测试浏览器残留；多标签目标正确；旧测试无回归。该问题属于正确性缺陷，不能仅作为性能优化处理。

### P1：冷启动去外部进程化，同时保持 Sentinel 语义

**优先穿刺**：比较 `schtasks` 与 Windows Task Scheduler 原生接口的同步查询成本和结果一致性，避免每次 stdio 启动创建外部进程。

- 原生查询仍需得到真实的任务存在性和连接状态，不用配置文件猜测替代。
- 若采用后台初始化，Sentinel 状态未确定前必须保持工具准入 fail-closed；initialize 变快但首个工具仍等待的情况要单独测量，不冒充任务级改善。
- 记录冷启动 initialize、首个只读工具、首个写工具三个时间点。

**候选目标**：本机 initialize p50 ≤50 ms，且 Sentinel 安装、缺失、不可达和身份异常路径语义全部不变。

### P1A：优化 `type_text` 首次读回与输入通道

- 粘贴后立即尝试首次读回，再采用有界短间隔退避；保留总超时、取消、读回一致性和 `TYPE_MISMATCH` 语义，不直接删除 300 ms 后盲目放行。
- 减少同一次调用中的重复激活和重复聚焦，但必须在动作前证明目标与焦点仍正确。
- 对支持 ValuePattern 的控件优先走 `type_element`/结构化设值，避免不必要的剪贴板桥；`type_text` 的物理兜底和剪贴板恢复保持可用。
- 分解激活、粘贴、首次读回、重试、前后证据和恢复剪贴板耗时，以原始时间点决定后续优化。

**候选目标**：本报告相同“中A”场景的 p95 从 419.864 ms 降至 ≤200 ms，最终 UIA 文本完全一致、剪贴板恢复、无重复输入；不能通过减少读回或取消证据换取达标。

### P2：CDP 长连接、明确 target 与局部观察

- 按共管实例代次复用有界 WebSocket，请求 ID 与响应严格关联，断线后旧 target/session 失效。
- 明确 page/frame target，禁止默认首个页面；多标签、后台标签、跨源 frame 和导航替换必须重新校验。
- 对快照和 get_rect 复用连接与已验证观察，提供局部/按需语义读取；保留节点、字节和时间预算。
- 受控写入另按 MP-03 设计，不在性能改造中顺带开放任意脚本。

**候选目标**：1000 按钮场景快照和 get_rect 的 p95 相对本报告至少下降 30%，无逐步握手，响应截断明确且目标结果一致；简单页面继续使用 ≤10 ms 读取门槛。

### P3：UIA 同代次局部引用

- 以窗口/容器代次、RuntimeId 和元素身份建立局部引用，执行前局部复核，避免每次全树。
- 窗口替换、元素失效、布局/DPI 变化、多命中和审批等待后必须重新观察。
- 保留公共权限、Provider 副作用检测和真实读回，不以缓存命中代替业务确认。
- 单独测量 UIA、证据截图和审计 I/O，再决定证据优化，不预先承诺删除同步审计。

**候选目标**：连续小窗口点击 p95 从 95.272 ms 降至 ≤65 ms；缓存属性读取沿用 ≤5 ms 候选门槛。大树目标必须另测，不能由 14 元素 fixture 推断。

### P4：截图 unchanged 与文件减负

- 为 `screenshot` 增加向后兼容的可选观察 ID/代次；同 ROI、同坐标系、同拓扑且原始像素未变化时返回 unchanged。
- unchanged 不创建新 PNG，不重复返回图像路径；变化必须返回 full，旧观察不能跨窗口/DPI/ROI 使用。
- 只有成功返回给客户端的观察才能成为比较基线；保留微小文字、光标和局部变化测试。
- 当前 PNG 在该合成图像上比 DeskDive JPEG 更快且更小，不建议为了模仿而默认改 JPEG。

**候选目标**：unchanged 响应 ≤1 KiB、无新图像文件、延迟不超过当前全量 p95；重点减少模型输入和磁盘文件，不承诺与 DeskDive 相同的延迟比例。

### P5：保持现有优势并补齐资源门禁

- 保留独立取消读取路径和区域抓图，不复制 DeskDive 全桌面帧历史。
- 为 worker 队列设置有界背压，但取消性能当前不是主要瓶颈，避免无关重构。
- 所有优化在同一 Release 候选复测 exe/ZIP ≤5 MiB、常驻内存、句柄、功能、安全和识别精度。

## 8 给后续执行模型的交付顺序与门禁

建议按以下顺序实施，每步先写会失败的契约/场景，再进入代码：

| 顺序 | 交付 | 必须先证明的红色场景 | 核心准出 |
| --- | --- | --- | --- |
| 1 | CDP 所有权与回收 | 兼容层重拉后旧 PID 无窗口、失败路径实例残留 | 冷启动成功，所有失败路径无残留，目标正确 |
| 2 | `type_text` 首次读回 | 每次粘贴固定等待 300 ms 后才首次读回 | p95 ≤200 ms，文本一致、剪贴板恢复、无重复输入 |
| 3 | 冷启动原生任务查询 | 每次 stdio 启动同步调用外部 `schtasks` | initialize 改善，Sentinel 全路径语义不变 |
| 4 | CDP 长连接与局部读取 | 每次快照/get_rect 重连并全量 AXTree | 热路径 p95 至少改善 30%，多标签/frame 无误写 |
| 5 | UIA 局部引用 | 每次 click_element/type_element 重读整树 | 连续动作改善，旧元素/替换窗口拒绝 |
| 6 | 截图 unchanged | 每次相同截图都编码、写盘并返回新路径 | unchanged ≤1 KiB、零新文件，变化不漏报 |
| 7 | 审计与全量性能复核 | 无法区分 UIA/证据/审计成本 | 不降低审计语义，任务级改善且全量回归通过 |

执行时必须遵守：

1. 先阅读 `实施状态.md`、SRS、`REQ-015-DeskDive借鉴基线.md` 和本报告；保持 DD-01～DD-09 映射。
2. 生产修改前完成对应功能设计、详细设计和测试设计并获用户批准，严格 P1→P2→P3。
3. 黑盒从 MCP/真实窗口/页面断言；性能断言直接使用原始响应和文件，禁止只测内部 helper。
4. 复跑本报告探针，并保留 p50/p95/max、响应字节、文件数、内存、句柄、失败和未覆盖项。
5. 运行 Rust 单元、Release 外部黑盒、现有全量和适用安全变异；REQ-014 的 G4/G5 缺口不能用本报告替代。
6. 任一目标错误、缓存陈旧、Sentinel 降级、失控进程、秘密泄露或体积超限均停止交付。

## 9 未完成与后续穿刺

- 本轮完成 MP-01 的共同能力对照及 UIA/CDP 热点补充，不代表 MP-02～MP-07 已完成。
- 未测真实硬件输入让权、125/500/1000Hz、触摸板、锁屏/UAC、多小时稳定性、Windows 10 干净环境和所有目标 Provider。
- CDP 多标签/frame 正确性需在 P0/P2 设计与测试中扩展；本轮主要验证单页面热路径和冷启动故障。
- 直接动作已覆盖 move/click/Space/Unicode text 及 observation_id；拖拽、滚轮、复杂组合键、IME 逐字提交和真实用户打断仍需后续动作级穿刺。
- 审计敏感数据治理尚未实施，性能报告不表示隐私门禁通过。
- 本轮未修改生产代码，也未重新运行完整产品测试；现有完整质量状态仍以 REQ-014 和后续交付验证为准。
