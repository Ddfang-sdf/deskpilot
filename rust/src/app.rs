use crate::approval::{Decision, DialogKind};
use crate::audit::AuditLogger;
use crate::binding::{BindingManager, WindowProbe};
use crate::estop::EstopMonitor;
use crate::native::{RealWindowProbe, WindowInfo};
use crate::policy::{Policy, paths_from_env};
use crate::request::CancellationToken;
use crate::{native, tool_result, uia};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::atomic::AtomicUsize;
use std::sync::{Arc, Mutex};
use std::time::Instant;

pub struct AppState {
    pub policy: Policy,
    pub bindings: BindingManager,
    pub audit: AuditLogger,
    pub estop: Arc<EstopMonitor>,
    pub pressed: crate::input::PressedTracker,
    pub browser_instance: Mutex<Option<crate::browser::BrowserInstance>>,
    pub browser_client: Mutex<Option<crate::browser::WebSocket>>,
    pub browser_job: Mutex<Option<crate::browser::OwnedJob>>,
    pub browser_guardian: Mutex<Option<std::process::Child>>,
    pub last_screenshot: Mutex<Option<crate::screenshot::Observation>>,
    pub uia_cache: Mutex<BTreeMap<String, isize>>,
    pub som_cache: Mutex<BTreeMap<i64, crate::vision::SomEntry>>,
    pub detect_cache: Mutex<BTreeMap<i64, (isize, Instant)>>,
    pub repeat_counts: Mutex<BTreeMap<String, u8>>,
    pub progress_counts: Mutex<BTreeMap<String, u8>>,
    pub last_activity: Mutex<Instant>,
    pub active_writes: AtomicUsize,
    pub host_approval: Option<crate::host_approval::HostApprovalConfig>,
    session_caps: Mutex<BTreeMap<String, String>>,
    l3_scopes: Mutex<BTreeSet<String>>,
    revoked_runtime: Mutex<BTreeSet<String>>,
    local_path: PathBuf,
}

impl AppState {
    pub fn load() -> Result<Arc<Self>, String> {
        let (policy, local) = paths_from_env();
        let app = Self::new(crate::policy::load(&policy, &local)?)?;
        app.start_runtime();
        Ok(app)
    }

    pub fn new(mut policy: Policy) -> Result<Arc<Self>, String> {
        if policy.audit_dir.is_relative() {
            let executable =
                std::env::current_exe().map_err(|error| format!("当前 exe 路径不可得: {error}"))?;
            let directory = executable
                .parent()
                .ok_or_else(|| "当前 exe 目录不可得".to_string())?;
            policy.audit_dir = directory.join(&policy.audit_dir);
        }
        if let Some(path) = std::env::var_os("DESKPILOT_AUDIT_DIR") {
            policy.audit_dir = PathBuf::from(path);
        }
        let start = Instant::now();
        let probe: Arc<dyn WindowProbe> = Arc::new(RealWindowProbe);
        let bindings = BindingManager::new(
            probe,
            policy.binding_ttl,
            Arc::new(move || start.elapsed().as_secs_f64()),
        );
        let audit = AuditLogger::new(&policy.audit_dir);
        let _ = audit.record_events(&[("策略加载", "ok"), ("服务启动", "rust")]);
        let audit_for_estop = audit.clone();
        let estop = Arc::new(EstopMonitor::new(
            policy.corner_hold_ms,
            Some(Arc::new(move |event, detail| {
                let _ = audit_for_estop.record_event(event, detail);
            })),
        ));
        Ok(Arc::new(Self {
            policy,
            bindings,
            audit,
            estop,
            pressed: crate::input::PressedTracker::new(),
            browser_instance: Mutex::new(None),
            browser_client: Mutex::new(None),
            browser_job: Mutex::new(None),
            browser_guardian: Mutex::new(None),
            last_screenshot: Mutex::new(None),
            uia_cache: Mutex::new(BTreeMap::new()),
            som_cache: Mutex::new(BTreeMap::new()),
            detect_cache: Mutex::new(BTreeMap::new()),
            repeat_counts: Mutex::new(BTreeMap::new()),
            progress_counts: Mutex::new(BTreeMap::new()),
            last_activity: Mutex::new(Instant::now()),
            active_writes: AtomicUsize::new(0),
            host_approval: crate::host_approval::HostApprovalConfig::from_env()?,
            session_caps: Mutex::new(BTreeMap::new()),
            l3_scopes: Mutex::new(BTreeSet::new()),
            revoked_runtime: Mutex::new(BTreeSet::new()),
            local_path: paths_from_env().1,
        }))
    }

