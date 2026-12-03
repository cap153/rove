<#
.SYNOPSIS
  Rove 自动截图探针：找到 Rove 的真实窗口、截全窗口、可选横向滚动，再截一张。

.DESCRIPTION
  这个脚本是被两个 bug 逼出来的，留着当纪念（也是以后复现 UI 问题的标准起手式）：

  1. Windows PowerShell 默认**不是** DPI-aware。在 1.5× 缩放的屏幕上
     `GetWindowRect` 返回的是「虚拟化」坐标（被除以 1.5），而
     `Graphics.CopyFromScreen` 按物理像素抓图 —— 两者不一致，截出来只有
     窗口左上角一小块，看起来像「怎么都截不全屏」。所以脚本第一件事就是
     `SetProcessDpiAwarenessContext(-4)`（PER_MONITOR_AWARE_V2），必须在
     任何窗口/屏幕 API 之前调用。
     **但这两个调用会静默失败**：宿主进程的清单里已经声明过 dpiAware 时
     `SetProcessDpiAwarenessContext` 返回 FALSE（ACCESS_DENIED），线程那个也
     可能因为别处先设过而不生效 —— 于是又变成「只有左上角」，而且一句报错都
     没有。所以调完必须用 `GetAwarenessFromDpiAwarenessContext` 复查；不到
     PER_MONITOR（2）就按 `GetDpiForWindow/96` 把矩形放大再抓图。脚本会打印
     `dpi=… awareness=… scale=…`：`scale=1.5` 表示正在补偿。

  2. `Process.MainWindowHandle` 在这个 app 上不可靠：进程里有个 6×6 的
     辅助窗，取到它就会截到一块 6×6 的图。所以改成 EnumWindows 枚举该进程
     所有可见顶层窗口，挑面积最大的那个。

  默认用隔离的 APPDATA/LOCALAPPDATA（不碰你真实配置）并把窗口开成指定逻辑
  尺寸，这样每次跑的列布局/行数都是同一套数字，便于对照日志。

