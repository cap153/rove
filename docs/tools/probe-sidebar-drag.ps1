<#
.SYNOPSIS
  Regression probe for file drag-and-drop targets (sidebar / breadcrumb / tab bar / file rows).

.DESCRIPTION
  Sets up a throw-away seed tree, launches Rove with an isolated config, then drives
  real mouse drags and proves every target kind from the log plus the filesystem:

  1. layout sweep - one drag that sweeps the file list column, the sidebar column, the
     address bar and the tab strip. Every drop target kind must show up as a settled
     "[dragfb] luodian" line with a real target (zone=sidebar / zone=crumb / zone=tab /
     a folder row), and the three "not a drop target" spots must settle on target=-:
       - the blank strip right of the last column (reserved for marquee selection)
       - the vertical scrollbar track
       - a sidebar section header row
     Those three spots are visited in a second pass that hops over a real target first:
     the app only logs when the hit *changes*, so a dead spot that follows another dead
     spot would never produce a line of its own.
     The coordinates learned here drive the real drops below, so a different window
     size / drive count only needs different sweep bounds.
  2. three real drops (sidebar pin -> breadcrumb -> inactive tab). After each one the
     file must actually be in the destination folder: a stale hit or a lost crumb
     index shows up as "nothing moved", which is the regression this file guards.
  3. one negative drop onto the blank strip: the file must stay where it was.

  Every check reads the LAST "[dragfb] ..." line recorded at the hovered position.
  The first frame at a new position is one feedback round behind (it still reports
  the previous position), so only the settled frame counts.

  Log line this script depends on (src/app.rs, run_pending_drag):
    [dragfb] luodian crumb=<i> zone=<crumb|sidebar|tab|-> hover=<i> hover_r=<i>
             recycle=<bool> lx=<n> ly=<n> target=<path|->

.EXAMPLE
  .\probe-sidebar-drag.ps1
  .\probe-sidebar-drag.ps1 -Exe C:\Users\captain\Downloads\rove-dbg-skia.exe -SidebarWidth 240

.NOTES
  Needs ROVE_LOG=2 (set below). Nothing outside the seed tree is touched; the tree is
  deleted on exit. The window is 900x620 at 60,40 with a 220px sidebar, details view
  and two tabs, so the sweep bounds below are stable on that layout.
#>
param(
  [string]$Exe = 'C:\Users\captain\Downloads\rove-dbg-menu105.exe',
  [int]$SidebarWidth = 220,
  [int]$WaitSeconds = 5,
  [string]$Root = 'C:\tmp_rove_probe'
)

