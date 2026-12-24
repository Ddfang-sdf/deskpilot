# REQ-014 Rust 生态差距与同等能力方案

| 项 | 内容 |
|----|------|
| 文档编号 | DP-TECH-REQ-014-001 |
| 版本 | v0.1 |
| 状态 | 技术差距分析完成，待穿刺验证；未批准依赖选型或生产实现 |
| 输入 | `REQ-014-现有功能用例全景.md`、117 个测试文件、1054 条用例 |
| 硬约束 | 全部现有功能完整迁移，exe/ZIP ≤5 MiB，性能和安全性不劣化 |

## 1 总结判断

当前 DeskPilot 没有必须依赖 Python 才能实现的 Windows 能力。`windows`/`windows-sys` 可覆盖 UIA、Win32、COM、WinRT、ACL、命名管道、注册表、WTS、Shell 和系统 OCR；Rust 生态也有 MCP、UIA、WebSocket 和图像基础库。

真正风险不在“有没有 API”，而在以下四点：

1. **同名库不等价**：算法、协议边界、COM 生命周期、错误文本和平台行为可能与 Python 不同。
2. **便利库不一定合适**：MCP/UIA 高层 crate 可能缺少 DeskPilot 使用的特殊行为，或带来超出 5 MiB 的依赖树。
3. **Python 的运行时便利需要手工补全**：动态 COM 声明、文本差异、YAML、路径、线程 COM 和异常收敛。
4. **5 MiB 是架构约束**：必须复用 Windows 能力和针对性算法，不能把 OpenCV/ONNX/完整 GUI 框架换皮继续打包。

推荐技术路线：`windows`/`windows-sys` 为系统底座，轻量 serde 数据层，持久 CDP 连接，Win32 原生 UI，WinRT OCR，针对性图像算法；MCP 和 UIA 高层 crate 均需与直接系统 API 对照后再选。

## 2 Rust 与 Python 能力对照总表

