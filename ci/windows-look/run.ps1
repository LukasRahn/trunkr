param(
  [Parameter(Mandatory)] [string] $Exe,
  [string] $Out = "$PWD\windows-shots"
)
# Windows' own look and real input (#1007), on GitHub's Windows runner only: a machine of its own,
# thrown away after the job, with a desktop, so real key presses there reach nobody's window.
#
#   powershell -File ci/windows-look/run.ps1 <manifold-native.exe> [<out folder>]
#
# 1. The scenario look.txt through the app's --script: pictures of the window (scenario/).
# 2. A plain start on a throwaway data folder, so the run owns it and holds Bring to front: a
#    picture of the window and of the whole screen (the frameless title bar on the desktop).
# 3. Another app comes to the front (an Alt tap and SetForegroundWindow), then a real
#    Ctrl+Alt+1: Manifold must be the foreground window within 10 s (hotkey.txt, before-hotkey.png, after-hotkey.png).
# Exits 1 when the scenario or the key check failed.
$ErrorActionPreference = 'Stop'
# Real clicks and keys go to whatever window is in front: never on a desktop somebody works at.
if ($env:GITHUB_ACTIONS -ne 'true' -or $env:RUNNER_ENVIRONMENT -ne 'github-hosted') {
  throw "run.ps1 presses real keys: it runs only on GitHub's own Windows runner"
}

