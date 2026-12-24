use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct Policy {
    pub whitelist: BTreeMap<String, String>,
    pub terminal_apps: BTreeSet<String>,
    pub revoked: BTreeSet<String>,
    pub l2_keys: BTreeSet<String>,
    pub l3_keys: BTreeSet<String>,
    pub input_scenario_keys: BTreeSet<String>,
    pub input_control_types: BTreeSet<String>,
    pub binding_ttl: f64,
    pub approval_ttl: f64,
    pub wait_poll_interval: f64,
    pub wait_timeout_max: f64,
    pub input_max_chars: usize,
    pub corner_hold_ms: u64,
    pub freeze_remind_interval: f64,
    pub audit_dir: PathBuf,
    pub idle_timeout_minutes: f64,
    pub logs_max_age_days: f64,
    pub shots_max_age_days: f64,
    pub shots_max_bytes: u64,
    pub cleanup_grace_seconds: f64,
    pub cleanup_interval_seconds: f64,
    pub detector_weights_dir: Option<String>,
    pub progress_guard_enabled: bool,
}

impl Default for Policy {
    fn default() -> Self {
        Self {
            whitelist: BTreeMap::new(),
            terminal_apps: BTreeSet::new(),
            revoked: BTreeSet::new(),
            l2_keys: BTreeSet::new(),
            l3_keys: BTreeSet::new(),
            input_scenario_keys: BTreeSet::new(),
            input_control_types: BTreeSet::new(),
            binding_ttl: 600.0,
            approval_ttl: 90.0,
            wait_poll_interval: 0.5,
            wait_timeout_max: 300.0,
            input_max_chars: 65536,
            corner_hold_ms: 1000,
            freeze_remind_interval: 180.0,
            audit_dir: PathBuf::from("audit"),
            idle_timeout_minutes: 0.0,
            logs_max_age_days: 90.0,
            shots_max_age_days: 90.0,
            shots_max_bytes: 471859200,
            cleanup_grace_seconds: 600.0,
            cleanup_interval_seconds: 3600.0,
            detector_weights_dir: None,
            progress_guard_enabled: false,
        }
    }
}

fn fail(message: impl Into<String>) -> String {
    format!("策略非法：{}", message.into())
}

fn value_start(input: &str, index: usize) -> bool {
    input[..index]
        .chars()
        .rev()
        .find(|character| !matches!(character, ' ' | '\t' | '\r'))
        .map(|character| matches!(character, '\n' | ':' | '-' | '[' | '{' | ','))
        .unwrap_or(true)
}

