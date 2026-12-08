# 验证「关着 Rove 期间的变化靠变更日志补齐」，而不是整盘重扫。
#
# 判据（读日志）：
#   1) 建库那一轮出现 `index.C.cursor`（记下读日志的位置）；
#   2) 关掉之后新建 / 删掉文件，再启动时出现
#      `usn: asking for elevations to read the change journal`、
#      `usn-child: C caught up N change(s)`、`usn: index brought up to date`；
#   3) 全程**没有** `index: instC...` 那种整盘重建的 `installed N for C`（第一轮除外）；
#   4) 新建的文件能搜到、删掉的文件搜不到。
#
# 用隔离的 APPDATA / LOCALAPPDATA，不动用户自己的配置。只跑 C 盘。
param([string]$Exe = 'C:\Users\captain\Downloads\rove-dbg-menu105.exe')
$ErrorActionPreference = 'Stop'
$base = 'C:\tmp_usn_probe'
$roaming = Join-Path $base 'Roaming'
$local = Join-Path $base 'Local'
$files = Join-Path $base 'files'
$log = 'C:\Users\captain\Downloads\rove.log'

Remove-Item -Recurse -Force $base -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force -Path (Join-Path $roaming 'Rove') | Out-Null
New-Item -ItemType Directory -Force -Path (Join-Path $local 'Rove') | Out-Null
New-Item -ItemType Directory -Force -Path $files | Out-Null
$cfg = '{"is_first_run": false, "language": "zh-CN", "window_width": 900, "window_height": 700, "recent": [], "search_excluded_drives": ["D","E","F","G"], "search_mft_elevated": true, "search_idle_rescan_minutes": 60}'
[System.IO.File]::WriteAllText((Join-Path $roaming 'Rove\config.json'), $cfg, (New-Object System.Text.UTF8Encoding($false)))

$env:APPDATA = $roaming
$env:LOCALAPPDATA = $local
$env:ROVE_LOG = '2'

function Stop-Rove {
    Get-Process | Where-Object { $_.ProcessName -like 'rove*' } | Stop-Process -Force -ErrorAction SilentlyContinue
    Start-Sleep -Milliseconds 900
}
function From-Log([int]$skip) {
    Get-Content $log -Encoding UTF8 | Select-Object -Skip $skip
}

Stop-Rove
Set-Content -Path (Join-Path $files 'victim_probe.txt') -Value 'x'
Set-Content -Path (Join-Path $files 'keeper_probe.txt') -Value 'x'
$env:ROVE_SEARCH = 'keeper_probe'
Start-Process -FilePath $Exe | Out-Null
Start-Sleep -Seconds 22
Stop-Rove
Write-Output '--- 第一轮：建库 ---'
Get-ChildItem (Join-Path $local 'Rove') | Select-Object Name, Length
Get-Content $log -Encoding UTF8 -Tail 400 | Select-String -Pattern 'installed .* for|global index built' | ForEach-Object { $_.Line } | Select-Object -Last 2

Remove-Item (Join-Path $files 'victim_probe.txt') -Force
Set-Content -Path (Join-Path $files 'born_probe.txt') -Value 'x'
$skip = (Get-Content $log -Encoding UTF8 | Measure-Object -Line).Lines
$env:ROVE_SEARCH = 'probe'
Start-Process -FilePath $Exe | Out-Null
Start-Sleep -Seconds 18
Stop-Rove
Write-Output '--- 第二轮：应走日志追赶 ---'
From-Log $skip | Select-String -Pattern 'usn|installed .* for|\[search\] global' | ForEach-Object { $_.Line }

$skip = (Get-Content $log -Encoding UTF8 | Measure-Object -Line).Lines
$env:ROVE_SEARCH = 'victim_probe'
Start-Process -FilePath $Exe | Out-Null
Start-Sleep -Seconds 14
Stop-Rove
Write-Output '--- 第三轮：删掉的应该搜不到（0 命中）---'
From-Log $skip | Select-String -Pattern '\[search\] global' | ForEach-Object { $_.Line } | Select-Object -Last 2
