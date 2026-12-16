$ErrorActionPreference = 'Stop'
$root = $PSScriptRoot
if (-not $root) { $root = (Get-Location).Path }
$bin = Join-Path $root 'bin'
$src = Join-Path $root 'src-tauri\target\release\agent-cockpit.exe'
if (-not (Test-Path $src)) { Write-Error "build output missing: $src"; exit 1 }

$stamp = Get-Date -Format 'yyyyMMdd-HHmmss'
$target = Join-Path $bin 'AgentCockpit.exe'
if (Test-Path $target) {
    $bak = Join-Path $bin ("AgentCockpit.exe.bak-{0}-pre-astudio" -f $stamp)
    Move-Item -Path $target -Destination $bak -Force
}
Copy-Item -Path $src -Destination $target -Force
$adapterSource = Join-Path $root 'src-tauri\target\release\codex-shared-resume.exe'
if (-not (Test-Path -LiteralPath $adapterSource)) { throw 'Shared resume adapter build is missing' }
foreach ($directory in @($bin, (Join-Path $env:USERPROFILE '.agent-cockpit\bin'))) {
    New-Item -ItemType Directory -Path $directory -Force | Out-Null
    $adapterTarget = Join-Path $directory 'codex-shared-resume.exe'
    if (Test-Path -LiteralPath $adapterTarget) { Move-Item -LiteralPath $adapterTarget -Destination ($adapterTarget + '.bak-' + $stamp) }
    Copy-Item -LiteralPath $adapterSource -Destination $adapterTarget
}

# 先请正在跑的实例自己退出，退不干净再强杀。
# 强杀会让 WebView2 的 Local Storage（LevelDB）尾部只落半条记录，下次启动恢复时
# 报 "checksum mismatch" 把尾部整段丢掉——"今天已提醒过"这类标记正好写在尾部，
# 于是每次启动都当成没提醒过（2026-12-03「每次打开都弹临期提醒」就是这么来的）。
# 旧版 exe 还不认 --quit，第一次换件会走到下面的兜底强杀，之后都是优雅退出。
if (Get-Process -Name AgentCockpit -ErrorAction SilentlyContinue) {
    try { Start-Process -FilePath $target -ArgumentList '--quit' -Wait -WindowStyle Hidden } catch {}
    $quitBy = [DateTime]::UtcNow.AddSeconds(8)
    while ([DateTime]::UtcNow -lt $quitBy -and (Get-Process -Name AgentCockpit -ErrorAction SilentlyContinue)) {
        Start-Sleep -Milliseconds 200
    }
    if (Get-Process -Name AgentCockpit -ErrorAction SilentlyContinue) {
        Write-Warning 'running instance did not exit on --quit; falling back to Stop-Process'
        Get-Process -Name AgentCockpit -ErrorAction SilentlyContinue | Stop-Process -Force
        Start-Sleep -Milliseconds 400
    }
}
# The deploy shell can belong to Codex's Store package. Ask the existing desktop
# shell to launch our portable app so it does not inherit that package identity.
$desktopShell = New-Object -ComObject Shell.Application
$desktopHwnd = 0
$desktop = $desktopShell.Windows().FindWindowSW(0, 0, 8, [ref]$desktopHwnd, 1)
if (-not $desktop -or -not $desktopHwnd -or [IO.Path]::GetFileName($desktop.FullName) -ine 'explorer.exe') {
    throw 'The existing Explorer desktop broker could not be confirmed'
}
# A newly created Shell.Application object can retain the caller's Store token.
# The desktop view's Application is the automation proxy of the existing shell.
$desktop.Document.Application.ShellExecute($target, '', $bin, 'open', 0)
$deadline = [DateTime]::UtcNow.AddSeconds(12)
do {
    Start-Sleep -Milliseconds 300
    $p = Get-Process -Name AgentCockpit -ErrorAction SilentlyContinue
} while (-not $p -and [DateTime]::UtcNow -lt $deadline)
if (-not $p) { Write-Error 'new instance did not start'; exit 1 }
Write-Host ("deployed: {0} (pid {1})" -f $target, ($p.Id -join ','))
