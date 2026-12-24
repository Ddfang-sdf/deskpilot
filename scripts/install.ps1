#Requires -Version 5.1
<#
.SYNOPSIS
  DeskPilot 一键安装（ISS-0011 §3.2-D 公开入口）。

.DESCRIPTION
  下载或就地使用发行 zip → 解压落位（policy.yml 与 exe 同目录）→ 可选注册 MCP
  客户端 → 可选启动常驻 daemon 并验证 /health → 可选写开机自启。
  幂等：同参数重复执行结果一致（覆盖落位；注册先 remove 后 add；JSON 合并按键覆盖）。

.PARAMETER InstallDir
  安装目录，默认 C:\tools\deskpilot。

.PARAMETER LocalZip
  就地使用指定 zip（内网/离线场景）；缺省时从 GitHub releases/latest 下载。

.PARAMETER Client
  none | claude-code | claude-desktop | cursor | all，默认 none（不写任何客户端配置）。

.PARAMETER WithDaemon
  安装后启动常驻 daemon（deskpilot.exe --daemon）并验证 http://127.0.0.1:9420/health。

.PARAMETER AutoStart
  写开机自启（启动文件夹快捷方式，daemon 形态）。

.PARAMETER WithSentinel
  REQ-013:注册 DeskPilotSentinel 计划任务(SYSTEM/登录拉起/HIGHEST)并创建
  管理员独占哨兵审计目录(需管理员权限,一次性 UAC)。

.PARAMETER RemoveSentinel
  REQ-013:仅摘除 DeskPilotSentinel 计划任务并清理哨兵审计目录。

.PARAMETER Uninstall
  完整卸载：停止本安装目录的 daemon，清理客户端注册/自启/Sentinel，摘除 exe 与出厂策略；保留 policy.local.yml、审计和浏览器 profile。

.EXIT CODES
  0 成功；2 zip 获取失败；3 解压落位失败；4 客户端注册失败；5 daemon 启动/验证失败；6 自启写入失败；7 哨兵任务注册/摘除失败。

.EXAMPLE
  powershell -ExecutionPolicy Bypass -File install.ps1 -Client claude-code -WithDaemon -AutoStart
.EXAMPLE
  powershell -ExecutionPolicy Bypass -File install.ps1 -LocalZip D:\pkgs\deskpilot-v0.3.1-windows-x64.zip -InstallDir D:\tools\deskpilot -Client all
#>
[CmdletBinding()]
param(
  [string]$InstallDir = "C:\tools\deskpilot",
  [string]$LocalZip = "",
  [ValidateSet("none", "claude-code", "claude-desktop", "cursor", "all")]
  [string]$Client = "none",
  [switch]$WithDaemon,
  [switch]$AutoStart,
  [switch]$WithSentinel,
  [switch]$RemoveSentinel,
  [switch]$Uninstall
)

$ErrorActionPreference = "Stop"

function Fail([int]$Code, [string]$Msg) {
  if ($script:InstallTransaction -and $script:InstallTransaction.Active) {
    Restore-InstallTransaction
  }
  Write-Host "[install] FAILED($Code): $Msg"
  exit $Code
}

$script:InstallTransaction = $null

function Stop-InstalledProcesses([string]$Dir) {
  $target = (Join-Path $Dir "deskpilot.exe").ToLowerInvariant()
  Get-CimInstance Win32_Process -Filter "Name='deskpilot.exe'" -ErrorAction SilentlyContinue |
    Where-Object { $_.ExecutablePath -and $_.ExecutablePath.ToLowerInvariant() -eq $target } |
    ForEach-Object {
      Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue
      Wait-Process -Id $_.ProcessId -Timeout 5 -ErrorAction SilentlyContinue
    }
}