Add-Type @'
using System; using System.Runtime.InteropServices;
public class DragProbe {
  [DllImport("user32.dll")] public static extern bool SetProcessDpiAwarenessContext(IntPtr v);
  [DllImport("user32.dll")] public static extern bool SetThreadDpiAwarenessContext(IntPtr v);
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
[DragProbe]::SetProcessDpiAwarenessContext([IntPtr](-4)) | Out-Null
[DragProbe]::SetThreadDpiAwarenessContext([IntPtr](-4)) | Out-Null

$failures = New-Object System.Collections.ArrayList
function Check($name, $ok, $detail) {
  if ($ok) {
    Write-Output ("PASS  {0}  {1}" -f $name, $detail)
  } else {
    Write-Output ("FAIL  {0}  {1}" -f $name, $detail)
    [void]$failures.Add($name)
  }
}

# ---------------------------------------------------------------- seed + config
$src = Join-Path $Root 'src'
$dst = Join-Path $Root 'dst'
if (Test-Path $Root) { Remove-Item $Root -Recurse -Force -ErrorAction SilentlyContinue }
New-Item -ItemType Directory -Force -Path $src, $dst | Out-Null
foreach ($n in @('a.txt', 'b.txt', 'c.txt')) {
  Set-Content -Path (Join-Path $src $n) -Value 'probe' -Encoding ASCII
}
# A subfolder: a plain file row is not a drop target (the dragged files already live in
# src, and the app refuses to drop them back into their own folder). Only this row is a
# sample of "drop onto a folder row = drop into that folder".
$sub = Join-Path $src 'sub'
New-Item -ItemType Directory -Force -Path $sub | Out-Null

$appData = 'C:\tmp_probe_appdata'
$localAppData = 'C:\tmp_probe_local'
$env:APPDATA = $appData
$env:LOCALAPPDATA = $localAppData
$env:ROVE_LOG = '2'
$cfgDir = Join-Path $appData 'Rove'
New-Item -ItemType Directory -Force -Path $cfgDir | Out-Null
New-Item -ItemType Directory -Force -Path (Join-Path $localAppData 'Rove') | Out-Null
$cfgPath = Join-Path $cfgDir 'config.json'
# PS 5.1 has no ConvertFrom-Json -AsHashtable: patch field by field, or the whole
# config is rewritten as a minimal object and the window falls back to 1440x900.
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
Set-Cfg 'view_mode' 'details'
Set-Cfg 'sidebar_width' $SidebarWidth
Set-Cfg 'sidebar_collapsed' $false
Set-Cfg 'vertical_tabs' $false
Set-Cfg 'startup_tab' 'last_tabs'
Set-Cfg 'sidebar_order' @('computer', 'tabs', 'quick')
Set-Cfg 'quick_items' @(
  @{ id = "pin:$dst"; label = 'PROBEDST'; path = $dst },
  @{ id = 'recycle'; label = 'RECYCLE'; path = '' }
)
# Two tabs: 0 = destination (never active -> a legal tab drop target), 1 = source.
Set-Cfg 'last_tabs' @(
  @{ paths = @($dst); active_pane = 0; is_settings = $false },
  @{ paths = @($src); active_pane = 0; is_settings = $false }
)
Set-Cfg 'last_active_tab' 1
# No BOM: the config parser rejects one.
[System.IO.File]::WriteAllText($cfgPath, ($cfg | ConvertTo-Json -Depth 8), (New-Object System.Text.UTF8Encoding($false)))

$logPath = Join-Path (Split-Path -Parent $Exe) 'rove.log'
Remove-Item $logPath -ErrorAction SilentlyContinue
Get-Process rove, rove-dbg-menu105, rove-dbg-skia -ErrorAction SilentlyContinue | Stop-Process -Force
Start-Sleep -Milliseconds 800
$proc = Start-Process -FilePath $Exe -PassThru
if ($proc.HasExited) { Write-Output 'exited early'; exit 1 }
Start-Sleep -Seconds $WaitSeconds

# ------------------------------------------------------------- find real window
# MainWindowHandle can be the process' 6x6 helper window; take the biggest one.
$script:hwnd = [IntPtr]::Zero
$script:area = 0
$thePid = [uint32]$proc.Id
$cb = [DragProbe+EnumProc]{
  param($h, $unused)
  if (-not [DragProbe]::IsWindowVisible($h)) { return $true }
  $wpid = [uint32]0
  [DragProbe]::GetWindowThreadProcessId($h, [ref]$wpid) | Out-Null
  if ($wpid -ne $thePid) { return $true }
  $rr = New-Object DragProbe+RECT
  [DragProbe]::GetWindowRect($h, [ref]$rr) | Out-Null
  $a = ($rr.Right - $rr.Left) * ($rr.Bottom - $rr.Top)
  if ($a -gt $script:area) { $script:area = $a; $script:hwnd = $h }
  return $true
}
[DragProbe]::EnumWindows($cb, [IntPtr]::Zero) | Out-Null
if ($script:hwnd -eq [IntPtr]::Zero) { Write-Output 'NO_WINDOW'; exit 1 }
$win = New-Object DragProbe+RECT
[DragProbe]::GetWindowRect($script:hwnd, [ref]$win) | Out-Null
$scale = [DragProbe]::GetDpiForWindow($script:hwnd) / 96.0
if ($scale -le 0) { $scale = 1.0 }
Write-Output ("window={0},{1} phys={2}x{3} scale={4}" -f $win.Left, $win.Top, ($win.Right - $win.Left), ($win.Bottom - $win.Top), $scale)
[DragProbe]::SetForegroundWindow($script:hwnd) | Out-Null

# ------------------------------------------------------------------ input helpers
function P($x, $y) {
  [DragProbe]::SetCursorPos([int]($win.Left + $x * $scale), [int]($win.Top + $y * $scale)) | Out-Null
  Start-Sleep -Milliseconds 45
}
function Dn { [DragProbe]::mouse_event(2, 0, 0, 0, [UIntPtr]::Zero); Start-Sleep -Milliseconds 90 }
function Up { [DragProbe]::mouse_event(4, 0, 0, 0, [UIntPtr]::Zero); Start-Sleep -Milliseconds 120 }

# Press at $from, glide through $via, release at its last point.
function DragFrom($from, $via) {
  P $from[0] $from[1]
  Dn
  # Hold still for a moment: a press that happens while the cursor is still moving
  # raises Rove's own drag threshold (250ms / 24px).
  Start-Sleep -Milliseconds 220
  foreach ($pt in $via) { P $pt[0] $pt[1] }
  Start-Sleep -Milliseconds 150
  Up
  Start-Sleep -Milliseconds 400
}

function Read-DragFrames {
  $frames = New-Object System.Collections.ArrayList
  $re = '\[dragfb\] .*crumb=(-?\d+) zone=(\S+) hover=(-?\d+) hover_r=(-?\d+) recycle=(\S+) lx=(-?\d+) ly=(-?\d+) target=(.*)$'
  foreach ($line in @(Get-Content $logPath -Encoding UTF8 -ErrorAction SilentlyContinue)) {
    $m = [regex]::Match($line, $re)
    if (-not $m.Success) { continue }
    [void]$frames.Add([pscustomobject]@{
      crumb   = [int]$m.Groups[1].Value
      zone    = $m.Groups[2].Value
      hover   = [int]$m.Groups[3].Value
      hoverr  = [int]$m.Groups[4].Value
      recycle = $m.Groups[5].Value
      lx      = [int]$m.Groups[6].Value
      ly      = [int]$m.Groups[7].Value
      target  = $m.Groups[8].Value.Trim()
    })
  }
  return $frames
}

# Last frame per position - the settled value.
function Settle($frames) {
  $map = @{}
  foreach ($f in $frames) { $map["$($f.lx),$($f.ly)"] = $f }
  return $map
}

$row0 = @(($SidebarWidth + 90), 111)      # first row of the list (details view)
# Drag *source*: the first real file row. Folders sort first, and row 0 is now the
# "sub" folder created below - dragging that would move the folder instead of a file.
# A details row is 30px tall.
$fileRow = @($row0[0], ($row0[1] + 30))
$safeRelease = @(450, 606)              # status bar: no drop target, nothing moves
# Spots that must NOT be a drop target. Each one is visited right after a file row:
# the log only fires when the hit changes, so hopping through a row first is what
# makes the "nothing here" frame appear at all.
$notTargets = @(
  @(870, 150, 'blank strip right of the columns'),
  @(895, 150, 'vertical scrollbar track'),
  @(90, 91, 'sidebar section header row')
)

# --------------------------------------------------- 1. layout sweep (learn coords)
$sweep = @()
# The file list column: find the folder row (sub). Its position depends on the sort
# order, so sweep the whole column and pick the frame whose target is that folder.
for ($y = 100; $y -le 340; $y += 12) { $sweep += , @($row0[0], $y) }
for ($y = 80; $y -le 600; $y += 12) { $sweep += , @(90, $y) }
foreach ($x in @(140, 175, 230, 300, 400, 520)) { $sweep += , @($x, 50) }
foreach ($x in @(60, 100, 150, 200)) { $sweep += , @($x, 17) }
$sweep += , $safeRelease
DragFrom $fileRow $sweep

$frames = Read-DragFrames
$settled = Settle $frames
Write-Output ("sweep frames={0} positions={1}" -f $frames.Count, $settled.Count)

$pinHit = $frames | Where-Object { $_.zone -eq 'sidebar' -and $_.target -eq $dst } | Select-Object -Last 1
$crumbHit = $frames | Where-Object { $_.zone -eq 'crumb' -and $_.target -eq $Root } | Select-Object -Last 1
$tabHit = $frames | Where-Object { $_.zone -eq 'tab' -and $_.target -eq $dst } | Select-Object -Last 1
# A folder row: dropping on it drops into that folder. (A plain file row is not a
# target: the dragged files already live in src, so the app refuses that drop.)
$folderHit = $frames | Where-Object { $_.zone -eq '-' -and $_.target -eq $sub } | Select-Object -Last 1
Check 'folder row hit (drops into that folder)' ($null -ne $folderHit) ($(if ($folderHit) { "lx=$($folderHit.lx) ly=$($folderHit.ly) hover=$($folderHit.hover) target=$($folderHit.target)" } else { "no zone=- frame targeting $sub" }))

# Second pass for the three "not a drop target" spots. The app logs a line only when
# the hit changes, so each spot is visited right after a real target: the state goes
# from "has target" to "none" and the settled frame exists. Without that hop a dead
# spot that follows another dead spot never produces a line of its own.
if ($pinHit) {
  $pass = @()
  foreach ($spot in $notTargets) {
    $pass += , @($pinHit.lx, $pinHit.ly)
    $pass += , @($spot[0], $spot[1])
    $pass += , @($spot[0], $spot[1])
  }
  $pass += , $safeRelease
  DragFrom $fileRow $pass
  $frames = Read-DragFrames
  $settled = Settle $frames
}
Check 'sidebar hit' ($null -ne $pinHit) ($(if ($pinHit) { "lx=$($pinHit.lx) ly=$($pinHit.ly) target=$($pinHit.target)" } else { "no zone=sidebar frame targeting $dst" }))
Check 'breadcrumb hit' ($null -ne $crumbHit) ($(if ($crumbHit) { "lx=$($crumbHit.lx) ly=$($crumbHit.ly) target=$($crumbHit.target)" } else { "no zone=crumb frame targeting $Root" }))
Check 'tab hit' ($null -ne $tabHit) ($(if ($tabHit) { "lx=$($tabHit.lx) ly=$($tabHit.ly) target=$($tabHit.target)" } else { "no zone=tab frame targeting $dst" }))

foreach ($spot in $notTargets) {
  $key = "$($spot[0]),$($spot[1])"
  $f = $settled[$key]
  if ($null -eq $f) {
    Check $spot[2] $false "no frame at $key"
  } else {
    Check $spot[2] ($f.target -eq '-' -and $f.zone -eq '-') ("zone=$($f.zone) hover=$($f.hover) target=$($f.target)")
  }
}

# --------------------------------------------------------- 2. real drops, one each
# Assertions run on the filesystem, not on file names: the row that gets dragged is
# whatever the list shows first, so only "which folder gained a file" is checked.
function Reset-Dirs {
  Get-ChildItem -Path $dst -File -ErrorAction SilentlyContinue | Remove-Item -Force -ErrorAction SilentlyContinue
  Get-ChildItem -Path $Root -File -ErrorAction SilentlyContinue | Remove-Item -Force -ErrorAction SilentlyContinue
  # A drop onto the pin moves "sub" as a whole: put src back in shape before the next one.
  Remove-Item (Join-Path $dst 'sub') -Recurse -Force -ErrorAction SilentlyContinue
  Remove-Item (Join-Path $Root 'sub') -Recurse -Force -ErrorAction SilentlyContinue
  foreach ($n in @('a.txt', 'b.txt', 'c.txt')) {
    $p = Join-Path $src $n
    if (-not (Test-Path $p)) { Set-Content -Path $p -Value 'probe' -Encoding ASCII }
  }
  if (-not (Test-Path $sub)) { New-Item -ItemType Directory -Force -Path $sub | Out-Null }
  # Give the watcher time to re-list; dragging row 0 of a stale list moves the wrong file.
  Start-Sleep -Milliseconds 1500
}
function Dir-Files($path) { return @(Get-ChildItem -Path $path -File -ErrorAction SilentlyContinue).Count }
function DragRow0To($pt) {
  DragFrom $fileRow @(@($fileRow[0], ($fileRow[1] + 8)), @($fileRow[0], ($fileRow[1] + 8)), @($pt[0], ($pt[1] - 26)), @($pt[0], $pt[1]), @($pt[0], $pt[1]))
}
function State { return ("src={0} dst={1} root={2}" -f (Dir-Files $src), (Dir-Files $dst), (Dir-Files $Root)) }

if ($pinHit -and $crumbHit -and $tabHit) {
  Reset-Dirs
  DragRow0To @($pinHit.lx, $pinHit.ly)
  Check 'drop on sidebar pin moves one file into it' ((Dir-Files $dst) -eq 1 -and (Dir-Files $src) -eq 2) (State)

  Reset-Dirs
  DragRow0To @($crumbHit.lx, $crumbHit.ly)
  Check 'drop on breadcrumb moves one file into it' ((Dir-Files $Root) -eq 1 -and (Dir-Files $src) -eq 2) (State)

  Reset-Dirs
  DragRow0To @($tabHit.lx, $tabHit.ly)
  Check 'drop on inactive tab moves one file into it' ((Dir-Files $dst) -eq 1 -and (Dir-Files $src) -eq 2) (State)

  Reset-Dirs
  DragRow0To @(870, 150)
  Check 'drop on the blank strip moves nothing' ((Dir-Files $src) -eq 3 -and (Dir-Files $dst) -eq 0 -and (Dir-Files $Root) -eq 0) (State)
}

$panics = @(Get-Content $logPath -Encoding UTF8 -ErrorAction SilentlyContinue | Where-Object { $_ -match '!! \[panic\]|!! \[drag\]' })
Check 'no panics / no drag anomalies in the log' ($panics.Count -eq 0) ("$($panics.Count) line(s)")

# ----------------------------------------------------------------------- teardown
Get-Process rove, rove-dbg-menu105, rove-dbg-skia -ErrorAction SilentlyContinue | Stop-Process -Force
Start-Sleep -Milliseconds 500
Remove-Item $Root -Recurse -Force -ErrorAction SilentlyContinue

if ($failures.Count -gt 0) {
  Write-Output ("RESULT FAIL ({0})" -f ($failures -join ', '))
  exit 1
}
Write-Output 'RESULT PASS'
