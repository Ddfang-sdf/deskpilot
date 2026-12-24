# 专题 08：AAW 接管界面与蓝色玻璃测试设计

## 文档控制

| 项目 | 内容 |
| --- | --- |
| 文档编号 | DP-TDS-REQ-015-008 |
| 版本 | 0.1 |
| 状态 | **AAW 后续迁移测试设计候选，暂缓实施** |
| 上游 | `功能设计/08AAW接管界面与蓝色玻璃功能设计.md`、`00测试策略与追踪.md` |

## 1 测试用例

### TC-D08-01 提示层穿透与控制岛可用性

- **层级**：人工（真实窗口和鼠标）。
- **测试场景**：蓝色提示层覆盖桌面，用户点击普通应用和“我来接管”控制岛。
- **测试前提**：AAW 接管已批准，提示层和控制岛分离，合成目标可观察前台与命中。
- **测试步骤**：1. 点击提示层覆盖的普通按钮。2. 检查目标命中和前台。3. 点击控制岛。4. 检查 Agent 是否暂停。
- **预期结果**：提示层不激活且不阻断普通点击，控制岛能接收真实点击并暂停 Agent；不存在全屏输入锁。
- **断言代码（证据检查）**：

```python
assert ordinary_button_hit is True
assert foreground_unchanged_by_overlay is True
assert control_island_received_physical_click is True
assert agent_paused is True
```

### TC-D08-02 真实输入暂停、Esc 与显式交还

- **层级**：人工。
- **测试场景**：接管期间用户输入，随后显式交还和暗中恢复尝试。
- **测试前提**：有效 AAW 租约和 Agent 活动，真实用户可输入。
- **测试步骤**：1. 用户输入鼠标/键盘。2. 按 Esc 结束阶段。3. 选择显式交还。4. 未经用户操作尝试恢复。5. 检查旧队列。
- **预期结果**：真实输入立即暂停且正常到达；Esc 结束当前阶段；显式交还后重新观察/审批/租约；暗中恢复无效，旧队列不续跑。
- **断言代码（证据检查）**：

```python
assert user_event_delivered is True
assert agent_paused is True
assert new_generation_created is True
assert unauthorized_resume_rejected is True
assert old_queue_replayed is False
```

### TC-D08-03 HUD 截图排除与降级

- **层级**：装配（真实 HUD 与截图，包含不支持 WDA 的降级环境）。
- **测试场景**：HUD 显示时抓图，校准排除失败时改走隐藏抓图。
- **测试前提**：提示层/控制岛可见，具备校准像素、互斥锁和不支持 WDA 的模拟环境。
- **测试步骤**：1. 使用 WDA_EXCLUDEFROMCAPTURE 抓图并检查校准像素。2. 注入排除失败。3. 隐藏 HUD、抓图并恢复。4. 检查互斥与代次。
- **预期结果**：支持时截图无 HUD；失败时不返回蓝色污染图，走已批准隐藏降级；旧 HUD 不在新代次复活，用户输入始终可用。
- **断言代码**：

```python
assert calibrated_hud_pixel_absent is True
assert fallback_capture_has_no_hud is True
assert fallback_capture_has_no_blue_overlay is True
assert old_hud_not_restored_in_new_generation is True
```

### TC-D08-04 租约冲突、崩溃恢复与内置页面隔离

- **层级**：装配 + 人工（强杀）+ 黑盒（WebView2 写入拒绝）。
- **测试场景**：两个 AAW 会话同时申请接管，持有租约进程被强杀；DeskPilot 尝试写入内置 WebView2。
- **测试前提**：两个独立顶层会话、全局租约、独立恢复看门狗和 AAW 内置页面。
- **测试步骤**：1. 同时申请两个租约。2. 强杀持有方。3. 检查输入/HUD/租约恢复。4. 使用旧租约恢复动作。5. 对内置页面发起 UIA/坐标写入。
- **预期结果**：任意时刻至多一个 Agent 输入；强杀后输入/HUD/租约及时回收，旧租约无效；内置页面返回错误后端且无跨通道动作。
- **断言代码**：

```python
assert active_agent_input_owners <= 1
assert recovery_ms <= 250
assert old_lease_rejected is True
assert webview_response.error_code == "WRONG_TARGET_BACKEND"
assert webview_write_count == 0
```

## 2 交叉面清单

| 触及对象 | 其他写入者、读取者与超时点 | 覆盖用例 | 或豁免理由 |
| --- | --- | --- | --- |
| 提示层、控制岛与前台 | 用户/普通应用/AAW 共享；点击、激活、让权 | D08-01/02 | 穿透区域与交互区域分离 |
| 真实输入与显式交还 | 用户/Agent/AAW 租约共享；Esc、恢复、旧队列 | D08-02 | 人工场景，禁止合成批准 |
| HUD 与截图 | WDA/隐藏降级/互斥共享；校准、DPI、代次变化 | D08-03 | 不返回带 HUD 的伪干净图 |
| 租约与崩溃恢复 | 多会话/看门狗/输入共享；冲突、强杀、250 ms | D08-04 | 至多一个 Agent 输入 |
| AAW 内置页面 | Browser MCP/DeskPilot/WebView2 共享；错误后端、跨通道 | D08-04 | 只允许 AAW Browser MCP 写入 |
| 可访问性与专项环境 | 高频输入、触摸/远程、锁屏/UAC、减少动态效果 | 尚未覆盖，后续专项 | 不写成已通过 |