| 当前 Python 能力 | Rust 候选与缺口 | 同等能力与价值方案 | 必证指标 |
| --- | --- | --- | --- |
| `mcp` Python SDK | 官方 `rmcp` + Tokio 存在，但协议版本、instructions、图片/进度/取消、宏与依赖体积需核对 | `rmcp` 与有界 stdio JSON-RPC 两方案对照，选择完整语义且体积小者；不得只验证 tools/list | 全帧兼容、取消、错误、启动时间、exe 增量 |
| `uiautomation` | `uiautomation` crate 存在；`windows` 也有完整 UIA COM。高层 crate 的 Pattern/Provider 兼容和线程行为待验证 | 先用 crate 验证 Invoke/SelectionItem/Value/Text 和异常；特殊 Provider、缓存与 Shell COM 直接走 `windows` | 同元素同结果、COM 线程、局部缓存、性能不劣化 |
| `ctypes` Win32 | `windows-sys` 覆盖同名 API，无能力缺口；结构体布局和 64 位签名是高风险点 | 直接系统调用 + 类型测试 + RAII 句柄，避免 PowerShell/CIM/外部命令 | 多屏/负坐标/遮挡/前后台与错误一致 |
| `comtypes` 动态 COM | `windows` 可自定义 COM 接口，但没有 Python 动态声明的便利 | 对 ShellView、IShellWindows、IFolderView、WTS 等显式定义 vtable 和生命周期 | 桌面图标三路、ACL、系统语言与资源释放 |
| `mss` 截图 | `windows-sys` GDI/WIC；`uiautomation` crate 也有可选截图，但特性与体积需评估 | GDI 捕获虚拟桌面，WIC 编码 PNG/JPEG；避免引入完整 GUI/图像栈 | 多屏像素、DPI、缩放、PNG/JPEG、编码耗时与体积 |
| Pillow | `image`/`png`/`jpeg-encoder` 可替代基础能力；全部 Pillow 功能不需要 | 像素缓冲 + 轻量 PNG/JPEG + 必要缩放/绘制；图标/缩略图/SoM 直接生成 | 图像质量、内存、长边 2000、坐标 scale |
| RapidOCR/ONNX | `windows.Media.Ocr` 的 Rust 类型已存在，但语言包、异步 WinRT 和输出形状不同 | `OcrEngine` + `SoftwareBitmap`，Words/Lines 映射为现有 items；语言缺失显式报错 | 中英文文本、矩形、误识别、耗时、无模型包 |
| OpenCV `matchTemplate` | `imageproc::template_matching` 存在，但只有灰度且 `CrossCorrelationNormalized` 不是 OpenCV 的零均值 `TM_CCOEFF_NORMED` | 自实现多通道零均值归一化相关，积分图加速局部均值/方差 + 相同 NMS | 数值容差、30/30 命中、全尺寸性能不劣于 OpenCV |
| OpenCV 经典轮廓 | `imageproc` 有连通域/形态学，但边界和自适应阈值行为未证明一致 | 积分图均值阈值 + 3×3 闭运算 + 连通域 + 原过滤/显著度公式 | 合成夹具候选框、置信度、顺序、耗时一致 |
| `pyautogui`/`pyperclip` | `windows-sys` SendInput、剪贴板、全局热键、消息循环覆盖 | 直接 Win32，保留按下所有权、急停与遮挡复核 | 全部键鼠、真实输入优先、异常回收 |
| `tkinter` | 没有同形轻量 GUI；大型 GUI crate 不符合 5 MiB | Win32 owner-draw/GDI 原生窗口，统一 UI 线程和消息泵；保留动画、焦点和中英文 | 原生弹窗全部可见可用、键盘、DPI、启动更快 |
| PyYAML | `serde_yaml` 可解析，但 PyYAML 的布尔/null/数字/转义/重复键细节需 golden | 固定 YAML 库 + 当前配置与恶意输入 golden；不手写宽松解析器 | 现有配置逐值一致、坏输入 fail-closed |
| `difflib.SequenceMatcher` | `strsim` 的距离比不等同 SequenceMatcher ratio | 实现 Python 的最长匹配块递推 ratio 语义，固定候选排序 | 相同查询的候选、顺序、阈值一致 |
| `json`/hash/secret | `serde_json`、`sha2`、OS CSPRNG 可替代，但浮点/排序/Unicode/默认值需对照 | 建立操作指纹 golden 和跨版本 token 兼容规则 | 指纹逐字节一致、不可预测令牌 |
| `msvcrt.locking`/Winreg | `LockFile/UnlockFile`、注册表 API 覆盖 | 非阻塞文件锁、命名互斥体、原子替换、HKCU Run | 强杀释放、复出/让位、无残留自启 |
| `http.server`/urllib | `tiny_http` 或轻量 TCP/HTTP 实现；完整 reqwest/hyper 并非必需 | 回环、有界请求体、写锁、预算、结构化错误；复用同一异步模型 | /call、/health、/version、背压、超时一致 |
| `websocket-client` | `tungstenite` 同步 WS 或 `tokio-tungstenite` 均有；回环无需 TLS | 关闭 TLS 特性、持久 CDP session、按 target 绑定和代次失效 | AXTree/Box/DPR/遮挡、p95、连接成本 |
| `threading`/COM | `std::thread` + COM 初始化可替代； Tokio 非唯一选择 | 固定 UI/COM/IO 线程，必要时有界工作线程；取消控制独立 | 不死锁、不抢 UI、取消 p95≤100ms |
| `pathlib`/文件原子操作 | `std::path` + Win32 ReplaceFile/MoveFileEx；Windows 大小写/UNC/长路径需补 | 统一路径规范化、允许根、原子备份替换 | 路径穿越、UNC、大小写、覆盖写与回滚 |

## 3 必须承认的生态缺口

### 3.1 MCP 不是“换成 rmcp 就结束”

