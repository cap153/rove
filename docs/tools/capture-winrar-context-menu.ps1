# WinRAR context-menu command capture
#
# WinRAR's Explorer menu item "Add to archive..." is provided by a packaged
# shell extension (CLSID b41db860-64e4-11d2-9906-e49fadc173ca, implemented in
# RarExt.dll), not by a registry "command" string, so the command line it uses
# cannot be read from the registry. This script watches process creation and
# window titles while you click the menu item, and prints the real command line.
#
# Result on WinRAR 7.x (2025, MSIX build):
#   "WinRAR.exe" a -ep1 -scul -r0 -iext -imon1 -- . <items...>
# The two parts that actually matter are "-iext" and the "-- ." item: together
# they make WinRAR unable to derive an archive name, so it shows the
# "Archive name and parameters" dialog instead of compressing silently.
#
# Run:
#   powershell -NoProfile -ExecutionPolicy Bypass -File capture-winrar-context-menu.ps1
# Then right-click a file or folder -> WinRAR -> "Add to archive..." and leave
# the dialog open. Ctrl+C ends the loop early.
#
# The file is deliberately ASCII-only: Windows PowerShell 5.1 reads .ps1 files
# without a BOM as ANSI, and non-ASCII text there can break string literals.

$ErrorActionPreference = 'SilentlyContinue'
$log = Join-Path $env:USERPROFILE 'Downloads\winrar_capture.log'
Start-Transcript -Path $log -Force | Out-Null
Write-Host "Watching for 120s. Right-click a file/folder -> WinRAR -> 'Add to archive...' and leave the dialog open."
Write-Host "Output is also written to $log"
Write-Host ""

$procSeen = @{}
Get-CimInstance Win32_Process -Filter "Name='WinRAR.exe'" | ForEach-Object { $procSeen[$_.ProcessId] = 1 }

$winSeen = @{}
Get-Process | Where-Object { $_.MainWindowTitle } | ForEach-Object { $winSeen[$_.Id.ToString() + '|' + $_.MainWindowTitle] = 1 }

$deadline = (Get-Date).AddSeconds(120)
while ((Get-Date) -lt $deadline) {
    Get-CimInstance Win32_Process -Filter "Name='WinRAR.exe'" | ForEach-Object {
        if (-not $procSeen.ContainsKey($_.ProcessId)) {
            $procSeen[$_.ProcessId] = 1
            Write-Host ""
            Write-Host ("==== WinRAR.exe  PID=" + $_.ProcessId) -ForegroundColor Green
            Write-Host $_.CommandLine -ForegroundColor Green
        }
    }
    Get-Process | Where-Object { $_.MainWindowTitle } | ForEach-Object {
        $k = $_.Id.ToString() + '|' + $_.MainWindowTitle
        if (-not $winSeen.ContainsKey($k)) {
            $winSeen[$k] = 1
            Write-Host ("---- new window: '" + $_.MainWindowTitle + "'  process: " + $_.ProcessName + " (PID " + $_.Id + ")") -ForegroundColor Cyan
        }
    }
    Start-Sleep -Milliseconds 200
}
Write-Host "Done."
Stop-Transcript | Out-Null