.EXAMPLE
  # 回收站、多列视图、滚到底后截图
  .\probe-window.ps1 -Exe C:\Users\captain\Downloads\rove-dbg-menu105.exe `
      -Seed 'recycle://' -Scroll 40 -OutPrefix cols

.NOTES
  日志走 ROVE_LOG=2，写到 exe 所在目录的 rove.log（即 cwd）。多列视图的关键
  证据是这一行：`[collay] pane=0 total=… rust_rows=… slint_rows=… cols=…`。

  合成输入（键入 / Alt+Left）要先切美式键盘，否则会被输入法吃掉 ——
  细节与其它脚本之外的坑见同目录 README.md「自动截图 / 自动化探测的坑」。
#>
param(
  [string]$Exe = 'C:\Users\captain\Downloads\rove-dbg-menu105.exe',
  [string]$Seed = 'C:\Windows\System32',
  [string]$ViewMode = 'columns',
  [int]$Width = 900,
  [int]$Height = 480,
  [int]$Scroll = 0,
  [string]$OutPrefix = 'probe',
  [int]$WaitSeconds = 5
)

Add-Type -AssemblyName System.Windows.Forms, System.Drawing
Add-Type @"
using System; using System.Runtime.InteropServices; using System.Text;
public class RoveProbe {
  [DllImport("user32.dll")] public static extern bool SetProcessDpiAwarenessContext(IntPtr v);
  [DllImport("user32.dll")] public static extern bool SetThreadDpiAwarenessContext(IntPtr v);
  [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
  [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
  [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
  [DllImport("user32.dll")] public static extern void mouse_event(uint f, int dx, int dy, int d, UIntPtr e);
  [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  [DllImport("user32.dll")] public static extern IntPtr GetThreadDpiAwarenessContext();
  [DllImport("user32.dll")] public static extern int GetAwarenessFromDpiAwarenessContext(IntPtr c);
  [DllImport("user32.dll")] public static extern uint GetDpiForWindow(IntPtr h);
  [DllImport("user32.dll")] public static extern int GetSystemMetrics(int i);
  public delegate bool EnumProc(IntPtr h, IntPtr p);
  [DllImport("user32.dll")] public static extern bool EnumWindows(EnumProc cb, IntPtr p);
  public struct RECT { public int Left, Top, Right, Bottom; }
}
"@
# 必须最先调用：否则下面所有坐标都是「虚拟化」的，截图会错位。
[RoveProbe]::SetProcessDpiAwarenessContext([IntPtr](-4)) | Out-Null
[RoveProbe]::SetThreadDpiAwarenessContext([IntPtr](-4)) | Out-Null
# 复查：0=UNAWARE 1=SYSTEM 2=PER_MONITOR。上面两句可能都白调了（静默失败），
# 这时坐标仍是虚拟化的，抓图必须按 DPI 倍数补偿，否则只截到左上角。
function Get-DpiAwareness {
  $c = [RoveProbe]::GetThreadDpiAwarenessContext()
  if ($c -eq [IntPtr]::Zero) { return 0 }
  return [RoveProbe]::GetAwarenessFromDpiAwarenessContext($c)
}
$dpiAwareness = Get-DpiAwareness

$appData = 'C:\tmp_probe_appdata'
$localAppData = 'C:\tmp_probe_local'
$env:APPDATA = $appData
$env:LOCALAPPDATA = $localAppData
$env:ROVE_LOG = '2'
$outDir = Split-Path -Parent $MyInvocation.MyCommand.Path
if (-not (Test-Path $outDir)) { $outDir = (Get-Location).Path }

# ---- 种子配置：隔离目录 + 固定窗口尺寸 + 指定视图/路径 ----
$cfgDir = Join-Path $appData 'Rove'
New-Item -ItemType Directory -Force -Path $cfgDir | Out-Null
New-Item -ItemType Directory -Force -Path (Join-Path $localAppData 'Rove') | Out-Null
$cfgPath = Join-Path $cfgDir 'config.json'
# 注意：PS 5.1 的 ConvertFrom-Json 没有 -AsHashtable，用 PSCustomObject + Add-Member
# 逐项覆盖；否则整个配置会被重写成最小对象，Rove 会退回默认窗口尺寸（1440×900）。
$cfg = $null
if (Test-Path $cfgPath) {
  try { $cfg = Get-Content $cfgPath -Raw -Encoding UTF8 | ConvertFrom-Json } catch { $cfg = $null }
}
if ($null -eq $cfg) { $cfg = New-Object PSObject }
function Set-Cfg($name, $value) {
  $cfg | Add-Member -Force -NotePropertyName $name -NotePropertyValue $value
}
Set-Cfg 'window_width' $Width
Set-Cfg 'window_height' $Height
Set-Cfg 'window_x' 60
Set-Cfg 'window_y' 40
Set-Cfg 'window_maximized' $false
Set-Cfg 'view_mode' $ViewMode
Set-Cfg 'startup_tab' 'last_tabs'
Set-Cfg 'last_tabs' @(@{ paths = @($Seed); active_pane = 0; is_settings = $false })
$json = ($cfg | ConvertTo-Json -Depth 8)
# 无 BOM：Rove 的 config.json 解析器不接受 BOM。
[System.IO.File]::WriteAllText($cfgPath, $json, (New-Object System.Text.UTF8Encoding($false)))

# ---- 起进程 ----
Get-Process rove-dbg-menu105, rove-dbg-skia -ErrorAction SilentlyContinue | Stop-Process -Force
Start-Sleep -Milliseconds 800
$p = Start-Process -FilePath $Exe -PassThru
if ($p.HasExited) { Write-Output 'exited early'; exit 1 }
Start-Sleep -Seconds $WaitSeconds

# ---- 找真正的窗口（MainWindowHandle 会拿到 6×6 的辅助窗）----
$thePid = [uint32]$p.Id
$script:bestHwnd = [IntPtr]::Zero
$script:bestArea = 0
$cb = [RoveProbe+EnumProc]{
  param($h, $x)
  if (-not [RoveProbe]::IsWindowVisible($h)) { return $true }
  $wpid = [uint32]0
  [RoveProbe]::GetWindowThreadProcessId($h, [ref]$wpid) | Out-Null
  if ($wpid -ne $thePid) { return $true }
  $r = New-Object RoveProbe+RECT
  [RoveProbe]::GetWindowRect($h, [ref]$r) | Out-Null
  $a = ($r.Right - $r.Left) * ($r.Bottom - $r.Top)
  if ($a -gt $script:bestArea) { $script:bestArea = $a; $script:bestHwnd = $h }
  return $true
}
[RoveProbe]::EnumWindows($cb, [IntPtr]::Zero) | Out-Null
$h = $script:bestHwnd
if ($h -eq [IntPtr]::Zero) {
  Write-Output 'no window found'
  Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue
  exit 1
}
[RoveProbe]::SetForegroundWindow($h) | Out-Null
Start-Sleep -Milliseconds 700

$rect = New-Object RoveProbe+RECT
[RoveProbe]::GetWindowRect($h, [ref]$rect) | Out-Null
$w = $rect.Right - $rect.Left
$ht = $rect.Bottom - $rect.Top
$dpi = 96
try { $dpi = [int][RoveProbe]::GetDpiForWindow($h) } catch { $dpi = 96 }
if ($dpi -le 0) { $dpi = 96 }
# PER_MONITOR 时 GetWindowRect 给的就是物理像素；否则要按 DPI 倍数放大。
$capScale = if ($dpiAwareness -ge 2) { 1.0 } else { $dpi / 96.0 }
Write-Output ("window={0}x{1} at {2},{3} dpi={4} awareness={5} scale={6}" -f `
  $w, $ht, $rect.Left, $rect.Top, $dpi, $dpiAwareness, $capScale)