fn yaml_11_bools(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut output = String::with_capacity(input.len());
    let mut index = 0;
    let mut quote = 0u8;
    while index < bytes.len() {
        if quote != 0 {
            let character = input[index..].chars().next().unwrap();
            output.push(character);
            index += character.len_utf8();
            if character as u32 == quote as u32 {
                if index < bytes.len() && bytes[index] == quote {
                    output.push(bytes[index] as char);
                    index += 1;
                } else {
                    quote = 0;
                }
            } else if character == '\\' && quote == b'"' && index < bytes.len() {
                let escaped = input[index..].chars().next().unwrap();
                output.push(escaped);
                index += escaped.len_utf8();
            }
            continue;
        }
        if matches!(bytes[index], b'\'' | b'"') {
            quote = bytes[index];
            output.push(bytes[index] as char);
            index += 1;
            continue;
        }
        if bytes[index] == b'#' {
            let end = bytes[index..]
                .iter()
                .position(|byte| *byte == b'\n')
                .map(|offset| index + offset)
                .unwrap_or(bytes.len());
            output.push_str(&input[index..end]);
            index = end;
            continue;
        }
        if value_start(input, index)
            && (bytes[index].is_ascii_digit()
                || (matches!(bytes[index], b'-' | b'+')
                    && index + 1 < bytes.len()
                    && bytes[index + 1].is_ascii_digit()))
        {
            let end = input[index..]
                .char_indices()
                .find(|(_, character)| {
                    matches!(
                        character,
                        ' ' | '\t' | '\r' | '\n' | ',' | ']' | '}' | '#' | ':'
                    )
                })
                .map(|(offset, _)| index + offset)
                .unwrap_or(bytes.len());
            let token = &input[index..end];
            let (negative, digits) = if let Some(value) = token.strip_prefix('-') {
                (true, value)
            } else if let Some(value) = token.strip_prefix('+') {
                (false, value)
            } else {
                (false, token)
            };
            if digits.len() > 1
                && digits.starts_with('0')
                && digits
                    .chars()
                    .all(|character| matches!(character, '0'..='7'))
            {
                let magnitude = i64::from_str_radix(digits, 8).unwrap();
                output.push_str(&if negative { -magnitude } else { magnitude }.to_string());
                index = end;
                continue;
            }
            if let Some(exponent) = token.find(['e', 'E']) {
                let exponent_text = &token[exponent + 1..];
                if !exponent_text.starts_with(['+', '-']) && token.parse::<f64>().is_ok() {
                    output.push('\'');
                    output.push_str(token);
                    output.push('\'');
                    index = end;
                    continue;
                }
            }
        }
        let mut replaced = false;
        for (word, boolean) in [
            ("yes", "true"),
            ("no", "false"),
            ("on", "true"),
            ("off", "false"),
        ] {
            if bytes[index].is_ascii()
                && index + word.len() <= bytes.len()
                && input.is_char_boundary(index + word.len())
                && input[index..index + word.len()].eq_ignore_ascii_case(word)
            {
                let before = input[..index]
                    .chars()
                    .rev()
                    .find(|character| !matches!(character, ' ' | '\t' | '\r'));
                let after = input[index + word.len()..]
                    .chars()
                    .find(|character| !matches!(character, ' ' | '\t' | '\r'));
                let before_ok = before
                    .map(|character| matches!(character, '\n' | ':' | '-' | '[' | '{' | ','))
                    .unwrap_or(true);
                let after_ok = after
                    .map(|character| matches!(character, '\n' | ':' | ']' | '}' | ',' | '#'))
                    .unwrap_or(true);
                if before_ok && after_ok {
                    output.push_str(boolean);
                    index += word.len();
                    replaced = true;
                    break;
                }
            }
        }
        if !replaced {
            let character = input[index..].chars().next().unwrap();
            output.push(character);
            index += character.len_utf8();
        }
    }
    output
}

fn read_yaml(path: &Path) -> Result<Value, String> {
    if !path.is_file() {
        return Err(format!("策略文件不存在: {}", path.display()));
    }
    let text =
        std::fs::read_to_string(path).map_err(|error| format!("策略文件读取失败: {error}"))?;
    serde_yaml::from_str(&yaml_11_bools(&text))
        .map_err(|error| format!("策略文件解析失败: {error}"))
}

fn required<'a>(value: &'a Value, key: &str) -> Result<&'a Value, String> {
    value
        .get(key)
        .ok_or_else(|| fail(format!("缺少必填节: {key}")))
}

fn string_set(value: &Value, name: &str, normalize: bool) -> Result<BTreeSet<String>, String> {
    let items = value
        .as_array()
        .ok_or_else(|| fail(format!("{name} 必须为列表")))?;
    Ok(items
        .iter()
        .map(|value| {
            let text = match value {
                Value::String(text) => text.clone(),
                other => other.to_string(),
            };
            let text = text.trim();
            if normalize {
                text.to_lowercase()
            } else {
                text.to_string()
            }
        })
        .collect())
}

fn positive_number(value: &Value, name: &str, allow_zero: bool) -> Result<f64, String> {
    let number = value
        .as_f64()
        .ok_or_else(|| fail(format!("{name} 必须为数值")))?;
    if number.is_nan() || (!allow_zero && number <= 0.0) || (allow_zero && number < 0.0) {
        return Err(fail(format!("{name} 数值越界")));
    }
    Ok(number)
}

fn optional_positive_u64(value: Option<&Value>, name: &str, default: u64) -> Result<u64, String> {
    match value {
        None => Ok(default),
        Some(value) => value
            .as_u64()
            .filter(|number| *number > 0)
            .ok_or_else(|| fail(format!("{name} 必须为正整数"))),
    }
}

