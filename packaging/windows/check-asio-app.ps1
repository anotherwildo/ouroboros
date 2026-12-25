# An app on Steinberg's sample ASIO driver (asio-sample.cmd): starts on it, changes to Windows
# audio, back, and to one at another sample rate while it's open, and closes properly.
#   check-asio-app.ps1 APP.exe FOLDER     (its folder in %APPDATA%)
param($app, $folder)
$dir = "$env:APPDATA\$folder"; $log = "$dir\log.txt"; $file = "$dir\audio.txt"
New-Item -ItemType Directory -Force $dir | Out-Null
$env:OUROBOROS_AUDIO_TEST = "1"
Set-Content $file "ASIO Sample`n0"
$p = Start-Process $app -PassThru
function Count($what) { if (Test-Path $log) { @(Select-String -Path $log -SimpleMatch $what).Count } else { 0 } }
function Until($what, $n) {
  for ($i = 0; $i -lt 60; $i++) {
    $p.Refresh(); if ($p.HasExited) { Get-Content $log; throw "it closed by itself: $($p.ExitCode)" }
    if ((Count $what) -ge $n) { return }
    Start-Sleep -Milliseconds 500
  }
  Get-Content $log; throw "never saw '$what' ($n)"
}
$on = "ASIO Sample (ASIO, 44100 Hz"
Until $on 1; "started on ASIO"
Start-Sleep 3
Set-Content $file "`n0"; Start-Sleep 3
if ((Count $on) -ne 1) { Get-Content $log; throw "it didn't stop" }
Set-Content $file "ASIO Sample`n0"
Until $on 2; "and again, while it's open"
Set-Content $file "ASIO Sample`n256"
Until $on 3; "and with a block size"
Set-Content $file "ASIO Sample`n0`n4`n1`n2"
Until "input(s) from 5" 1; "and with input 5 alone (if it takes any), out of outputs 3 and 4"
Start-Sleep 2
Set-Content $file "ASIO Sample 48`n0"
Until "ASIO Sample 48 (ASIO, 48000 Hz" 1; "and another driver at another sample rate"
Start-Sleep 5; $p.Refresh()
"window: '$($p.MainWindowTitle)', $([int]$p.TotalProcessorTime.TotalSeconds) s of processor time"
if ($p.HasExited) { throw "it closed by itself" }
$p.CloseMainWindow() | Out-Null
if (-not $p.WaitForExit(20000)) { $p.Kill(); Get-Content $log; throw "it didn't close" }
"closed"
Get-Content $log
if (Select-String -Path $log -Pattern "panic" -Quiet) { throw "something broke" }
Remove-Item $file