    fn start_runtime(self: &Arc<Self>) {
        crate::monitor::start(self);
    }

    pub fn call(
        self: &Arc<Self>,
        tool: &str,
        params: &Value,
        cancelled: &CancellationToken,
    ) -> Value {
        *self
            .last_activity
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = Instant::now();
        if self.estop.is_frozen() {
            let started = Instant::now();
            let result = EstopMonitor::rejected();
            let level = if matches!(
                tool,
                "wait_for_window" | "wait_for_element" | "move" | "attach" | "detach"
            ) {
                "L1"
            } else {
                "L0"
            };
            let _ = self.audit.record(tool, params, level, &result, started, "");
            return result;
        }
        match tool {
            "attach" => self.attach(params, cancelled),
            "detach" => self.detach(params),
            "request_remove_from_whitelist" => self.request_remove(params, cancelled),
            "launch_app" | "activate_window" | "set_window_rect" | "click_element"
            | "type_element" | "click" | "click_text" | "type_text" | "key" | "set_clipboard"
            | "drag" | "mouse_down" | "mouse_up" | "hold" | "scroll" | "browser_click"
            | "browser_type" => crate::write::call(self, tool, params, cancelled),
            _ => {
                let started = Instant::now();
                let result = match tool {
                    "get_ui_tree" => uia::get_ui_tree(params, cancelled, &self.bindings),
                    "get_clickable_map" => crate::vision::clickable_map(self, params, cancelled),
                    "list_desktop_icons" => {
                        crate::desktop_icons::call(params, cancelled, &self.bindings)
                    }
                    "template_match" => crate::vision::template_match(params),
                    "move" => crate::operations::move_mouse(params),
                    "ocr" => crate::ocr::call(params, cancelled),
                    "browser_snapshot" => crate::browser::snapshot(self, params, cancelled),
                    "browser_get_rect" => crate::browser::get_rect(self, params, cancelled),
                    "get_clipboard" => match crate::clipboard::get_text() {
                        Ok(text) => tool_result(true, "", "ok", json!({"text": text})),
                        Err(error) => tool_result(false, "INTERNAL_ERROR", error, Value::Null),
                    },
                    "screenshot" => {
                        let policy_root = paths_from_env()
                            .0
                            .parent()
                            .unwrap_or_else(|| std::path::Path::new("."))
                            .to_path_buf();
                        let roots = vec![policy_root, self.policy.audit_dir.clone()];
                        crate::screenshot::call(
                            params,
                            &self.policy.audit_dir,
                            &roots,
                            &self.audit,
                            &self.last_screenshot,
                        )
                    }
                    "wait_for_element" => {
                        uia::wait_for_element(params, cancelled, &self.policy, &self.bindings)
                    }
                    _ => native::call(tool, params, cancelled, &self.policy),
                };
                let level = if matches!(tool, "wait_for_window" | "wait_for_element" | "move") {
                    "L1"
                } else {
                    "L0"
                };
                let _ = self.audit.record_session(
                    tool,
                    params,
                    level,
                    &result,
                    started,
                    "",
                    params.get("_aaw_session_id").and_then(Value::as_str),
                );
                result
            }
        }
    }