fn merge_local(data: &mut Value, path: &Path) -> Result<BTreeSet<String>, String> {
    let mut revoked = BTreeSet::new();
    if !path.is_file() {
        return Ok(revoked);
    }
    let local = read_yaml(path).map_err(|error| format!("用户策略数据: {error}"))?;
    let local = local
        .as_object()
        .ok_or_else(|| fail("用户策略数据顶层必须为映射"))?;
    if local
        .get("whitelist")
        .is_some_and(|value| !value.is_array() && !value.is_null())
    {
        return Err(fail("用户策略数据 whitelist 必须为列表"));
    }
    let extra: Vec<_> = local
        .keys()
        .filter(|key| key.as_str() != "whitelist")
        .cloned()
        .collect();
    if !extra.is_empty() {
        return Err(fail(format!("用户策略数据仅允许 whitelist 键: {extra:?}")));
    }
    let mut merged = BTreeMap::new();
    for entry in required(data, "whitelist")?
        .as_array()
        .into_iter()
        .flatten()
    {
        if let Some(process) = entry.get("process").and_then(Value::as_str) {
            merged.insert(process.trim().to_lowercase(), entry.clone());
        }
    }
    for entry in local
        .get("whitelist")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let entry = entry
            .as_object()
            .ok_or_else(|| fail("用户策略数据 whitelist 条目必须为映射"))?;
        let process = entry
            .get("process")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_lowercase();
        if process.is_empty() {
            return Err(fail("用户策略数据 whitelist 条目缺 process"));
        }
        let level = entry
            .get("max_level")
            .ok_or_else(|| fail(format!("用户策略数据条目 {process} 缺 max_level 键")))?;
        if level.is_null() {
            merged.remove(&process);
            revoked.insert(process);
        } else {
            let level = level.as_str().unwrap_or("").trim().to_uppercase();
            if !["L0", "L1", "L2"].contains(&level.as_str()) {
                return Err(fail(format!("用户策略数据级别非法: {level}")));
            }
            merged.insert(
                process.clone(),
                serde_json::json!({"process": process, "max_level": level}),
            );
            revoked.remove(&process);
        }
    }
    data["whitelist"] = Value::Array(merged.into_values().collect());
    Ok(revoked)
}