function Start-InstallTransaction {
  $backup = Join-Path $env:TEMP ("deskpilot-rollback-" + [guid]::NewGuid().ToString("N"))
  New-Item -ItemType Directory -Force $backup | Out-Null
  $script:InstallTransaction = @{ Active = $true; RestartDaemon = $false; Files = @(); BackupDir = $backup }
  $existing = Get-CimInstance Win32_Process -Filter "Name='deskpilot.exe'" -ErrorAction SilentlyContinue |
    Where-Object { $_.ExecutablePath -and $_.ExecutablePath.ToLowerInvariant() -eq (Join-Path $InstallDir "deskpilot.exe").ToLowerInvariant() }
  $script:InstallTransaction.RestartDaemon = @($existing).Count -gt 0
  if ($script:InstallTransaction.RestartDaemon) { Stop-InstalledProcesses $InstallDir }
  foreach ($name in @("deskpilot.exe", "policy.yml", "policy.local.yml")) {
    $source = Join-Path $InstallDir $name
    $existed = Test-Path $source
    $script:InstallTransaction.Files += @{ Name = $name; Existed = $existed }
    if ($existed) { Copy-Item $source (Join-Path $backup $name) -Force }
  }
}

function Restore-InstallTransaction {
  $transaction = $script:InstallTransaction
  if (-not $transaction -or -not $transaction.Active) { return }
  Stop-InstalledProcesses $InstallDir
  foreach ($file in $transaction.Files) {
    $target = Join-Path $InstallDir $file.Name
    $backup = Join-Path $transaction.BackupDir $file.Name
    if ($file.Existed) {
      Copy-Item $backup $target -Force
    } elseif (Test-Path $target) {
      Remove-Item $target -Force
    }
  }
  $transaction.Active = $false
  Remove-Item $transaction.BackupDir -Recurse -Force -ErrorAction SilentlyContinue
  if ($transaction.RestartDaemon) {
    Start-Process (Join-Path $InstallDir "deskpilot.exe") -ArgumentList "--daemon" -WindowStyle Hidden
  }
}

function Complete-InstallTransaction {
  if (-not $script:InstallTransaction) { return }
  Remove-Item $script:InstallTransaction.BackupDir -Recurse -Force -ErrorAction SilentlyContinue
  $script:InstallTransaction.Active = $false
}

function Unregister-Json([string]$ConfigPath, [string]$ExpectedExe) {
  if (-not (Test-Path $ConfigPath)) { return }
  $cfg = Get-Content $ConfigPath -Raw -Encoding UTF8 | ConvertFrom-Json
  if (-not $cfg.mcpServers) { return }
  $property = $cfg.mcpServers.PSObject.Properties["deskpilot"]
  if ($property -and $property.Value.command -eq $ExpectedExe) {
    $cfg.mcpServers.PSObject.Properties.Remove("deskpilot") | Out-Null
    ConvertTo-Json $cfg -Depth 10 | Out-File $ConfigPath -Encoding utf8
  }
}

# ---------- REQ-013:哨兵任务摘除(卸载路径,独立分支) ----------
if ($RemoveSentinel) {
  & cmd /c "schtasks /delete /tn DeskPilotSentinel /f >nul 2>&1" | Out-Null
  $sentAudit = Join-Path $env:ProgramFiles "DeskPilot\sentinel-audit"
  if (Test-Path $sentAudit) { Remove-Item $sentAudit -Recurse -Force }
  Write-Host "[install] DeskPilotSentinel 计划任务与哨兵审计目录已摘除"
  exit 0
}

