# 专题 05：MCP 生命周期与请求可靠性测试设计

## 文档控制

| 项目 | 内容 |
| --- | --- |
| 文档编号 | DP-TDS-REQ-015-005 |
| 版本 | 0.1 |
| 状态 | 测试设计候选，待审核；未编写测试实现 |
| 上游 | `功能设计/05MCP生命周期与请求可靠性功能设计.md`、`00测试策略与追踪.md` |

## 1 测试用例

### TC-D05-01 有界队列、背压与排队取消

- **层级**：黑盒 + 装配（容量模型）。
- **测试场景**：提交 200 个 30 秒等待请求，超过容量后取消，比较无界当前与有界模型。
- **测试前提**：独立 stdio、4 worker 当前实现及容量 8 的装配模型，非存在目标，允许背压拒绝。
- **测试步骤**：1. 提交 200 个等待请求并测量 ping。2. 记录内存、句柄和队列行为。3. 取消全部请求。4. 对容量模型检查接受、拒绝和派发前取消。
- **预期结果**：控制通道保持可用；满载时明确背压，不无限排队；已接受请求派发前取消均 not_sent，拒绝请求无副作用。
- **断言代码**：

```python
assert ping_ms <= 100
assert bounded.accepted == 8
assert bounded.backpressure_rejected == 192
assert cancelled_before_dispatch == 8
assert side_effects == 0
assert memory_and_handles_bounded is True
```

### TC-D05-02 CDP 无响应读取取消

- **层级**：黑盒（真实无响应端点）。
- **测试场景**：对端完成 WebSocket 握手但永不返回 CDP 响应，客户端发送取消。
- **测试前提**：隔离 owned 浏览器与 fake 无响应端点，记录取消时间和最终响应，测试后回收进程树。
- **测试步骤**：1. 发起 browser_snapshot。2. 100 ms 后发送 `notifications/cancelled`。3. 等待真实终态。4. 关闭连接并验证旧代次不可复用。
- **预期结果**：当前约 5 秒读取超时才返回 `WINDOW_GONE`，证明取消缺口；优化后必须有可中断读取路径，关闭 socket 只标记传输取消，不宣称远端停止或自动重发。
- **断言代码**：

```python
assert final_error.error_code in {"WINDOW_GONE", "CANCELLED"}
assert read_deadline_ms is not None
assert remote_computation_state in {"unknown", "stopped"}
assert old_connection_reused is False
assert owned_browser_cleanup_passed is True
```

### TC-D05-03 Edge 重拉、所有权与失败回收

- **层级**：黑盒。
- **测试场景**：Edge 兼容层重拉导致初始 PID 退出，实际主进程不同；另模拟主窗口迟到和 CDP 握手失败。
- **测试前提**：全新隔离 profile，spawn 前登记回收守卫，能查询真实进程树和 DevToolsActivePort。
- **测试步骤**：1. 启动 Edge 并记录初始/实际 PID。2. 等待主窗口和 endpoint。3. 验证实例归属。4. 分别注入窗口迟到、握手失败和 stdio 关闭。5. 检查残留。
- **预期结果**：能识别重拉而不只等待旧 PID；首次启动可用；每种失败只回收 owned 实例且无非预期残留，用户浏览器不受影响。
- **断言代码**：

```python
assert relaunch_detected is True
assert actual_root_pid != initial_pid
assert owned_cleanup_passed is True
assert user_browser_processes_unaffected is True
```

### TC-D05-04 Sentinel 原生查询与冷启动

- **层级**：黑盒 + 装配（原生 Task Scheduler 候选路径）。
- **测试场景**：Sentinel 安装、缺失、不可达和身份异常时启动 stdio，比较 `schtasks` 与原生查询。
- **测试前提**：分别准备四种 Sentinel 状态，保持安全边界，记录 initialize、首个只读和写工具。
- **测试步骤**：1. 同步执行现有 `schtasks` 与原生查询。2. 比较任务存在性、耗时和错误。3. 验证状态未确定时准入。4. 若采用后台查询，检查首工具等待。
- **预期结果**：不再每次创建 `schtasks` 进程；同机 initialize p50 ≤50 ms；安装/缺失/不可达/身份异常语义不回退，状态未知 fail-closed，不把等待只后移到首工具。
- **断言代码**：

```python
assert external_schtasks_process_count == 0
assert percentile(initialize_ms, 50) <= 50
assert sentinel_results_match_existing is True
assert unknown_state_is_fail_closed is True
assert first_readonly_tool_ms is not None and first_write_tool_ms is not None
```

### TC-D05-05 超时、迟到结果与旧代次

- **层级**：黑盒 + 装配（慢端点）。
- **测试场景**：客户端超时但服务后完成、迟到取消、服务重启后使用旧请求/target。
- **测试前提**：可控慢端点和真实服务代次，动作可区分未发送/可能已发送。
- **测试步骤**：1. 客户端先超时，服务随后完成。2. 再发送迟到取消。3. 重启服务并复用旧请求/target。4. 检查是否自动重放或覆盖新状态。
- **预期结果**：迟到结果只关联原请求；完成后取消只追加事实；旧代次拒绝，未知动作先观察不重放。
- **断言代码**：

```python
assert late_result.request_id == original_request_id
assert completed_status_not_rewritten is True
assert old_generation_rejected is True
assert replay_count == 0
```

## 2 交叉面清单

| 触及对象 | 其他写入者、读取者与超时点 | 覆盖用例 | 或豁免理由 |
| --- | --- | --- | --- |
| 请求队列与 worker | 客户端/调度/取消共享；满载、超时、迟到完成 | D05-01/05 | 无界 channel 必须有界化 |
| CDP 实例与连接 | 启动/重拉/读取/关闭共享；旧 PID、断连、读取超时 | D05-02/03 | owned 实例全回收 |
| Sentinel 就绪与准入 | 原生查询/管道/工具共享；安装、缺失、不可达、身份异常 | D05-04 | 状态未知 fail-closed |
| 请求与服务代次 | 原请求/新请求/旧 target 共享；超时、重启、迟到取消 | D05-05 | 不覆盖历史、不重放 |
| 用户进程与 profile | owned/用户浏览器共享；启动失败、关闭、回收 | D05-03 | 不影响用户浏览器 |
| 冷启动与首工具 | initialize/只读/写工具共享；原生查询、后台等待 | D05-04 | 不只把等待后移 |
