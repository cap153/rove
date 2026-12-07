# Verifies two index behaviours end to end, without touching the UI by hand:
#   1. "refresh only when used": with search_idle_rescan_minutes = 1, the index
#      gets rebuilt after a real search once it is older than the threshold
#      (log: "index: stale (>1 min), refreshing in the background").
#   2. "search keeps working during a rebuild": a second search fired while the
#      rebuild runs still returns hits, from the previous index.
#
# Evidence comes from the log only (ROVE_LOG=2), so no screenshots are needed:
#   [search] global "e" -> 1000/7662 hits     <- search that triggered the refresh
#   index: stale (>1 min), refreshing ...
#   [search] global "ev" -> 101/101 hits      <- search during the rebuild
#   index: installed staged build (9951 entries)
#
# Uses an isolated APPDATA/LOCALAPPDATA so the real config is untouched.
param(
  [string]$Exe = 'C:\Users\captain\Downloads\rove-dbg-menu105.exe',
  [string]$Base = 'C:\tmp_probe_stale'
)

if (-not (Test-Path "$Base\Roaming\Rove")) {
  New-Item -ItemType Directory -Force -Path "$Base\Roaming\Rove" | Out-Null
  New-Item -ItemType Directory -Force -Path "$Base\Local\Rove" | Out-Null
}
$cfg = '{"is_first_run": false, "language": "zh-CN", "window_width": 1000, "window_height": 700, "recent": [], "search_excluded_drives": ["D"], "search_mft_elevated": true, "search_idle_rescan_minutes": 1, "search_excluded_dir_names": ["windows","program files","program files (x86)","$recycle.bin","system volume information","appdata","node_modules","target"]}'
[System.IO.File]::WriteAllText("$Base\Roaming\Rove\config.json", $cfg, (New-Object System.Text.UTF8Encoding($false)))
$env:APPDATA = "$Base\Roaming"
$env:LOCALAPPDATA = "$Base\Local"
$env:ROVE_LOG = '2'
$env:ROVE_SEARCH = 'rov'

Add-Type @'
using System;
using System.Runtime.InteropServices;
public class P {
  [DllImport("user32.dll")] public static extern IntPtr SetProcessDpiAwarenessContext(IntPtr v);
  [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
  [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
  [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, IntPtr pid);
  [DllImport("user32.dll")] public static extern bool AttachThreadInput(uint a, uint b, bool f);
  [DllImport("user32.dll")] public static extern void keybd_event(byte vk, byte scan, uint flags, UIntPtr extra);
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
  [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
  [DllImport("user32.dll")] public static extern void mouse_event(uint f, int dx, int dy, uint d, UIntPtr e);
  [DllImport("user32.dll")] public static extern IntPtr LoadKeyboardLayout(string id, uint flags);
  [DllImport("user32.dll")] public static extern IntPtr ActivateKeyboardLayout(IntPtr hkl, uint flags);
  [DllImport("imm32.dll")] public static extern bool ImmAssociateContextEx(IntPtr h, IntPtr ctx, uint flags);
  public struct RECT { public int Left, Top, Right, Bottom; }
}
'@
[P]::SetProcessDpiAwarenessContext([IntPtr](-4)) | Out-Null

Get-Process | Where-Object { $_.ProcessName -like 'rove*' } | Stop-Process -Force -ErrorAction SilentlyContinue
Start-Sleep -Milliseconds 800
Start-Process -FilePath $Exe | Out-Null
Start-Sleep -Seconds 3
$p = Get-Process | Where-Object { $_.ProcessName -like 'rove*' } | Select-Object -First 1
$h = $p.MainWindowHandle

# US keyboard + no IME context: synthetic keys are swallowed otherwise.
$hkl = [P]::LoadKeyboardLayout('00000409', 1)
[P]::ActivateKeyboardLayout($hkl, 0) | Out-Null
[P]::ImmAssociateContextEx($h, [IntPtr]::Zero, 0) | Out-Null

# Real foreground: click inside the file area first.
$r = New-Object P+RECT
[P]::GetWindowRect($h, [ref]$r) | Out-Null
$fg = [P]::GetForegroundWindow()
$t1 = [P]::GetWindowThreadProcessId($fg, [IntPtr]::Zero)
$t2 = [P]::GetWindowThreadProcessId($h, [IntPtr]::Zero)
[P]::AttachThreadInput($t1, $t2, $true) | Out-Null
[P]::SetForegroundWindow($h) | Out-Null
Start-Sleep -Milliseconds 300
[P]::SetCursorPos([int](($r.Left + $r.Right) / 2), [int](($r.Top + $r.Bottom) / 2)) | Out-Null
[P]::mouse_event(0x0002, 0, 0, 0, [UIntPtr]::Zero)
[P]::mouse_event(0x0004, 0, 0, 0, [UIntPtr]::Zero)
Start-Sleep -Milliseconds 300

$log = Join-Path (Split-Path -Parent $Exe) 'rove.log'
for ($i = 0; $i -lt 40; $i++) {
  Start-Sleep -Milliseconds 500
  if (Select-String -Path $log -Pattern 'index: installed \d+ entries' -Quiet) { break }
}
Write-Output 'built'
Start-Sleep -Seconds 70
Write-Output 'stale-now'

function Type-Char([string]$c) {
  $vk = [int][char]::ToUpper($c)
  [P]::keybd_event([byte]$vk, 0, 0, [UIntPtr]::Zero)
  [P]::keybd_event([byte]$vk, 0, 2, [UIntPtr]::Zero)
  Start-Sleep -Milliseconds 120
}

# Ctrl+F focuses the search box; the first letter triggers the stale refresh.
[P]::keybd_event(0x11, 0, 0, [UIntPtr]::Zero)
[P]::keybd_event(0x46, 0, 0, [UIntPtr]::Zero)
[P]::keybd_event(0x46, 0, 2, [UIntPtr]::Zero)
[P]::keybd_event(0x11, 0, 2, [UIntPtr]::Zero)
Start-Sleep -Milliseconds 400
Type-Char 'e'
Start-Sleep -Milliseconds 900
Type-Char 'v'
Start-Sleep -Seconds 12
Get-Process | Where-Object { $_.ProcessName -like 'rove*' } | Stop-Process -Force -ErrorAction SilentlyContinue
Write-Output '--- evidence ---'
Get-Content $log -Encoding UTF8 | Select-String -Pattern '\[search\] global|index: stale|installed |global index built|!!' | Select-Object -Last 14