if ($Uninstall) {
  $exePath = Join-Path $InstallDir "deskpilot.exe"
  Stop-InstalledProcesses $InstallDir

  $startup = Join-Path ([Environment]::GetFolderPath("Startup")) "DeskPilot.lnk"
  if (Test-Path $startup) {
    $ws = New-Object -ComObject WScript.Shell
    $link = $ws.CreateShortcut($startup)
    if ($link.TargetPath -eq $exePath) { Remove-Item $startup -Force }
  }
  $runKey = Get-ItemProperty "HKCU:\Software\Microsoft\Windows\CurrentVersion\Run" -Name "DeskPilotDaemon" -ErrorAction SilentlyContinue
  if ($runKey -and $runKey.DeskPilotDaemon -like "*$exePath*") {
    Remove-ItemProperty "HKCU:\Software\Microsoft\Windows\CurrentVersion\Run" -Name "DeskPilotDaemon" -Force
  }

  Unregister-Json (Join-Path $env:APPDATA "Claude\claude_desktop_config.json") $exePath
  Unregister-Json (Join-Path $env:USERPROFILE ".cursor\mcp.json") $exePath
  $claude = Get-Command claude -ErrorAction SilentlyContinue
  if ($claude) {
    $current = & cmd /c "claude mcp get deskpilot 2>nul" | Out-String
    if ($current -like "*$exePath*") { & claude mcp remove deskpilot | Out-Null }
  }

  & cmd /c "schtasks /query /tn DeskPilotSentinel >nul 2>&1" | Out-Null
  if ($LASTEXITCODE -eq 0) {
    $isAdmin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltinRole]::Administrator)
    if (-not $isAdmin) { Fail 7 "卸载 Sentinel 需管理员权限;程序文件尚未摘除,请以管理员重试" }
    & cmd /c "schtasks /delete /tn DeskPilotSentinel /f >nul 2>&1" | Out-Null
    if ($LASTEXITCODE -ne 0) { Fail 7 "卸载 Sentinel 任务失败(exit $LASTEXITCODE)" }
    $sentAudit = Join-Path $env:ProgramFiles "DeskPilot\sentinel-audit"
    if (Test-Path $sentAudit) { Remove-Item $sentAudit -Recurse -Force }
  }
  if (Test-Path $exePath) { Remove-Item $exePath -Force }
  $policyPath = Join-Path $InstallDir "policy.yml"
  if (Test-Path $policyPath) { Remove-Item $policyPath -Force }
  if ((Test-Path $InstallDir) -and -not (Get-ChildItem $InstallDir -Force | Select-Object -First 1)) {
    Remove-Item $InstallDir -Force
  }
  Write-Host "[install] 卸载完成;程序/进程/注册/自启已清理,用户 local/审计/profile 保留"
  exit 0
}

# ---------- 1. 定位/下载 zip ----------
$zip = $null
if ($LocalZip -ne "") {
  if (-not (Test-Path $LocalZip)) { Fail 2 "LocalZip 不存在: $LocalZip" }
  $zip = (Resolve-Path $LocalZip).Path
} else {
  try {
    $rel = Invoke-RestMethod "https://api.github.com/repos/Ddfang-sdf/deskpilot/releases/latest" -Headers @{ "User-Agent" = "deskpilot-install" }
    $asset = $rel.assets | Where-Object { $_.name -like "deskpilot-*-windows-x64.zip" } | Select-Object -First 1
    if (-not $asset) { Fail 2 "latest release 中未找到 deskpilot-*-windows-x64.zip 资产" }
    $zip = Join-Path $env:TEMP $asset.name
    Invoke-WebRequest $asset.browser_download_url -OutFile $zip
  } catch {
    if ($PSItem.Exception.Message -notmatch "未找到") { Fail 2 "下载失败: $($PSItem.Exception.Message)" } else { throw }
  }
}
Write-Host "[install] zip: $zip"