pub fn load(path: &Path, local_path: &Path) -> Result<Policy, String> {
    let mut data = read_yaml(path)?;
    if !data.is_object() {
        return Err(fail("顶层必须为映射"));
    }
    for section in [
        "whitelist",
        "terminal_apps",
        "keys",
        "timeouts",
        "audit_dir",
    ] {
        required(&data, section)?;
    }
    let revoked = merge_local(&mut data, local_path)?;
    let mut whitelist = BTreeMap::new();
    for entry in required(&data, "whitelist")?
        .as_array()
        .ok_or_else(|| fail("whitelist 必须为列表"))?
    {
        let entry = entry
            .as_object()
            .ok_or_else(|| fail("whitelist 条目必须为映射"))?;
        let process = entry
            .get("process")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_lowercase();
        if process.is_empty() || process.contains(['/', '\\']) {
            return Err(fail(format!("进程名非法: {process}")));
        }
        let level = entry
            .get("max_level")
            .and_then(Value::as_str)
            .unwrap_or("L2")
            .trim()
            .to_uppercase();
        if !["L0", "L1", "L2"].contains(&level.as_str()) {
            return Err(fail(format!(
                "白名单级别上限非法: {level}（进程 {process}）"
            )));
        }
        whitelist.insert(process, level);
    }
    let terminal_apps = string_set(required(&data, "terminal_apps")?, "terminal_apps", true)?;
    let keys = required(&data, "keys")?;
    let l2_keys = string_set(required(keys, "l2_allow")?, "keys.l2_allow", true)?;
    let l3_keys = string_set(required(keys, "l3_controlled")?, "keys.l3_controlled", true)?;
    let input_scenario_value = keys
        .get("input_scenario_keys")
        .cloned()
        .unwrap_or_else(|| serde_json::json!(["backspace"]));
    let input_control_value = keys
        .get("input_control_types")
        .cloned()
        .unwrap_or_else(|| serde_json::json!(["Edit", "Document"]));
    let input_scenario_keys = string_set(&input_scenario_value, "keys.input_scenario_keys", true)?;
    let input_control_types = string_set(&input_control_value, "keys.input_control_types", false)?;
    let timeouts = required(&data, "timeouts")?;
    let binding_ttl = positive_number(
        required(timeouts, "binding_ttl")?,
        "timeouts.binding_ttl",
        false,
    )?;
    let approval_ttl = positive_number(
        required(timeouts, "approval_ttl")?,
        "timeouts.approval_ttl",
        false,
    )?;
    let wait_poll_interval = positive_number(
        required(timeouts, "wait_poll_interval")?,
        "timeouts.wait_poll_interval",
        false,
    )?;
    let wait_timeout_max = positive_number(
        required(timeouts, "wait_timeout_max")?,
        "timeouts.wait_timeout_max",
        false,
    )?;
    let idle_timeout_minutes = positive_number(
        timeouts
            .get("idle_timeout_minutes")
            .unwrap_or(&Value::from(0)),
        "timeouts.idle_timeout_minutes",
        true,
    )?;
    for section in ["limits", "estop", "cleanup"] {
        if data.get(section).is_some_and(|value| !value.is_object()) {
            return Err(fail(format!("{section} 必须为映射")));
        }
    }
    let input_max_chars = optional_positive_u64(
        data.pointer("/limits/input_max_chars"),
        "limits.input_max_chars",
        65536,
    )?;
    let corner_hold_ms = optional_positive_u64(
        data.pointer("/estop/corner_hold_ms"),
        "estop.corner_hold_ms",
        1000,
    )?;
    let freeze_remind_interval = match data.pointer("/estop/freeze_remind_interval") {
        Some(value) => positive_number(value, "estop.freeze_remind_interval", false)?,
        None => 180.0,
    };
    let cleanup = data
        .get("cleanup")
        .cloned()
        .unwrap_or_else(|| serde_json::json!({}));
    let logs_max_age_days = match cleanup.get("logs_max_age_days") {
        Some(value) => positive_number(value, "cleanup.logs_max_age_days", false)?,
        None => 90.0,
    };
    let shots_max_age_days = match cleanup.get("shots_max_age_days") {
        Some(value) => positive_number(value, "cleanup.shots_max_age_days", false)?,
        None => 90.0,
    };
    let shots_max_bytes = optional_positive_u64(
        cleanup.get("shots_max_bytes"),
        "cleanup.shots_max_bytes",
        471859200,
    )?;
    let cleanup_grace_seconds = match cleanup.get("cleanup_grace_seconds") {
        Some(value) => positive_number(value, "cleanup.cleanup_grace_seconds", true)?,
        None => 600.0,
    };
    let cleanup_interval_seconds = match cleanup.get("cleanup_interval_seconds") {
        Some(value) => positive_number(value, "cleanup.cleanup_interval_seconds", true)?,
        None => 3600.0,
    };
    let audit_text = required(&data, "audit_dir")?.as_str().unwrap_or("").trim();
    if audit_text.is_empty() {
        return Err(fail("audit_dir 不能为空"));
    }
    let audit_path = PathBuf::from(audit_text);
    let audit_dir = if audit_path.is_absolute() {
        audit_path
    } else {
        std::env::current_exe()
            .ok()
            .and_then(|executable| executable.parent().map(Path::to_path_buf))
            .unwrap_or_else(|| {
                path.parent()
                    .unwrap_or_else(|| Path::new("."))
                    .to_path_buf()
            })
            .join(audit_path)
    };
    let detector_weights_dir = data
        .get("detector_weights_dir")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string);
    Ok(Policy {
        whitelist,
        terminal_apps,
        revoked,
        l2_keys,
        l3_keys,
        input_scenario_keys,
        input_control_types,
        binding_ttl,
        approval_ttl,
        wait_poll_interval,
        wait_timeout_max,
        input_max_chars: input_max_chars as usize,
        corner_hold_ms,
        freeze_remind_interval,
        audit_dir,
        idle_timeout_minutes,
        logs_max_age_days,
        shots_max_age_days,
        shots_max_bytes,
        cleanup_grace_seconds,
        cleanup_interval_seconds,
        detector_weights_dir,
        progress_guard_enabled: data
            .get("progress_guard_enabled")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    })
}

pub fn paths_from_env() -> (PathBuf, PathBuf) {
    let exe_dir = std::env::current_exe()
        .unwrap_or_else(|_| PathBuf::from("."))
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .to_path_buf();
    let policy = std::env::var_os("DESKPILOT_POLICY_PATH")
        .map(PathBuf::from)
        .unwrap_or_else(|| exe_dir.join("policy.yml"));
    let local = std::env::var_os("DESKPILOT_LOCAL_POLICY_PATH")
        .map(PathBuf::from)
        .unwrap_or_else(|| policy.with_file_name("policy.local.yml"));
    (policy, local)
}

