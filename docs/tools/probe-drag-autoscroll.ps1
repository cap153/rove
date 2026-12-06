<#
.SYNOPSIS
  Regression probe for drag-time edge auto-scrolling (file list / sidebar / status bar / search box / columns).

.DESCRIPTION
  Seeds a throw-away tree, launches Rove with an isolated config and drives real mouse
  drags. Asserts, from the log and the filesystem:

  1. file list, vertical: dragging a folder row into the bottom band keeps the drag
     alive (the app logs "[drag] 自动滚动 files down" many times) and, once the list has
     reached the very bottom, releasing right there drops into the folder under the
     pointer (view\d039\d000 exists afterwards).
  2. sidebar: dragging into the sidebar's bottom band scrolls it ("sidebar down").
  3. status bar: dragging onto it scrolls the file list down ("files down").
  4. search box: dragging onto it scrolls the file list up ("files up").
  5. multi-column view (second run, view_mode=columns): dragging into the right band
     scrolls horizontally ("files right").

  Log lines this script depends on (src/app.rs, edge_scroll_tick):
    [drag] 自动滚动 <files|sidebar|tray> <up|down|left|right> lx=<n> ly=<n>

.EXAMPLE
  .\probe-drag-autoscroll.ps1
  .\probe-drag-autoscroll.ps1 -Exe C:\Users\captain\Downloads\rove-dbg-skia.exe

.NOTES
  Needs ROVE_LOG=2 (set below). Only the seed tree is touched; it is deleted on exit.
#>
param(
  [string]$Exe = 'C:\Users\captain\Downloads\rove-dbg-menu105.exe',
  [int]$SidebarWidth = 220,
  [int]$WaitSeconds = 5,
  [string]$Root = 'C:\tmp_rove_scroll'
)