# ---------- 2. 解压落位（幂等：覆盖） ----------
try {
  $stage = Join-Path $env:TEMP ("deskpilot-install-" + [guid]::NewGuid().ToString("N"))
  Add-Type -AssemblyName System.IO.Compression.FileSystem
  [System.IO.Compression.ZipFile]::ExtractToDirectory($zip, $stage)
  $exe = Get-ChildItem $stage -Recurse -Filter deskpilot.exe | Select-Object -First 1
  $pol = Get-ChildItem $stage -Recurse -Filter policy.yml | Select-Object -First 1
  if (-not $exe -or -not $pol) { Fail 3 "zip 内缺 deskpilot.exe 或 policy.yml" }
  New-Item -ItemType Directory -Force $InstallDir | Out-Null
  Start-InstallTransaction
  # ISS-0030 F：覆盖出厂策略前,把旧策略中用户入白的差额迁入 policy.local.yml
  # (尽力而为:迁移失败时警告并继续安装,用户重新审批即可恢复)
  # ISS-0032 A4:PowerShell 原生进程非零退出不抛异常——try/catch 拦不住,
  # 必须显式查 $LASTEXITCODE
  $existingPol = Join-Path $InstallDir "policy.yml"
  if (Test-Path $existingPol) {
    try {
      & $exe.FullName --migrate-policy $existingPol $pol.FullName (Join-Path $InstallDir "policy.local.yml") | Out-Null
      if ($LASTEXITCODE -ne 0) {
        Write-Host "[install] 入白迁移失败(退出码 $LASTEXITCODE),跳过并继续;重新审批可恢复"
      }
    } catch {
      Write-Host "[install] 入白迁移不可用,跳过(重新审批可恢复): $($PSItem.Exception.Message)"
    }
  }
  Copy-Item $exe.FullName (Join-Path $InstallDir "deskpilot.exe") -Force
  Copy-Item $pol.FullName (Join-Path $InstallDir "policy.yml") -Force
  Remove-Item $stage -Recurse -Force
} catch {
  Fail 3 "解压落位失败: $($PSItem.Exception.Message)"
}
$exePath = Join-Path $InstallDir "deskpilot.exe"
Write-Host "[install] 落位: $InstallDir"