    fn attach(&self, params: &Value, cancelled: &CancellationToken) -> Value {
        let started = Instant::now();
        if let Some(error) = native::secure_desktop_error() {
            return error;
        }
        let params_map = match params.as_object() {
            Some(value) => value,
            None => return tool_result(false, "INVALID_PARAMS", "参数必须为映射", Value::Null),
        };
        let title = match optional_string(params_map, "title") {
            Ok(value) => value,
            Err(error) => return error,
        };
        let process = match optional_string(params_map, "process") {
            Ok(value) => value,
            Err(error) => return error,
        };
        let hwnd = match optional_hwnd(params_map) {
            Ok(value) => value,
            Err(error) => return error,
        };
        let aaw_session_id = match optional_string(params_map, "_aaw_session_id") {
            Ok(value) => value,
            Err(error) => return error,
        };
        if title.is_none() && process.is_none() && hwnd.is_none() {
            return tool_result(
                false,
                "INVALID_PARAMS",
                "参数 title/hwnd/process 至少提供一个",
                Value::Null,
            );
        }
        let candidates = match native::find_windows(title, process, hwnd) {
            Ok(value) => value,
            Err(error) => {
                return tool_result(
                    false,
                    "INTERNAL_ERROR",
                    format!("服务内部异常: {error}"),
                    Value::Null,
                );
            }
        };
        if candidates.is_empty() {
            return tool_result(
                false,
                "TARGET_NOT_FOUND",
                "未找到目标窗口，可用 find_window 确认目标是否存在",
                Value::Null,
            );
        }
        if candidates.len() > 1 {
            let data = json!({"candidates": candidates.iter().map(WindowInfo::to_json).collect::<Vec<_>>()});
            return tool_result(
                false,
                "AMBIGUOUS_TARGET",
                "目标窗口不唯一，请改用句柄指定",
                data,
            );
        }
        let window = &candidates[0];
        let process = window.process.trim().to_lowercase();
        let effective_level = if self.policy.terminal_apps.contains(&process) {
            "L3"
        } else {
            "L1"
        };
        let mut cap = self.cap_of(&process, aaw_session_id);
        if cap.is_none() && self.is_revoked(&process) {
            let message = format!(
                "目标进程 {process} 已被人类从白名单移出：该决定长期有效，重复请求不会改变结果；如需恢复授权，须由人类在白名单管理窗口中主动操作"
            );
            return self.audited(
                params,
                tool_result(false, "REVOKED_BY_HUMAN", message, Value::Null),
                started,
                "",
            );
        }
        if process == "deskpilot.exe" {
            return self.audited(
                params,
                tool_result(
                    false,
                    "NOT_WHITELISTED",
                    "目标进程 deskpilot.exe 未经本地授权（该进程受系统保护，不可加入白名单）",
                    Value::Null,
                ),
                started,
                "",
            );
        }
        if self.policy.terminal_apps.contains(&process) && cap.is_none() {
            cap = Some("L3".to_string());
        }
        if let Some(cap) = cap.as_deref() {
            if level_rank(effective_level) > level_rank(cap) {
                return self.audited_with_level(
                    params,
                    tool_result(
                        false,
                        "POLICY_VIOLATION",
                        format!("操作级别 {effective_level} 超出该进程白名单条目上限 {cap}"),
                        Value::Null,
                    ),
                    started,
                    "",
                    effective_level,
                );
            }
        }
        if self.policy.terminal_apps.contains(&process) || cap.is_none() {
            if let Err(error) = self.human_approval(
                &process,
                &window.title,
                effective_level,
                aaw_session_id,
                cancelled,
            ) {
                return self.audited_with_level(params, error, started, "", effective_level);
            }
        }
        if let Some(error) = native::secure_desktop_error() {
            return error;
        }
        if !RealWindowProbe.hwnd_alive(window.hwnd)
            || RealWindowProbe.process_of(window.hwnd) != process
        {
            return tool_result(
                false,
                "WINDOW_GONE",
                "审批等待期间目标窗口已消失或进程已替换",
                Value::Null,
            );
        }
        let approved = tool_result(true, "", "ok", Value::Null);
        if self
            .audit
            .record_session(
                "attach",
                params,
                effective_level,
                &approved,
                started,
                "",
                aaw_session_id,
            )
            .is_err()
        {
            return tool_result(
                false,
                "AUDIT_FAILURE",
                "审计写盘失败，操作未执行",
                Value::Null,
            );
        }
        match self.bindings.create(
            window.hwnd,
            &window.process,
            window.rect,
            Some(&window.title),
            aaw_session_id,
        ) {
            Ok(record) => tool_result(
                true,
                "",
                "attach 成功",
                json!({"token": record.token, "hwnd": record.hwnd, "process": record.process_name, "rect": record.window_rect}),
            ),
            Err(error) => tool_result(
                false,
                "INTERNAL_ERROR",
                format!("绑定令牌生成失败: {error}"),
                Value::Null,
            ),
        }
    }