Add-Type -AssemblyName System.Drawing
Add-Type @'
using System;
using System.Runtime.InteropServices;
public static class Look {
  [StructLayout(LayoutKind.Sequential)] public struct RECT { public int L, T, R, B; }
  [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
  [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
  [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
  [DllImport("user32.dll")] public static extern bool PrintWindow(IntPtr h, IntPtr hdc, uint flags);
  [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
  [DllImport("user32.dll")] public static extern void keybd_event(byte vk, byte scan, uint flags, UIntPtr extra);
  [DllImport("user32.dll")] public static extern int GetSystemMetrics(int index);
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern IntPtr FindWindow(string cls, string title);
  public static uint ForegroundPid() {
    uint pid;
    GetWindowThreadProcessId(GetForegroundWindow(), out pid);
    return pid;
  }
}
'@
[Look]::SetProcessDPIAware() | Out-Null

New-Item -ItemType Directory -Force $Out | Out-Null
$failed = @()
$started = @()

function Wait-Window($process, [int] $seconds) {
  $sw = [Diagnostics.Stopwatch]::StartNew()
  while ($sw.Elapsed.TotalSeconds -lt $seconds) {
    $process.Refresh()
    if ($process.HasExited) { return [IntPtr]::Zero }
    if ($process.MainWindowHandle -ne [IntPtr]::Zero) { return $process.MainWindowHandle }
    Start-Sleep -Milliseconds 100
  }
  return [IntPtr]::Zero
}

# The window's own content (PrintWindow, PW_RENDERFULLCONTENT).
function Save-Window([IntPtr] $h, [string] $file) {
  $r = New-Object Look+RECT
  if (-not [Look]::GetWindowRect($h, [ref]$r)) { "no picture of the window: no rectangle"; return }
  $w = $r.R - $r.L; $hh = $r.B - $r.T
  $bmp = New-Object System.Drawing.Bitmap $w, $hh
  $g = [System.Drawing.Graphics]::FromImage($bmp)
  $hdc = $g.GetHdc()
  $ok = [Look]::PrintWindow($h, $hdc, 2)
  $g.ReleaseHdc($hdc)
  if ($ok) { $bmp.Save($file, [System.Drawing.Imaging.ImageFormat]::Png); "saved $file (${w}x$hh)" }
  else { "PrintWindow took no picture for $file" }
  $g.Dispose(); $bmp.Dispose()
}

# The whole screen as it shows: the title bar, the shadow, what lies in front.
function Save-Screen([string] $file) {
  $w = [Look]::GetSystemMetrics(0); $hh = [Look]::GetSystemMetrics(1)
  $bmp = New-Object System.Drawing.Bitmap $w, $hh
  $g = [System.Drawing.Graphics]::FromImage($bmp)
  try { $g.CopyFromScreen(0, 0, 0, 0, $bmp.Size); $bmp.Save($file, [System.Drawing.Imaging.ImageFormat]::Png); "saved $file (${w}x$hh)" }
  catch { "no picture of the screen for ${file}: $($_.Exception.Message)" }
  $g.Dispose(); $bmp.Dispose()
}

# A top-level window by its title: a console host's window is not the form's.
function Wait-Titled([string] $title, [int] $seconds) {
  $sw = [Diagnostics.Stopwatch]::StartNew()
  while ($sw.Elapsed.TotalSeconds -lt $seconds) {
    $h = [Look]::FindWindow([NullString]::Value, $title)
    if ($h -ne [IntPtr]::Zero) { return $h }
    Start-Sleep -Milliseconds 100
  }
  return [IntPtr]::Zero
}

function Wait-Foreground([int] $processId, [int] $seconds) {
  $sw = [Diagnostics.Stopwatch]::StartNew()
  while ($sw.Elapsed.TotalSeconds -lt $seconds) {
    if ([Look]::ForegroundPid() -eq $processId) { return $true }
    Start-Sleep -Milliseconds 100
  }
  return $false
}

# Copies the data folder's own logs (crash.log, boot.log) next to the pictures.
function Save-Logs([string] $data, [string] $prefix) {
  Get-ChildItem $data -Filter *.log -ErrorAction SilentlyContinue |
    ForEach-Object { Copy-Item $_.FullName (Join-Path $Out "$prefix-$($_.Name)") }
}

try {
  # 1. The scenario: the app's own pictures. A scripted run takes no lock and holds no key.
  "== scenario"
  $scenarioData = Join-Path $env:RUNNER_TEMP 'look-scenario-data'
  New-Item -ItemType Directory -Force $scenarioData | Out-Null
  $scenarioOut = Join-Path $Out 'scenario'
  $look = Join-Path $PSScriptRoot 'look.txt'
  $p = Start-Process $Exe -ArgumentList '--data-dir', $scenarioData, '--script', $look, '--script-out', $scenarioOut -PassThru
  $started += $p
  $null = $p.Handle # keeps the exit code readable once it ended
  # The app's own watchdog ends a hung run; this is the last resort.
  if (-not $p.WaitForExit(600000)) {
    Stop-Process -Id $p.Id -Force
    $failed += 'the scenario did not end within 10 minutes'
  } elseif ($p.ExitCode -ne 0) {
    $failed += "the scenario ended with $($p.ExitCode), see scenario/script.txt"
  }
  Get-Content (Join-Path $scenarioOut 'script.txt') -ErrorAction SilentlyContinue
  Save-Logs $scenarioData 'scenario'

  # 2. A plain start that owns its data folder, so it holds Bring to front.
  "== plain start"
  $data = Join-Path $env:RUNNER_TEMP 'look-data'
  New-Item -ItemType Directory -Force $data | Out-Null
  # Smaller than the runner's 1024x768 screen, so screen.png holds all of the title bar.
  $app = Start-Process $Exe -ArgumentList '--data-dir', $data, '--window-size', '960x640' -PassThru
  $started += $app
  $window = Wait-Window $app 60
  if ($window -eq [IntPtr]::Zero) { throw 'the app showed no window within 60 s' }
  Start-Sleep -Seconds 8
  Save-Window $window (Join-Path $Out 'window.png')
  Save-Screen (Join-Path $Out 'screen.png')

  # 3. Another app in front; then a real Ctrl+Alt+1.
  "== Bring to front"
  $form = 'Add-Type -AssemblyName System.Windows.Forms; $f = New-Object Windows.Forms.Form; ' +
    '$f.Text = ''Another app''; $f.Width = 640; $f.Height = 400; $f.StartPosition = ''CenterScreen''; ' +
    '[Windows.Forms.Application]::Run($f)'
  # No window style: a minimised or hidden start applies to the form's first show too. The form is
  # found by its title, as the console's window would be the process's main window first.
  $other = Start-Process powershell -ArgumentList '-NoProfile', '-Command', $form -PassThru
  $started += $other
  $otherWindow = Wait-Titled 'Another app' 30
  if ($otherWindow -eq [IntPtr]::Zero) { throw 'the other app showed no window within 30 s' }
  Start-Sleep -Seconds 1
  # Not a click: the form lies inside Manifold's window and may open behind it. Windows lets a
  # process take the foreground once it sent the last input: an Alt tap first.
  [Look]::keybd_event(0x12, 0, 0, [UIntPtr]::Zero)
  [Look]::keybd_event(0x12, 0, 0x0002, [UIntPtr]::Zero)
  [Look]::SetForegroundWindow($otherWindow) | Out-Null
  if (-not (Wait-Foreground $other.Id 5)) {
    throw "the other app did not come to the front (foreground pid $([Look]::ForegroundPid()))"
  }
  Save-Screen (Join-Path $Out 'before-hotkey.png')

  $up = 0x0002 # KEYEVENTF_KEYUP
  [Look]::keybd_event(0x11, 0, 0, [UIntPtr]::Zero)   # Ctrl
  [Look]::keybd_event(0x12, 0, 0, [UIntPtr]::Zero)   # Alt
  [Look]::keybd_event(0x31, 0, 0, [UIntPtr]::Zero)   # 1
  Start-Sleep -Milliseconds 50
  [Look]::keybd_event(0x31, 0, $up, [UIntPtr]::Zero)
  [Look]::keybd_event(0x12, 0, $up, [UIntPtr]::Zero)
  [Look]::keybd_event(0x11, 0, $up, [UIntPtr]::Zero)
  $front = Wait-Foreground $app.Id 10
  Start-Sleep -Milliseconds 500
  Save-Screen (Join-Path $Out 'after-hotkey.png')
  $line = if ($front) { "PASS Ctrl+Alt+1 brought Manifold (pid $($app.Id)) to the front" }
    else { "FAIL Ctrl+Alt+1: the foreground window is pid $([Look]::ForegroundPid()), not Manifold's $($app.Id)" }
  $line
  Set-Content (Join-Path $Out 'hotkey.txt') $line
  if (-not $front) { $failed += 'Ctrl+Alt+1 did not bring Manifold to the front' }
} catch {
  $failed += $_.Exception.Message
} finally {
  foreach ($p in $started) { if (-not $p.HasExited) { Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue } }
  # What a plain start kept running (KEEP_TERMINALS): the runner is thrown away, but the job waits.
  Get-Process manifold-holder -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
  if ($data) { Save-Logs $data 'app' }
}

if ($failed.Count) {
  foreach ($why in $failed) { "::error::$why" }
  exit 1
}