# ---------- 3. 客户端注册 ----------
function Register-ClaudeCode {
  # 与手工命令完全等价：先 remove（未注册时报错可忽略）后 add，幂等不堆积。
  # 经 cmd /c 重定向，避免 PS5.1 把原生命令 stderr 包成 NativeCommandError。
  & cmd /c "claude mcp remove deskpilot >nul 2>&1" | Out-Null
  & claude mcp add deskpilot -- "$exePath" | Out-Null
  if ($LASTEXITCODE -ne 0) { Fail 4 "claude mcp add 失败(exit $LASTEXITCODE)" }
  Write-Host "[install] 已注册 Claude Code: claude mcp add deskpilot -- `"$exePath`""
}

function Register-Json([string]$ConfigPath) {
  # JSON 合并：mcpServers.deskpilot 按键覆盖（幂等），既有 server 保留。
  $cfg = $null
  if (Test-Path $ConfigPath) {
    try { $cfg = Get-Content $ConfigPath -Raw -Encoding UTF8 | ConvertFrom-Json }
    catch { Fail 4 "客户端配置 JSON 无法解析: $ConfigPath" }
  }
  if (-not $cfg) { $cfg = [pscustomobject]@{} }
  if (-not ($cfg.PSObject.Properties.Name -contains "mcpServers")) {
    $cfg | Add-Member -NotePropertyName mcpServers -NotePropertyValue ([pscustomobject]@{})
  }
  $entry = [pscustomobject]@{ command = $exePath }
  if ($cfg.mcpServers.PSObject.Properties.Name -contains "deskpilot") {
    $cfg.mcpServers.deskpilot = $entry
  } else {
    $cfg.mcpServers | Add-Member -NotePropertyName deskpilot -NotePropertyValue $entry
  }
  $dir = Split-Path $ConfigPath -Parent
  if (-not (Test-Path $dir)) { New-Item -ItemType Directory -Force $dir | Out-Null }
  ConvertTo-Json $cfg -Depth 10 | Out-File $ConfigPath -Encoding utf8
  Write-Host "[install] 已写入: $ConfigPath"
}

if ($Client -ne "none") {
  try {
    if ($Client -in @("claude-code", "all")) { Register-ClaudeCode }
    if ($Client -in @("claude-desktop", "all")) {
      Register-Json (Join-Path $env:APPDATA "Claude\claude_desktop_config.json")
    }
    if ($Client -in @("cursor", "all")) {
      Register-Json (Join-Path $env:USERPROFILE ".cursor\mcp.json")
    }
  } catch {
    Fail 4 "客户端注册失败: $($PSItem.Exception.Message)"
  }
}

# ---------- 4. 启动 daemon 并验证 ----------
if ($WithDaemon -or ($script:InstallTransaction -and $script:InstallTransaction.RestartDaemon)) {
  $targetExe = $exePath.ToLowerInvariant()
  $installedDaemon = {
    Get-CimInstance Win32_Process -Filter "Name='deskpilot.exe'" -ErrorAction SilentlyContinue |
      Where-Object { $_.ExecutablePath -and $_.ExecutablePath.ToLowerInvariant() -eq $targetExe -and $_.CommandLine -like "*--daemon*" }
  }
  if (-not (& $installedDaemon)) {
    Start-Process $exePath -ArgumentList "--daemon" -WindowStyle Hidden
  }
  $daemonPort = if ($env:DESKPILOT_DAEMON_PORT) { [int]$env:DESKPILOT_DAEMON_PORT } else { 9420 }
  $healthy = $false
  for ($i = 0; $i -lt 20; $i++) {
    try {
      $h = Invoke-RestMethod "http://127.0.0.1:$daemonPort/health" -TimeoutSec 2
      if ($h.status -eq "ok" -and (& $installedDaemon)) { $healthy = $true; break }
    } catch { Start-Sleep -Milliseconds 500 }
  }
  if (-not $healthy) { Fail 5 "daemon 启动后 /health 验证未通过（10 秒内目标 exe 未提供健康响应）" }
  Write-Host "[install] daemon 在线: http://127.0.0.1:$daemonPort/health"
}

# ---------- 5. 开机自启 ----------
if ($AutoStart) {
  try {
    $startup = [Environment]::GetFolderPath("Startup")
    $ws = New-Object -ComObject WScript.Shell
    $lnk = $ws.CreateShortcut((Join-Path $startup "DeskPilot.lnk"))
    $lnk.TargetPath = $exePath
    $lnk.Arguments = "--daemon"
    $lnk.Save()
  } catch { Fail 6 "自启写入失败: $($PSItem.Exception.Message)" }
  Write-Host "[install] 开机自启已写入（启动文件夹 DeskPilot.lnk）"
}

# ---------- 5b. REQ-013 冻结哨兵:SYSTEM 计划任务+管理员独占审计目录 ----------
if ($WithSentinel) {
  $isAdmin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()
    ).IsInRole([Security.Principal.WindowsBuiltinRole]::Administrator)
  if (-not $isAdmin) { Fail 7 "哨兵注册需管理员权限(一次性 UAC):请以管理员重跑并加 -WithSentinel" }
  # 幂等:重复安装=覆盖注册(/f);SYSTEM/登录拉起/HIGHEST 三要素
  & schtasks /create /tn "DeskPilotSentinel" /ru SYSTEM /rl HIGHEST /sc onlogon `
    /tr "`"$exePath`" --sentinel" /f | Out-Null
  if ($LASTEXITCODE -ne 0) { Fail 7 "DeskPilotSentinel 计划任务注册失败(exit $LASTEXITCODE)" }
  # 哨兵事件审计目录:管理员独占(不用 ProgramData 默认用户可写位置)——
  # 去继承,仅 SYSTEM 与 Administrators 完全控制
  $sentAudit = Join-Path $env:ProgramFiles "DeskPilot\sentinel-audit"
  New-Item -ItemType Directory -Force $sentAudit | Out-Null
  & icacls $sentAudit /inheritance:d | Out-Null
  & icacls $sentAudit /remove:g "Authenticated Users" "BUILTIN\Users" 2>$null | Out-Null
  & icacls $sentAudit /grant:r "NT AUTHORITY\SYSTEM:(OI)(CI)F" "BUILTIN\Administrators:(OI)(CI)F" | Out-Null
  if ($LASTEXITCODE -ne 0) { Fail 7 "哨兵审计目录 ACL 收紧失败(exit $LASTEXITCODE)" }
  Write-Host "[install] DeskPilotSentinel 计划任务已注册(SYSTEM/onlogon/HIGHEST);审计目录: $sentAudit"
}

Complete-InstallTransaction

# ---------- 6. 验证输出 ----------
Write-Host "[install] OK"
Write-Host "  exe:    $exePath"
Write-Host "  policy: $(Join-Path $InstallDir 'policy.yml')"
Write-Host "  client: $Client"
Write-Host "  验证: 重启客户端后对 AI 说「用 deskpilot 截个屏」"
exit 0