    fn detach(&self, params: &Value) -> Value {
        let started = Instant::now();
        if let Some(error) = native::secure_desktop_error() {
            return error;
        }
        let Some(token) = params.get("token") else {
            return tool_result(false, "INVALID_PARAMS", "缺少必填参数: token", Value::Null);
        };
        let Some(token) = token.as_str() else {
            return tool_result(
                false,
                "INVALID_PARAMS",
                "参数 token 必须为字符串",
                Value::Null,
            );
        };
        let Some(record) = self.bindings.validate(Some(token)) else {
            let result = tool_result(
                false,
                "NO_BINDING",
                "无有效绑定：请先 attach；原绑定可能已超时或窗口已关",
                Value::Null,
            );
            return self.audited(params, result, started, token);
        };
        let approved = tool_result(true, "", "ok", Value::Null);
        if self
            .audit
            .record_session(
                "detach",
                params,
                "L1",
                &approved,
                started,
                token,
                record.session_id.as_deref(),
            )
            .is_err()
        {
            return tool_result(
                false,
                "AUDIT_FAILURE",
                "审计写盘失败，操作未执行",
                Value::Null,
            );
        }
        self.bindings.detach(token);
        debug_assert_eq!(record.token, token);
        tool_result(true, "", "已解绑", Value::Null)
    }

    pub fn remove_local(&self, process: &str) -> Result<bool, String> {
        let process = process.trim().to_lowercase();
        if process.is_empty() || process.contains(['/', '\\']) {
            return Err("进程名为空或含路径分隔符".into());
        }
        if self.cap_of(&process, None).is_none() {
            return Ok(false);
        }
        if self.policy.whitelist.contains_key(&process) {
            crate::policy::write_tombstone(&self.local_path, &process)?;
            self.revoked_runtime
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .insert(process.clone());
        }
        let removed = self
            .session_caps
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .remove(&process)
            .is_some()
            || self.policy.whitelist.contains_key(&process);
        if removed {
            let _ = self.audit.record_event("白名单移除", &process);
        }
        Ok(removed)
    }

    pub fn whitelist_snapshot(&self) -> Value {
        let session = self
            .session_caps
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone();
        let revoked = self
            .revoked_runtime
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone();
        json!({"static": self.policy.whitelist, "session": session, "revoked": revoked})
    }

    fn request_remove(&self, params: &Value, cancelled: &CancellationToken) -> Value {
        let started = Instant::now();
        let Some(process) = params.get("process").and_then(Value::as_str) else {
            return tool_result(
                false,
                "INVALID_PARAMS",
                "参数 process 必须为字符串",
                Value::Null,
            );
        };
        let process = process.trim().to_lowercase();
        if process.is_empty() || process.contains(['/', '\\']) {
            return tool_result(
                false,
                "INVALID_PARAMS",
                "进程名为空或含路径分隔符",
                Value::Null,
            );
        }
        let mut removed = false;
        if self.cap_of(&process, None).is_some() {
            let decision = crate::approval::request(
                DialogKind::Remove,
                &process,
                "白名单撤回",
                self.policy.approval_ttl,
                cancelled,
            );
            if matches!(decision, Ok(Decision::ApproveOnce)) {
                if self.policy.whitelist.contains_key(&process) {
                    if let Err(error) = crate::policy::write_tombstone(&self.local_path, &process) {
                        return tool_result(
                            false,
                            "INTERNAL_ERROR",
                            format!("撤回写盘失败: {error}"),
                            Value::Null,
                        );
                    }
                    self.revoked_runtime
                        .lock()
                        .unwrap_or_else(|error| error.into_inner())
                        .insert(process.clone());
                }
                removed = self
                    .session_caps
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .remove(&process)
                    .is_some()
                    || self.policy.whitelist.contains_key(&process);
                if removed {
                    let _ = self.audit.record_event("白名单移除-经AI请求", &process);
                    let _ = self.audit.record_event("白名单移除", &process);
                }
            }
        }
        let result = tool_result(true, "", "ok", json!({"removed": removed}));
        let _ = self.audit.record(
            "request_remove_from_whitelist",
            params,
            "L1",
            &result,
            started,
            "",
        );
        result
    }