function Save-Shot([string]$name) {
  # 非 PER_MONITOR 时 `rect`（逻辑像素）与 CopyFromScreen（物理像素）单位不同，
  # 这里补上倍数，否则画面只剩左上角一块。
  $sx = [int][Math]::Round($rect.Left * $capScale)
  $sy = [int][Math]::Round($rect.Top * $capScale)
  $sw = [int][Math]::Round($w * $capScale)
  $sh = [int][Math]::Round($ht * $capScale)
  $bmp = New-Object System.Drawing.Bitmap $sw, $sh
  $g = [System.Drawing.Graphics]::FromImage($bmp)
  $g.CopyFromScreen($sx, $sy, 0, 0, (New-Object System.Drawing.Size $sw, $sh))
  $path = Join-Path $outDir ("$name.png")
  $bmp.Save($path)
  $g.Dispose(); $bmp.Dispose()
  Write-Output "saved $path"
}

Save-Shot ($OutPrefix + '_a')
if ($Scroll -ne 0) {
  # 滚轮：在文件区中央（横向滚在列视图里由滚动条/Shift 处理，这里直接发滚轮）
  [RoveProbe]::SetCursorPos($rect.Left + [int]($w * 0.55), $rect.Top + [int]($ht * 0.5)) | Out-Null
  Start-Sleep -Milliseconds 300
  for ($i = 0; $i -lt [Math]::Abs($Scroll); $i++) {
    $delta = if ($Scroll -gt 0) { -120 } else { 120 }
    [RoveProbe]::mouse_event(0x0800, 0, 0, $delta, [UIntPtr]::Zero)
    Start-Sleep -Milliseconds 110
  }
  Start-Sleep -Seconds 2
  Save-Shot ($OutPrefix + '_b')
}

$p.Refresh()
if (-not $p.HasExited) { Stop-Process -Id $p.Id -Force }
Write-Output 'done'
