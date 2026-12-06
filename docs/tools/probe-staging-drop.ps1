<#
.SYNOPSIS
  Probe for dropping files onto the staging tray (they get staged, nothing moves).

.DESCRIPTION
  Seeds a throw-away folder, launches Rove with an isolated config and drags a file row
  onto the staging tray. Two things must hold afterwards:
  1. the file is still where it was (a drop on the tray stages, it does not copy or move),
  2. the tray gained the item (proved by the background check line in the log).

  Log lines this probe depends on (src/app.rs):
    [drag] 松手落在暂存盘上 → 收进暂存盘 n=<n>
    [stage] 核对 <n> 项：移除 <n>，补文件夹 <n>，剩 <n>

.EXAMPLE
  .\probe-staging-drop.ps1
  .\probe-staging-drop.ps1 -Exe C:\Users\captain\Downloads\rove-dbg-skia.exe

.NOTES
  Needs ROVE_LOG=2 (set below). Only the seed folder is touched; it is deleted on exit.
#>
param(
  [string]$Exe = 'C:\Users\captain\Downloads\rove-dbg-menu105.exe',
  [int]$SidebarWidth = 220,
  [int]$WaitSeconds = 5,
  [string]$Root = 'C:\tmp_rove_stage_drop'
)

Add-Type @'
using System; using System.Runtime.InteropServices;
public class StageProbe {
  [DllImport("user32.dll")] public static extern bool SetProcessDpiAwarenessContext(IntPtr v);
  [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
  [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
  [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
  [DllImport("user32.dll")] public static extern void mouse_event(uint f, int dx, int dy, int d, UIntPtr e);
  [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  [DllImport("user32.dll")] public static extern uint GetDpiForWindow(IntPtr h);
  public delegate bool EnumProc(IntPtr h, IntPtr p);
  [DllImport("user32.dll")] public static extern bool EnumWindows(EnumProc cb, IntPtr p);
  public struct RECT { public int Left, Top, Right, Bottom; }
}
'@
[StageProbe]::SetProcessDpiAwarenessContext([IntPtr](-4)) | Out-Null

$failures = New-Object System.Collections.ArrayList
function Check($name, $ok, $detail) {
  if ($ok) { Write-Output ("PASS  {0}  {1}" -f $name, $detail) }
  else { Write-Output ("FAIL  {0}  {1}" -f $name, $detail); [void]$failures.Add($name) }
}

$src = Join-Path $Root 'src'
if (Test-Path $Root) { Remove-Item $Root -Recurse -Force -ErrorAction SilentlyContinue }
New-Item -ItemType Directory -Force -Path $src | Out-Null
foreach ($n in @('a.txt', 'b.txt', 'c.txt')) {
  Set-Content -Path (Join-Path $src $n) -Value 'probe' -Encoding ASCII
}

$appData = 'C:\tmp_stage_drop_appdata'
$localAppData = 'C:\tmp_stage_drop_local'
$env:APPDATA = $appData
$env:LOCALAPPDATA = $localAppData
$env:ROVE_LOG = '2'
New-Item -ItemType Directory -Force -Path (Join-Path $appData 'Rove') | Out-Null
New-Item -ItemType Directory -Force -Path (Join-Path $localAppData 'Rove') | Out-Null
$cfgPath = Join-Path $appData 'Rove\config.json'
# Patch an existing config when there is one: a minimal object makes the app treat this
# as a first run and centre a 75% window, which breaks every coordinate below.
$cfg = $null
if (Test-Path $cfgPath) {
  try { $cfg = Get-Content $cfgPath -Raw -Encoding UTF8 | ConvertFrom-Json } catch { $cfg = $null }
}
if ($null -eq $cfg) { $cfg = New-Object PSObject }
function Set-Cfg($name, $value) {
  $cfg | Add-Member -Force -NotePropertyName $name -NotePropertyValue $value
}
Set-Cfg 'window_width' 900
Set-Cfg 'window_height' 620
Set-Cfg 'window_x' 60
Set-Cfg 'window_y' 40
Set-Cfg 'window_maximized' $false
Set-Cfg 'is_first_run' $false
Set-Cfg 'view_mode' 'details'
Set-Cfg 'sidebar_width' $SidebarWidth
Set-Cfg 'sidebar_collapsed' $false
Set-Cfg 'vertical_tabs' $false
Set-Cfg 'startup_tab' 'last_tabs'
Set-Cfg 'sidebar_order' @('computer', 'tabs', 'quick')
Set-Cfg 'quick_items' @()
Set-Cfg 'staging_expanded' $true
Set-Cfg 'last_tabs' @(@{ paths = @($src); active_pane = 0; is_settings = $false })
Set-Cfg 'last_active_tab' 0
[System.IO.File]::WriteAllText($cfgPath, ($cfg | ConvertTo-Json -Depth 8), (New-Object System.Text.UTF8Encoding($false)))
Remove-Item (Join-Path $localAppData 'Rove\views.json') -ErrorAction SilentlyContinue

$logPath = Join-Path (Split-Path -Parent $Exe) 'rove.log'
Remove-Item $logPath -ErrorAction SilentlyContinue
Get-Process rove, rove-dbg-menu105, rove-dbg-skia -ErrorAction SilentlyContinue | Stop-Process -Force
Start-Sleep -Milliseconds 800
$proc = Start-Process -FilePath $Exe -PassThru
if ($proc.HasExited) { Write-Output 'exited early'; exit 1 }
Start-Sleep -Seconds $WaitSeconds

$thePid = [uint32]$proc.Id
$script:hwnd = [IntPtr]::Zero
$script:area = 0
$cb = [StageProbe+EnumProc]{
  param($h, $unused)
  if (-not [StageProbe]::IsWindowVisible($h)) { return $true }
  $wpid = [uint32]0
  [StageProbe]::GetWindowThreadProcessId($h, [ref]$wpid) | Out-Null
  if ($wpid -ne $thePid) { return $true }
  $rr = New-Object StageProbe+RECT
  [StageProbe]::GetWindowRect($h, [ref]$rr) | Out-Null
  $a = ($rr.Right - $rr.Left) * ($rr.Bottom - $rr.Top)
  if ($a -gt $script:area) { $script:area = $a; $script:hwnd = $h }
  return $true
}
[StageProbe]::EnumWindows($cb, [IntPtr]::Zero) | Out-Null
if ($script:hwnd -eq [IntPtr]::Zero) { Write-Output 'NO_WINDOW'; exit 1 }
$win = New-Object StageProbe+RECT
[StageProbe]::GetWindowRect($script:hwnd, [ref]$win) | Out-Null
$scale = [StageProbe]::GetDpiForWindow($script:hwnd) / 96.0
if ($scale -le 0) { $scale = 1.0 }
Write-Output ("window={0},{1} phys={2}x{3} scale={4}" -f $win.Left, $win.Top, ($win.Right - $win.Left), ($win.Bottom - $win.Top), $scale)
[StageProbe]::SetForegroundWindow($script:hwnd) | Out-Null

function P($x, $y) {
  [StageProbe]::SetCursorPos([int]($win.Left + $x * $scale), [int]($win.Top + $y * $scale)) | Out-Null
  Start-Sleep -Milliseconds 45
}
function Dn { [StageProbe]::mouse_event(2, 0, 0, 0, [UIntPtr]::Zero); Start-Sleep -Milliseconds 90 }
function Up { [StageProbe]::mouse_event(4, 0, 0, 0, [UIntPtr]::Zero); Start-Sleep -Milliseconds 120 }

# First row of the list (details view, 30px rows) and the tray's item list (bottom left).
$row0 = @(($SidebarWidth + 90), 111)
$tray = @(100, 500)

P $row0[0] $row0[1]
Dn
Start-Sleep -Milliseconds 220
P $row0[0] ($row0[1] + 8)
P $row0[0] ($row0[1] + 8)
P 150 300
P $tray[0] $tray[1]
P $tray[0] $tray[1]
Start-Sleep -Milliseconds 400
Up
Start-Sleep -Milliseconds 800

$log = @(Get-Content $logPath -Encoding UTF8 -ErrorAction SilentlyContinue)
$staged = @($log | Where-Object { $_ -match '\[drag\] 松手落在暂存盘上' }).Count
Check 'dropping on the tray is handled as a staging drop' ($staged -ge 1) ("$staged log line(s)")
$srcCount = @(Get-ChildItem -Path $src -File).Count
Check 'the dragged file was not copied or moved' ($srcCount -eq 3) ("src files = $srcCount")
$trayCount = @($log | Where-Object { $_ -match '\[stage\] 核对 1 项' }).Count
Check 'the tray gained exactly one item' ($trayCount -ge 1) ("$trayCount log line(s)")
$panics = @($log | Where-Object { $_ -match '!! \[panic\]' }).Count
Check 'no panics in the log' ($panics -eq 0) ("$panics line(s)")

Get-Process rove, rove-dbg-menu105, rove-dbg-skia -ErrorAction SilentlyContinue | Stop-Process -Force
Start-Sleep -Milliseconds 500
Remove-Item $Root -Recurse -Force -ErrorAction SilentlyContinue

if ($failures.Count -gt 0) {
  Write-Output ("RESULT FAIL ({0})" -f ($failures -join ', '))
  exit 1
}
Write-Output 'RESULT PASS'