pub fn migrate_policy(old: &Path, new: &Path, local_path: &Path) -> Result<usize, String> {
    let old = read_yaml(old)?;
    let new = read_yaml(new)?;
    let names = |value: &Value| -> BTreeSet<String> {
        value
            .get("whitelist")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|entry| entry.get("process").and_then(Value::as_str))
            .map(|process| process.trim().to_lowercase())
            .collect()
    };
    let new_names = names(&new);
    let mut local_names = if local_path.is_file() {
        names(&read_yaml(local_path)?)
    } else {
        BTreeSet::new()
    };
    let mut local = if local_path.is_file() {
        read_yaml(local_path)?
    } else {
        serde_json::json!({"whitelist": []})
    };
    let entries = local
        .get_mut("whitelist")
        .and_then(Value::as_array_mut)
        .ok_or_else(|| fail("用户策略数据 whitelist 必须为列表"))?;
    let mut migrated = 0usize;
    for entry in old
        .get("whitelist")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(process) = entry.get("process").and_then(Value::as_str) else {
            continue;
        };
        let process = process.trim().to_lowercase();
        if !new_names.contains(&process) && !local_names.contains(&process) {
            entries.push(entry.clone());
            local_names.insert(process);
            migrated += 1;
        }
    }
    if migrated > 0 {
        if local_path.is_file() {
            std::fs::copy(local_path, local_path.with_extension("yml.bak"))
                .map_err(|error| format!("用户策略备份失败: {error}"))?;
        }
        let temporary = local_path.with_extension("yml.tmp");
        std::fs::write(
            &temporary,
            serde_yaml::to_string(&local).map_err(|error| error.to_string())?,
        )
        .map_err(|error| format!("迁移临时文件写入失败: {error}"))?;
        std::fs::rename(temporary, local_path).map_err(|error| format!("迁移替换失败: {error}"))?;
    }
    Ok(migrated)
}

pub fn write_permanent_grant(local_path: &Path, process: &str, level: &str) -> Result<(), String> {
    if !["L0", "L1", "L2"].contains(&level) {
        return Err(fail("永久授权参数非法"));
    }
    write_local_entry(local_path, process, Some(level))
}

pub fn write_tombstone(local_path: &Path, process: &str) -> Result<(), String> {
    write_local_entry(local_path, process, None)
}