    pub(crate) fn is_revoked(&self, process: &str) -> bool {
        self.policy.revoked.contains(process)
            || self
                .revoked_runtime
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .contains(process)
    }

    pub(crate) fn cap_of(&self, process: &str, session_id: Option<&str>) -> Option<String> {
        if self.is_revoked(process) {
            return None;
        }
        let key = format!("{}:{process}", session_id.unwrap_or(""));
        self.session_caps
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .get(&key)
            .cloned()
            .or_else(|| self.policy.whitelist.get(process).cloned())
    }

    pub(crate) fn l3_approval(
        &self,
        tool: &str,
        binding: &crate::binding::BindingRecord,
        norm_key: &str,
        cancelled: &CancellationToken,
    ) -> Result<(), Value> {
        let terminal = self.policy.terminal_apps.contains(&binding.process_name);
        let scope = format!(
            "{}:{tool}:{}:{norm_key}",
            binding.session_id.as_deref().unwrap_or(""),
            binding.hwnd
        );
        if !terminal
            && self
                .l3_scopes
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .contains(&scope)
        {
            return Ok(());
        }
        let decision = if let Some(host) = &self.host_approval {
            host.request(
                binding.session_id.as_deref(),
                tool,
                &binding.process_name,
                &binding.window_title,
                "L3",
                self.policy.approval_ttl,
                cancelled,
            )
            .map_err(|error| {
                tool_result(
                    false,
                    "HOST_APPROVAL_FAILED",
                    format!("宿主审批失败: {error}"),
                    Value::Null,
                )
            })?
        } else {
            crate::approval::request(
                DialogKind::L3,
                &binding.process_name,
                &binding.window_title,
                self.policy.approval_ttl,
                cancelled,
            )
            .map_err(|error| {
                tool_result(
                    false,
                    "INTERNAL_ERROR",
                    format!("原生审批通道失败: {error}"),
                    Value::Null,
                )
            })?
        };
        match decision {
            Decision::ApproveOnce => Ok(()),
            Decision::ApproveSession => {
                if !terminal {
                    self.l3_scopes
                        .lock()
                        .unwrap_or_else(|error| error.into_inner())
                        .insert(scope);
                }
                Ok(())
            }
            Decision::Timeout => Err(tool_result(
                false,
                "APPROVAL_TIMEOUT",
                "审批超时：人类未在时限内裁决",
                Value::Null,
            )),
            Decision::Cancelled => Err(tool_result(
                false,
                "CANCELLED",
                "Request cancelled",
                Value::Null,
            )),
            _ => Err(tool_result(
                false,
                "APPROVAL_DENIED",
                "受控操作未获人类批准",
                Value::Null,
            )),
        }
    }

    pub(crate) fn human_approval(
        &self,
        process: &str,
        title: &str,
        level: &str,
        session_id: Option<&str>,
        cancelled: &CancellationToken,
    ) -> Result<(), Value> {
        if self.host_approval.is_some() && session_id.is_some() {
            return Ok(());
        }
        let kind = if level == "L3" {
            DialogKind::L3
        } else {
            DialogKind::Enroll
        };
        let decision = if let Some(host) = &self.host_approval {
            host.request(
                session_id,
                "enroll",
                process,
                title,
                level,
                self.policy.approval_ttl,
                cancelled,
            )
            .map_err(|error| {
                tool_result(
                    false,
                    "HOST_APPROVAL_FAILED",
                    format!("宿主审批失败: {error}"),
                    Value::Null,
                )
            })?
        } else {
            crate::approval::request(kind, process, title, self.policy.approval_ttl, cancelled)
                .map_err(|error| {
                    tool_result(
                        false,
                        "INTERNAL_ERROR",
                        format!("原生审批通道失败: {error}"),
                        Value::Null,
                    )
                })?
        };
        match decision {
            Decision::ApproveOnce => {
                if kind == DialogKind::Enroll {
                    self.session_caps
                        .lock()
                        .unwrap_or_else(|error| error.into_inner())
                        .insert(
                            format!("{}:{process}", session_id.unwrap_or("")),
                            "L2".into(),
                        );
                }
                Ok(())
            }
            Decision::ApproveSession if kind == DialogKind::L3 => Ok(()),
            Decision::ApproveAlways if kind == DialogKind::Enroll => {
                crate::policy::write_permanent_grant(&self.local_path, process, "L2").map_err(
                    |error| {
                        tool_result(
                            false,
                            "INTERNAL_ERROR",
                            format!("永久授权写盘失败: {error}"),
                            Value::Null,
                        )
                    },
                )?;
                self.session_caps
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .insert(
                        format!("{}:{process}", session_id.unwrap_or("")),
                        "L2".into(),
                    );
                let _ = self.audit.record_event("白名单入白-永久", process);
                Ok(())
            }
            Decision::Timeout => Err(tool_result(
                false,
                "APPROVAL_TIMEOUT",
                format!(
                    "入白审批超时：人类未在时限内裁决，请留意本地审批弹窗后重新发起：{process}"
                ),
                Value::Null,
            )),
            Decision::Cancelled => Err(tool_result(
                false,
                "CANCELLED",
                "Request cancelled",
                Value::Null,
            )),
            _ => Err(tool_result(
                false,
                "APPROVAL_DENIED",
                format!("非白名单进程未获人类授权：{process}"),
                Value::Null,
            )),
        }
    }