Add-Type @'
using System; using System.Runtime.InteropServices;
public class ScrollProbe {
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
[ScrollProbe]::SetProcessDpiAwarenessContext([IntPtr](-4)) | Out-Null
[ScrollProbe]::SetThreadDpiAwarenessContext([IntPtr](-4)) | Out-Null

$failures = New-Object System.Collections.ArrayList
function Check($name, $ok, $detail) {
  if ($ok) { Write-Output ("PASS  {0}  {1}" -f $name, $detail) }
  else { Write-Output ("FAIL  {0}  {1}" -f $name, $detail); [void]$failures.Add($name) }
}

# ------------------------------------------------------------------- seed tree
$view = Join-Path $Root 'view'
if (Test-Path $Root) { Remove-Item $Root -Recurse -Force -ErrorAction SilentlyContinue }
New-Item -ItemType Directory -Force -Path $view | Out-Null
# 40 folders: every row is a legal drop target ("drop onto a folder = into it"), and the
# list is long enough to need real scrolling in a 620px-tall window.
foreach ($i in 0..39) {
  New-Item -ItemType Directory -Force -Path (Join-Path $view ("d{0:000}" -f $i)) | Out-Null
}
# A pile of pinned folders: the sidebar has to overflow for its band to scroll.
$pins = @()
foreach ($i in 1..24) {
  $p = Join-Path $Root ("p{0:00}" -f $i)
  New-Item -ItemType Directory -Force -Path $p | Out-Null
  $pins += @{ id = "pin:$p"; label = ("PIN{0:00}" -f $i); path = $p }
}

$appData = 'C:\tmp_probe_appdata'
$localAppData = 'C:\tmp_probe_local'
$env:APPDATA = $appData
$env:LOCALAPPDATA = $localAppData
$env:ROVE_LOG = '2'
$cfgDir = Join-Path $appData 'Rove'
New-Item -ItemType Directory -Force -Path $cfgDir | Out-Null
New-Item -ItemType Directory -Force -Path (Join-Path $localAppData 'Rove') | Out-Null
$cfgPath = Join-Path $cfgDir 'config.json'
$logPath = Join-Path (Split-Path -Parent $Exe) 'rove.log'

function Write-Cfg($viewMode) {
  # Patch the existing config field by field: writing a minimal object makes the app
  # fall back to its own defaults (1440x900) and every coordinate below is then wrong.
  $cfg = $null
  if (Test-Path $cfgPath) {
    try { $cfg = Get-Content $cfgPath -Raw -Encoding UTF8 | ConvertFrom-Json } catch { $cfg = $null }
  }
  if ($null -eq $cfg) { $cfg = New-Object PSObject }
  $cfg | Add-Member -Force -NotePropertyName 'window_width' -NotePropertyValue 900
  $cfg | Add-Member -Force -NotePropertyName 'window_height' -NotePropertyValue 620
  $cfg | Add-Member -Force -NotePropertyName 'window_x' -NotePropertyValue 60
  $cfg | Add-Member -Force -NotePropertyName 'window_y' -NotePropertyValue 40
  $cfg | Add-Member -Force -NotePropertyName 'window_maximized' -NotePropertyValue $false
  # 少了这个键就是「首次启动」：窗口会被 75% 屏幕居中覆盖，下面所有坐标全错。
  $cfg | Add-Member -Force -NotePropertyName 'is_first_run' -NotePropertyValue $false
  $cfg | Add-Member -Force -NotePropertyName 'view_mode' -NotePropertyValue $viewMode
  $cfg | Add-Member -Force -NotePropertyName 'sidebar_width' -NotePropertyValue $SidebarWidth
  $cfg | Add-Member -Force -NotePropertyName 'sidebar_collapsed' -NotePropertyValue $false
  $cfg | Add-Member -Force -NotePropertyName 'vertical_tabs' -NotePropertyValue $false
  $cfg | Add-Member -Force -NotePropertyName 'startup_tab' -NotePropertyValue 'last_tabs'
  $cfg | Add-Member -Force -NotePropertyName 'sidebar_order' -NotePropertyValue @('computer', 'tabs', 'quick')
  $cfg | Add-Member -Force -NotePropertyName 'quick_items' -NotePropertyValue $pins
  $cfg | Add-Member -Force -NotePropertyName 'last_tabs' -NotePropertyValue @(
    @{ paths = @($view); active_pane = 0; is_settings = $false }
  )
  $cfg | Add-Member -Force -NotePropertyName 'last_active_tab' -NotePropertyValue 0
  # No BOM: the config parser rejects one.
  [System.IO.File]::WriteAllText($cfgPath, ($cfg | ConvertTo-Json -Depth 8), (New-Object System.Text.UTF8Encoding($false)))
  # Per-path view memory wins over config.json's view_mode: drop it so each run really
  # starts in the view this script asked for.
  Remove-Item (Join-Path (Join-Path $localAppData 'Rove') 'views.json') -ErrorAction SilentlyContinue
}

function Start-Rove {
  Remove-Item $logPath -ErrorAction SilentlyContinue
  Get-Process rove, rove-dbg-menu105, rove-dbg-skia -ErrorAction SilentlyContinue | Stop-Process -Force
  Start-Sleep -Milliseconds 800
  $proc = Start-Process -FilePath $Exe -PassThru
  if ($proc.HasExited) { Write-Output 'exited early'; exit 1 }
  # Wait for the real window: with a big folder the first frame can take a while, and
  # the process owns a 6x6 helper window that must not be picked.
  $thePid = [uint32]$proc.Id
  $deadline = (Get-Date).AddSeconds(20)
  while ((Get-Date) -lt $deadline) {
    $script:hwnd = [IntPtr]::Zero
    $script:area = 0
    $cb = [ScrollProbe+EnumProc]{
      param($h, $unused)
      if (-not [ScrollProbe]::IsWindowVisible($h)) { return $true }
      $wpid = [uint32]0
      [ScrollProbe]::GetWindowThreadProcessId($h, [ref]$wpid) | Out-Null
      if ($wpid -ne $thePid) { return $true }
      $rr = New-Object ScrollProbe+RECT
      [ScrollProbe]::GetWindowRect($h, [ref]$rr) | Out-Null
      $a = ($rr.Right - $rr.Left) * ($rr.Bottom - $rr.Top)
      if ($a -gt $script:area) { $script:area = $a; $script:hwnd = $h }
      return $true
    }
    [ScrollProbe]::EnumWindows($cb, [IntPtr]::Zero) | Out-Null
    if ($script:area -gt 100000) { break }
    Start-Sleep -Milliseconds 500
  }
  Start-Sleep -Seconds $WaitSeconds
  $script:hwnd = [IntPtr]::Zero
  $script:area = 0
  $cb = [ScrollProbe+EnumProc]{
    param($h, $unused)
    if (-not [ScrollProbe]::IsWindowVisible($h)) { return $true }
    $wpid = [uint32]0
    [ScrollProbe]::GetWindowThreadProcessId($h, [ref]$wpid) | Out-Null
    if ($wpid -ne $thePid) { return $true }
    $rr = New-Object ScrollProbe+RECT
    [ScrollProbe]::GetWindowRect($h, [ref]$rr) | Out-Null
    $a = ($rr.Right - $rr.Left) * ($rr.Bottom - $rr.Top)
    if ($a -gt $script:area) { $script:area = $a; $script:hwnd = $h }
    return $true
  }
  [ScrollProbe]::EnumWindows($cb, [IntPtr]::Zero) | Out-Null
  if ($script:hwnd -eq [IntPtr]::Zero) { Write-Output 'NO_WINDOW'; exit 1 }
  $script:win = New-Object ScrollProbe+RECT
  [ScrollProbe]::GetWindowRect($script:hwnd, [ref]$script:win) | Out-Null
  $script:scale = [ScrollProbe]::GetDpiForWindow($script:hwnd) / 96.0
  if ($script:scale -le 0) { $script:scale = 1.0 }
  Write-Output ("window={0},{1} phys={2}x{3} scale={4}" -f $script:win.Left, $script:win.Top, ($script:win.Right - $script:win.Left), ($script:win.Bottom - $script:win.Top), $script:scale)
  [ScrollProbe]::SetForegroundWindow($script:hwnd) | Out-Null
}

function Stop-Rove {
  Get-Process rove, rove-dbg-menu105, rove-dbg-skia -ErrorAction SilentlyContinue | Stop-Process -Force
  Start-Sleep -Milliseconds 600
}

function P($x, $y) {
  [ScrollProbe]::SetCursorPos([int]($script:win.Left + $x * $script:scale), [int]($script:win.Top + $y * $script:scale)) | Out-Null
  Start-Sleep -Milliseconds 45
}
function Dn { [ScrollProbe]::mouse_event(2, 0, 0, 0, [UIntPtr]::Zero); Start-Sleep -Milliseconds 90 }
function Up { [ScrollProbe]::mouse_event(4, 0, 0, 0, [UIntPtr]::Zero); Start-Sleep -Milliseconds 120 }

# Press at $from, glide through $via (each point: x, y, hold-ms), release at the last.
function DragFrom($from, $via) {
  P $from[0] $from[1]
  Dn
  # Hold still first: a press that lands while the cursor is still moving raises
  # Rove's drag threshold (250ms / 24px).
  Start-Sleep -Milliseconds 220
  foreach ($pt in $via) {
    P $pt[0] $pt[1]
    if ($pt.Count -ge 3) { Start-Sleep -Milliseconds $pt[2] }
  }
  Start-Sleep -Milliseconds 150
  Up
  Start-Sleep -Milliseconds 500
}

function Count-Scroll($area, $dir) {
  $re = "\[drag\] 自动滚动 $area $dir "
  return @(Get-Content $logPath -Encoding UTF8 -ErrorAction SilentlyContinue | Where-Object { $_ -match $re }).Count
}

# --------------------------------------------------------------- run 1: details
Write-Cfg 'details'
Start-Rove

$row0 = @(($SidebarWidth + 90), 111)      # first row of the list (details view, 30px rows)
$listBottom = 582                          # 10px above the status bar at y=592
$statusBar = @(450, 606)
$searchBox = @(600, 50)

# --- 1. file list, vertical: hold in the bottom band until the list bottoms out.
DragFrom $row0 @(
  @($row0[0], ($row0[1] + 8)),
  @($row0[0], ($row0[1] + 8)),
  @($row0[0], ($listBottom - 40)),
  @($row0[0], $listBottom, 6000),
  @($row0[0], $listBottom, 300)
)
$nFilesDown = Count-Scroll 'files' 'down'
Check 'file list scrolls down while dragging in the bottom band' ($nFilesDown -ge 10) ("$nFilesDown log line(s)")
# 40 rows x 30px = 1200px of content; the band run covers ~3s at 1000px/s, so the list
# has to be at its very end - and the row under the pointer there is d039.
Check 'drop after the scroll lands in the folder under the pointer' (Test-Path (Join-Path $view 'd039\d000')) ("d039\d000 exists = " + (Test-Path (Join-Path $view 'd039\d000')))
Check 'the dragged row left its old place' (-not (Test-Path (Join-Path $view 'd000'))) ("view\d000 gone = " + (-not (Test-Path (Join-Path $view 'd000'))))

function Reset-View {
  # Put d000 back at the top and empty every sibling: each run starts from the same list.
  Get-ChildItem -Path $view -Directory | ForEach-Object {
    if ($_.Name -ne 'd000') { Get-ChildItem -Path $_.FullName -Force | Remove-Item -Recurse -Force -ErrorAction SilentlyContinue }
  }
  if (-not (Test-Path (Join-Path $view 'd000'))) { New-Item -ItemType Directory -Force -Path (Join-Path $view 'd000') | Out-Null }
  # The watcher needs a moment to re-list; dragging a stale row moves the wrong folder.
  Start-Sleep -Milliseconds 1500
}

# --- 2. sidebar / search box / status bar: one drag that sweeps the three zones.
#      The list is at its very end after section 1, so "up" has plenty of room.
Reset-View
$bSide = Count-Scroll 'sidebar' 'down'
$bUp = Count-Scroll 'search' 'up'
$bStatus = Count-Scroll 'status' 'down'
$sweepPts = New-Object System.Collections.ArrayList
# Sidebar column: whatever the row heights are, some point sits inside its list.
foreach ($y in 120, 160, 200, 240, 280, 320, 360, 400, 440, 480, 510, 540, 560, 575) {
  [void]$sweepPts.Add(@(90, $y, 120))
}
# Top bar: the search box is somewhere on the right half of that row.
foreach ($x in 300, 360, 420, 480, 540, 580, 620, 660, 700, 740, 780, 820) {
  [void]$sweepPts.Add(@($x, 50, 120))
}
# Status bar spans the window.
foreach ($x in 120, 300, 450, 600, 750) {
  [void]$sweepPts.Add(@($x, 606, 150))
}
$via = New-Object System.Collections.ArrayList
[void]$via.Add(@($row0[0], ($row0[1] + 8)))
[void]$via.Add(@($row0[0], ($row0[1] + 8)))
foreach ($pt in $sweepPts) { [void]$via.Add($pt) }
[void]$via.Add($statusBar)
[void]$via.Add(@($statusBar[0], $statusBar[1], 200))
DragFrom $row0 $via

$dSide = (Count-Scroll 'sidebar' 'down') - $bSide
$dUp = (Count-Scroll 'search' 'up') - $bUp
$dStatus = (Count-Scroll 'status' 'down') - $bStatus
Check 'sidebar scrolls down in its bottom band' ($dSide -ge 2) ("$dSide log line(s)")
Check 'search box scrolls the file list up' ($dUp -ge 3) ("$dUp log line(s)")
Check 'status bar scrolls the file list down' ($dStatus -ge 3) ("$dStatus log line(s)")
Check 'dropping on the status bar moves nothing' ((@(Get-ChildItem -Path $view -Directory).Count) -eq 40) ((@(Get-ChildItem -Path $view -Directory).Count).ToString() + ' folders in view')
Copy-Item $logPath (Join-Path (Split-Path -Parent $Exe) 'rove-run1.log') -Force
Check 'drag really ran in run 1' ((@(Get-Content $logPath -Encoding UTF8 | Where-Object { $_ -match '\[drag\] 拖拽循环结束' })).Count -ge 1) 'see rove-run1.log'
Stop-Rove

# -------------------------------------------------------------- run 2: columns
Write-Cfg 'columns'
# Columns view only scrolls sideways when the columns overflow: at 21 rows per column
# and ~86px per column, 40 entries make 2 columns inside a 680px viewport. Push it to
# 400 so there are ~19 columns (~1600px) and a real horizontal scroll range.
foreach ($i in 40..399) {
  New-Item -ItemType Directory -Force -Path (Join-Path $view ("d{0:000}" -f $i)) | Out-Null
}
Start-Rove
Reset-View
$bRight = Count-Scroll 'files' 'right'
# In columns view the row under a press depends on the column layout: try a few source
# points and keep whatever actually starts a drag (a miss only selects something).
$started = $false
foreach ($src in @(250, 300, 360)) {
  foreach ($sy in @(105, 130, 155)) {
    if ($started) { continue }
    DragFrom @($src, $sy) @(
      @($src, $sy),
      @(($src + 60), $sy),
      @(($src + 60), $sy),
      @(700, $sy, 500),
      @(880, $sy, 700),
      @($statusBar[0], $statusBar[1], 300)
    )
    if ((Count-Scroll 'files' 'right') -gt 0) { $started = $true }
  }
}
$dRight = (Count-Scroll 'files' 'right') - $bRight
Check 'columns view scrolls right in its right band' ($dRight -ge 3) ("$dRight log line(s) of files right")
Stop-Rove

$panics = @(Get-Content $logPath -Encoding UTF8 -ErrorAction SilentlyContinue | Where-Object { $_ -match '!! \[panic\]' })
Check 'no panics in the log' ($panics.Count -eq 0) ("$($panics.Count) line(s)")

Remove-Item $Root -Recurse -Force -ErrorAction SilentlyContinue
if ($failures.Count -gt 0) {
  Write-Output ("RESULT FAIL ({0})" -f ($failures -join ', '))
  exit 1
}
Write-Output 'RESULT PASS'