官方 [modelcontextprotocol/rust-sdk](https://github.com/modelcontextprotocol/rust-sdk) 提供 `rmcp` 和 Tokio 实现，但当前 DeskPilot 需要的不只是工具注册：

- initialize 中的英文 instructions；
- 32 个自定义 Schema、至少其一/条件必填/额外参数语义；
- 图片与文本混合内容块、降采样 scale；
- 进度通知、取消、超时、结构化错误和 stdout 纯净；
- 与现有 daemon 同步审批和写锁的协作。

必须比较 `rmcp` 全功能依赖与轻量 stdio 协议实现，任何选择都要通过真实 MCP 客户端互操作和体积门禁。高层宏不是必要条件，协议兼容才是。

### 3.2 UIA 高层 crate 与原生 COM 需要分工

[leexgone/uiautomation-rs](https://github.com/leexgone/uiautomation-rs) 已提供 UIA、Pattern、输入和可选截图，具备直接复用价值。与此同时，[windows-rs 的 UIA 示例](https://github.com/microsoft/windows-rs/blob/master/crates/samples/windows/uiautomation/src/main.rs) 证明可直接使用 `IUIAutomation`。

建议：

- 用 crate 快速证明普通窗口、树、Pattern 和输入行为。
- 对 Invoke/SelectionItem/Value/Text、IsOffscreen、退化矩形、嵌套同名、COM 线程和缓存逐项对照。
- ShellView、自定义 COM 和特殊 Provider 直接使用 `windows`，不让高层封装决定整个架构。
- 若 crate 不能覆盖或依赖体积超标，UIA 核心统一直接走系统 COM，避免维护两套行为。

### 3.3 OpenCV 的模板算法不能直接用 imageproc 代替

当前代码使用彩色 `cv2.TM_CCOEFF_NORMED`，而 [imageproc 的方法](https://docs.rs/imageproc/latest/imageproc/template_matching/enum.MatchTemplateMethod.html) 是灰度 `CrossCorrelationNormalized`。后者没有 OpenCV 的零均值归一化语义，直接替换会改变置信度和阈值命中。

同等且可能更优的方案：

- 对模板预计算多通道均值和归一化分母。
- 对场景建立多通道积分图，局部窗口均值与平方和 O(1) 计算。
- 使用与 OpenCV 相同的零均值归一化相关公式、边界处理和非极大值抑制。
- 按行并行仅在大图启用，避免小图线程开销。
- 以 OpenCV 输出作为 golden，验证数值容差、30/30 命中和全尺寸耗时。

### 3.4 Windows OCR 是替代引擎，不是 RapidOCR 的 API 包装

[windows-rs `OcrEngine`](https://microsoft.github.io/windows-docs-rs/doc/windows/Media/Ocr/struct.OcrEngine.html) 类型存在，[RecognizeAsync](https://github.com/MicrosoftDocs/winrt-api/blob/docs//windows.media.ocr/ocrengine_recognizeasync_614325911.md) 接收 `SoftwareBitmap`。但还需验证：

- 非打包桌面进程中的 WinRT 激活和异步等待；
- 中英文语言包存在/缺失；
- Lines/Words 到现有 `{text, position:[x1,y1,x2,y2]}` 的映射；
- 中文识别、误识别、矩形和 click_text 命中；
- 大图耗时、取消和资源释放。

只有这些全部通过，才能宣称无模型交付保留 OCR 价值。语言包缺失必须显式报 `OCR_LANGUAGE_UNAVAILABLE`，不得用空结果冒充。

### 3.5 动态 Shell COM 和原生 UI 没有现成快捷方式

桌面图标依赖 `IShellWindows/IFolderView/IEnumIDList`，Sentinel 依赖 ACL 命名管道、令牌完整性级和 WTS 代拉。`windows` 可以表达这些接口，但需要显式 vtable、GUID、引用计数和线程模型。

原生 UI 同样不适合换成大型 GUI 框架。应保留一个统一 UI 线程，用 Win32 owner-draw/GDI 实现审批、冻结、白名单和托盘，既控制体积，也避免 Tk 冷启动和跨线程问题。

### 3.6 Python 文本与配置细节是兼容风险

- `SequenceMatcher.ratio` 不等于普通 Levenshtein 相似度。
- PyYAML 与 serde_yaml 对特殊标量、转义和错误输入可能不同。
- `json.dumps(sort_keys/default=str)` 与 serde_json 对浮点、Unicode、非标准值的处理可能不同。
- `pathlib` 与 Windows 的大小写、UNC、长路径和符号链接语义需要专门规则。

这些都影响审批指纹、候选排序、策略加载和路径安全，必须建立 golden，而不是依赖“标准库看起来一样”。

## 4 性能不劣化并可能更好的方案

| 领域 | Python 当前成本 | Rust 优化路径 |
| --- | --- | --- |
| 启动 | PyInstaller 解包约 247 MiB，子进程弹窗冷启动明显 | 原生 exe、同进程 UI 子命令、无模型加载 |
| UIA | 全树 Python/COM 往返，3038 节点实测约 7 秒 | 局部 TreeScope/BuildCache、按代次复用元素、一次读取所需属性 |
| CDP | 每次新建连接成本显著 | 持久 WS/target/session、直接 frame target、减少 JSON 往返 |
| 模板匹配 | OpenCV 全尺寸多通道计算 | 积分图 O(1) 窗口统计、按尺寸并行、相同精度 |
| 截图 | mss/PIL 多次像素转换 | 共享像素缓冲，一次捕获后截图/OCR/标注复用 |
| OCR | ONNX 模型加载和推理 | 系统 OCR，无模型包；复用 SoftwareBitmap，按需初始化 |
| 原生 UI | Tk 子进程与冷启动 | Win32 消息线程和 owner-draw，低常驻内存 |
| 外部命令 | PowerShell/CIM/schtasks 查询进程和任务 | ToolHelp32、注册表、Task Scheduler COM、原生进程令牌 |
| 文件与锁 | Python 多线程锁和文件 IO | RAII 句柄、原子替换、写路径仅必要串行、只读并发 |
| 交付 | 多运行时与模型 | LTO/strip/体积特性裁剪、静态 CRT、无模型、NSIS/LZMA |

## 5 建议依赖边界

以下是**预算上限而非实测承诺**，用于 R0 判定哪些组合可继续：

| 组成 | 压缩体积预算 |
| --- | ---: |
| MCP/serde/YAML/错误与策略 | ≤1.0 MiB |
| Windows/Win32/UIA/Shell/COM | ≤1.2 MiB |
| CDP/WebSocket/HTTP | ≤0.5 MiB |
| WIC/PNG/JPEG/图像算法 | ≤0.8 MiB |
| 原生 UI/Sentinel/安装与迁移 | ≤0.5 MiB |
| 总预算余量 | ≥1.0 MiB |
| **目标合计** | **≤5.0 MiB** |

禁止把 `rmcp + Tokio + 全套 GUI + 通用 image/imageproc + TLS` 未裁剪地一次性引入。MCP 和 UIA 选型实验必须分别给出依赖树和增量，不能只给一个最终 exe 数字。

## 6 选型结论

1. **系统底座**：`windows` 或 `windows-sys`，覆盖所有 Windows 特权与 Shell 能力。
2. **MCP**：先比较 `rmcp` 与轻量 stdio 实现，兼容和体积共同决定。
3. **UIA**：高层 crate 与直接 COM 对照，最终只保留一套生产路径。
4. **网络**：回环轻量 HTTP + `tungstenite`/Tokio WebSocket，回环不启用 TLS。
5. **图像**：WIC/轻量编解码 + 自实现 ZNCC、经典轮廓和必要像素操作。
6. **OCR**：系统 `OcrEngine`，识别和语言差异单独验收。
7. **UI**：Win32 owner-draw，不引入完整 GUI 框架。
8. **性能**：持久连接、局部 UIA 缓存、积分图和共享像素缓冲作为一级需求，不是事后优化。