fn write_local_entry(local_path: &Path, process: &str, level: Option<&str>) -> Result<(), String> {
    let process = process.trim().to_lowercase();
    if process.is_empty() {
        return Err(fail("永久授权参数非法"));
    }
    let mut local = if local_path.is_file() {
        read_yaml(local_path)?
    } else {
        serde_json::json!({"whitelist": []})
    };
    let object = local
        .as_object_mut()
        .ok_or_else(|| fail("用户策略数据顶层必须为映射"))?;
    let entries = object
        .entry("whitelist")
        .or_insert_with(|| Value::Array(Vec::new()))
        .as_array_mut()
        .ok_or_else(|| fail("用户策略数据 whitelist 必须为列表"))?;
    entries.retain(|entry| {
        entry
            .get("process")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_lowercase()
            != process
    });
    entries.push(serde_json::json!({"process": process, "max_level": level}));
    if local_path.is_file() {
        let backup = local_path.with_extension("yml.bak");
        std::fs::copy(local_path, backup).map_err(|error| format!("用户策略备份失败: {error}"))?;
    }
    let temporary = local_path.with_extension("yml.tmp");
    std::fs::write(
        &temporary,
        serde_yaml::to_string(&local).map_err(|error| error.to_string())?,
    )
    .map_err(|error| format!("用户策略临时文件写入失败: {error}"))?;
    std::fs::rename(&temporary, local_path).map_err(|error| format!("用户策略替换失败: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base() -> &'static str {
        "whitelist: [{process: notepad.exe, max_level: L2}]\nterminal_apps: [cmd.exe]\nkeys: {l2_allow: [enter], l3_controlled: [delete]}\ntimeouts: {binding_ttl: 600, approval_ttl: 90, wait_poll_interval: 0.5, wait_timeout_max: 300}\naudit_dir: ./audit\n"
    }

    #[test]
    fn yaml_11_compatibility_preserves_quotes() {
        let converted = yaml_11_bools("a: yes\nb: 'no'\nc: 077\nd: 1.0e20\n");
        let value: Value = serde_yaml::from_str(&converted).unwrap();
        assert_eq!(value["a"], true);
        assert_eq!(value["b"], "no");
        assert_eq!(value["c"], 63);
        assert_eq!(value["d"], "1.0e20");
    }

    #[test]
    fn decimal_idle_timeout_is_not_scaled() {
        let root = std::env::temp_dir().join(format!("dp-policy-decimal-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let policy = root.join("policy.yml");
        std::fs::write(
            &policy,
            base().replace(
                "wait_timeout_max: 300}",
                "wait_timeout_max: 300, idle_timeout_minutes: 0.02}",
            ),
        )
        .unwrap();
        assert_eq!(yaml_11_bools("v: 0.02"), "v: 0.02");
        let direct: Value = serde_yaml::from_str("v: 0.02").unwrap();
        assert_eq!(direct["v"].as_f64().unwrap(), 0.02);
        let loaded = load(&policy, &root.join("local.yml")).unwrap();
        assert!(
            (loaded.idle_timeout_minutes - 0.02).abs() < 1e-9,
            "{}",
            loaded.idle_timeout_minutes
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn migration_preserves_local_tombstones_and_adds_only_factory_delta() {
        let root = std::env::temp_dir().join(format!("dp-policy-migrate-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let old = root.join("old.yml");
        let new = root.join("new.yml");
        let local = root.join("policy.local.yml");
        std::fs::write(&old, base().replace("notepad.exe", "legacy.exe").replace("whitelist: [{process: legacy.exe, max_level: L2}]", "whitelist: [{process: legacy.exe, max_level: L2}, {process: notepad.exe, max_level: L2}]")).unwrap();
        std::fs::write(&new, base()).unwrap();
        std::fs::write(
            &local,
            "whitelist:\n  - {process: notepad.exe, max_level: null}\n",
        )
        .unwrap();
        assert_eq!(migrate_policy(&old, &new, &local).unwrap(), 1);
        let migrated = read_yaml(&local).unwrap();
        let entries = migrated["whitelist"].as_array().unwrap();
        assert_eq!(entries.len(), 2);
        assert!(
            entries
                .iter()
                .any(|entry| entry["process"] == "notepad.exe" && entry["max_level"].is_null())
        );
        assert!(
            entries
                .iter()
                .any(|entry| entry["process"] == "legacy.exe" && entry["max_level"] == "L2")
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn local_tombstone_and_explicit_restore_are_exclusive() {
        let root = std::env::temp_dir().join(format!("dp-policy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let policy = root.join("policy.yml");
        let local = root.join("policy.local.yml");
        std::fs::write(&policy, base()).unwrap();
        std::fs::write(
            &local,
            "whitelist: [{process: notepad.exe, max_level: null}]",
        )
        .unwrap();
        let loaded = load(&policy, &local).unwrap();
        assert!(!loaded.whitelist.contains_key("notepad.exe"));
        assert!(loaded.revoked.contains("notepad.exe"));
        std::fs::write(&local, "whitelist: [{process: notepad.exe, max_level: L1}]").unwrap();
        let loaded = load(&policy, &local).unwrap();
        assert_eq!(loaded.whitelist["notepad.exe"], "L1");
        assert!(!loaded.revoked.contains("notepad.exe"));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn malformed_local_cannot_relax_other_security_settings() {
        let root = std::env::temp_dir().join(format!("dp-policy-bad-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let policy = root.join("policy.yml");
        let local = root.join("policy.local.yml");
        std::fs::write(&policy, base()).unwrap();
        std::fs::write(&local, "whitelist: []\napproval_ttl: 0").unwrap();
        assert!(load(&policy, &local).is_err());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn permanent_grant_replaces_tombstone_atomically() {
        let root = std::env::temp_dir().join(format!("dp-policy-grant-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let policy = root.join("policy.yml");
        let local = root.join("policy.local.yml");
        std::fs::write(&policy, base()).unwrap();
        std::fs::write(
            &local,
            "whitelist: [{process: custom.exe, max_level: null}]",
        )
        .unwrap();
        write_permanent_grant(&local, "custom.exe", "L2").unwrap();
        let loaded = load(&policy, &local).unwrap();
        assert_eq!(loaded.whitelist["custom.exe"], "L2");
        assert!(!loaded.revoked.contains("custom.exe"));
        assert!(local.with_extension("yml.bak").is_file());
        std::fs::remove_dir_all(root).unwrap();
    }
}
