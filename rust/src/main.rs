use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};

fn daemon_port() -> Result<u16, String> {
    match std::env::var("DESKPILOT_DAEMON_PORT") {
        Ok(value) => value
            .parse::<u16>()
            .map_err(|_| format!("DESKPILOT_DAEMON_PORT 非法: {value}")),
        Err(std::env::VarError::NotPresent) => Ok(9420),
        Err(error) => Err(error.to_string()),
    }
}

fn run() -> Result<(), String> {
    unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) }
        .map_err(|error| format!("设置 PMv2 DPI 失败: {error}"))?;
    match std::env::args().nth(1).as_deref() {
        None => deskpilot::protocol::run_stdio().map_err(|error| error.to_string()),
        Some("--daemon") => deskpilot::service::run_daemon(daemon_port()?),
        Some("--sentinel") => deskpilot::sentinel_platform::run_server(),
        Some("--browser-guardian") => {
            let arguments: Vec<String> = std::env::args().collect();
            if arguments.len() != 4 {
                Err("用法: deskpilot.exe --browser-guardian <owner-pid> <profile>".into())
            } else {
                let owner = arguments[2]
                    .parse::<u32>()
                    .map_err(|error| format!("浏览器守护 owner-pid 非法: {error}"))?;
                deskpilot::browser::run_guardian(owner, std::path::Path::new(&arguments[3]))
            }
        }
        Some("--cursor-guardian") => {
            let arguments: Vec<String> = std::env::args().collect();
            if arguments.len() != 5 {
                Err(
                    "用法: deskpilot.exe --cursor-guardian <owner-pid> <ready-event> <stop-event>"
                        .into(),
                )
            } else {
                let owner = arguments[2]
                    .parse::<u32>()
                    .map_err(|error| format!("光标守护 owner-pid 非法: {error}"))?;
                deskpilot::cursor_guardian::run_cursor_guardian(owner, &arguments[3], &arguments[4])
            }
        }
        Some("--freeze-card") => deskpilot::freeze_card::run(),
        Some("--migrate-policy") => {
            let arguments: Vec<String> = std::env::args().collect();
            if arguments.len() != 5 {
                Err(
                    "用法: deskpilot.exe --migrate-policy <old.yml> <new.yml> <policy.local.yml>"
                        .into(),
                )
            } else {
                deskpilot::policy::migrate_policy(
                    std::path::Path::new(&arguments[2]),
                    std::path::Path::new(&arguments[3]),
                    std::path::Path::new(&arguments[4]),
                )
                .map(|_| ())
            }
        }
        Some(argument) => Err(format!("未知子命令: {argument}")),
    }
}

fn main() {
    if let Err(error) = run() {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