    fn audited(&self, params: &Value, result: Value, started: Instant, token: &str) -> Value {
        self.audited_with_level(params, result, started, token, "L1")
    }

    fn audited_with_level(
        &self,
        params: &Value,
        result: Value,
        started: Instant,
        token: &str,
        level: &str,
    ) -> Value {
        let tool = if result["error_code"] == "NO_BINDING" {
            "detach"
        } else {
            "attach"
        };
        let _ = self.audit.record_session(
            tool,
            params,
            level,
            &result,
            started,
            token,
            params.get("_aaw_session_id").and_then(Value::as_str),
        );
        result
    }
}

impl AppState {
    pub fn shutdown(&self) {
        let owned = self
            .browser_job
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .is_some()
            || self
                .browser_instance
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .as_ref()
                .is_some_and(|instance| instance.owned);
        *self
            .browser_job
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = None;
        *self
            .browser_client
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = None;
        let instance = self
            .browser_instance
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take();
        if let Some(instance) = instance.filter(|instance| instance.owned) {
            let _ = std::process::Command::new("taskkill")
                .args(["/PID", &instance.pid.to_string(), "/T", "/F"])
                .output();
        }
        if owned {
            let _ = crate::browser::cleanup_profile(&crate::browser::profile());
            let _ = self.audit.record_event("共管实例回收", "managed");
        }
        if let Some(mut guardian) = self
            .browser_guardian
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take()
        {
            let _ = guardian.kill();
            let _ = guardian.wait();
        }
    }
}

impl Drop for AppState {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn optional_string<'a>(
    params: &'a serde_json::Map<String, Value>,
    name: &str,
) -> Result<Option<&'a str>, Value> {
    match params.get(name) {
        None => Ok(None),
        Some(Value::String(value)) => Ok(Some(value)),
        Some(_) => Err(tool_result(
            false,
            "INVALID_PARAMS",
            format!("参数 {name} 必须为字符串"),
            Value::Null,
        )),
    }
}

fn optional_hwnd(params: &serde_json::Map<String, Value>) -> Result<Option<i64>, Value> {
    match params.get("hwnd") {
        None => Ok(None),
        Some(value) => value.as_i64().map(Some).ok_or_else(|| {
            tool_result(false, "INVALID_PARAMS", "参数 hwnd 必须为整数", Value::Null)
        }),
    }
}

fn level_rank(level: &str) -> u8 {
    match level {
        "L0" => 0,
        "L1" => 1,
        "L2" => 2,
        "L3" => 3,
        _ => 255,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_audit_dir_is_anchored_to_executable() {
        let app = AppState::new(Policy::default()).unwrap();
        assert!(app.policy.audit_dir.is_absolute());
        assert!(app.policy.audit_dir.ends_with("audit"));
    }

    #[test]
    fn levels_are_strictly_ordered() {
        assert!(level_rank("L0") < level_rank("L1"));
        assert!(level_rank("L1") < level_rank("L2"));
        assert!(level_rank("L2") < level_rank("L3"));
        assert_eq!(level_rank("unknown"), 255);
    }
}
