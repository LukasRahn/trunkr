param(
  [Parameter(Mandatory)] [string] $Exe,
  [string[]] $Arguments = @(),
  [string] $Out = "$PSScriptRoot\shot.png",
  [int] $WaitMs = 4000,
  # Optional title regex for a secondary window of THIS process, e.g. '^Headquarters'.
  [string] $WindowTitle = "",
  # Points to read the colour at, "x,y;x,y" in window pixels: prints e.g. "pixel 558,370 = #f4f4f3".
  [string] $Probe = "",
  [switch] $Keep
)
# Starts $Exe with $Arguments, waits, takes a picture of the selected window, kills it by PID.
# Never types into anything: input comes from the app's own --run / --actions options.
# The picture is the window's own content (PrintWindow, PW_RENDERFULLCONTENT): right even while
# another window covers it or the session is locked. Only if that fails is the screen copied.
Add-Type -AssemblyName System.Drawing
Add-Type @'
using System;
using System.Runtime.InteropServices;
using System.Text;
public static class W {
  public delegate bool EnumWindowProc(IntPtr h, IntPtr param);
  [StructLayout(LayoutKind.Sequential)] public struct RECT { public int L, T, R, B; }
  [DllImport("user32.dll")] public static extern bool EnumWindows(EnumWindowProc callback, IntPtr param);
  [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
  [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern int GetWindowText(IntPtr h, StringBuilder text, int count);
  public static string Title(IntPtr h) {
    var text = new StringBuilder(1024);
    GetWindowText(h, text, text.Capacity);
    return text.ToString();
  }
  public static IntPtr Find(uint pid, string pattern) {
    var found = IntPtr.Zero;
    var regex = new System.Text.RegularExpressions.Regex(pattern);
    EnumWindows((h, unused) => {
      uint owner;
      GetWindowThreadProcessId(h, out owner);
      if (owner == pid && IsWindowVisible(h) && regex.IsMatch(Title(h))) {
        found = h;
        return false;
      }
      return true;
    }, IntPtr.Zero);
    return found;
  }
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
  [DllImport("user32.dll")] public static extern bool PrintWindow(IntPtr h, IntPtr hdc, uint flags);
  [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
}
'@
[W]::SetProcessDPIAware() | Out-Null
# Validate before launching so an invalid regex cannot leave a test instance running.
if ($WindowTitle) {
  try { [void][regex]::new($WindowTitle) }
  catch { throw "Invalid -WindowTitle regex: $($_.Exception.Message)" }
}
$sw = [Diagnostics.Stopwatch]::StartNew()
$sp = @{ FilePath = $Exe; PassThru = $true; WorkingDirectory = (Split-Path $Exe) }
if ($Arguments.Count -gt 0) { $sp.ArgumentList = $Arguments }
$p = Start-Process @sp
$h = [IntPtr]::Zero
while ($sw.ElapsedMilliseconds -lt 15000) {
  $p.Refresh()
  if ($p.HasExited) { break }
  $h = if ($WindowTitle) { [W]::Find($p.Id, $WindowTitle) } else { $p.MainWindowHandle }
  if ($h -ne [IntPtr]::Zero) { break }
  Start-Sleep -Milliseconds 20
}
"window after ms: $($sw.ElapsedMilliseconds)"
if ($p.HasExited) { "EXITED early, code $($p.ExitCode)"; exit 1 }
if ($h -eq [IntPtr]::Zero) {
  "NO WINDOW: no visible window of pid $($p.Id) matched '$WindowTitle'"
  Stop-Process -Id $p.Id -Force
  exit 1
}
Start-Sleep -Milliseconds $WaitMs
$p.Refresh()
"pid $($p.Id) title '$([W]::Title($h))' ws=$([math]::Round($p.WorkingSet64/1MB,1))MB private=$([math]::Round($p.PrivateMemorySize64/1MB,1))MB"
$r = New-Object W+RECT
$w = 0; $hh = 0
if ([W]::GetWindowRect($h, [ref]$r)) { $w = $r.R - $r.L; $hh = $r.B - $r.T }
if ($p.HasExited -or $w -le 0 -or $hh -le 0) {
  "NO WINDOW: the app exited or its window is gone"
  if (-not $p.HasExited) { Stop-Process -Id $p.Id -Force }
  exit 1
}
$bmp = New-Object System.Drawing.Bitmap $w, $hh
$g = [System.Drawing.Graphics]::FromImage($bmp)
$hdc = $g.GetHdc()
$printed = [W]::PrintWindow($h, $hdc, 2) # PW_RENDERFULLCONTENT
$g.ReleaseHdc($hdc)
if (-not $printed) {
  "PrintWindow failed: copying the screen (a covering window would show instead)"
  try { $g.CopyFromScreen($r.L, $r.T, 0, 0, $bmp.Size) }
  catch { "NO PICTURE: the screen cannot be copied either (locked session?)"; Stop-Process -Id $p.Id -Force; exit 1 }
}
$bmp.Save($Out, [System.Drawing.Imaging.ImageFormat]::Png)
"saved $Out (${w}x$hh)"
foreach ($point in ($Probe -split ';' | Where-Object { $_ })) {
  if ($point -notmatch '^\s*(\d+)\s*,\s*(\d+)\s*$') { "probe '$point': not x,y"; continue }
  $x = [int]$Matches[1]; $y = [int]$Matches[2]
  if ($x -ge $w -or $y -ge $hh) { "probe $x,${y}: outside the ${w}x$hh window"; continue }
  $c = $bmp.GetPixel($x, $y)
  "pixel $x,$y = #{0:x2}{1:x2}{2:x2}" -f $c.R, $c.G, $c.B
}
$g.Dispose(); $bmp.Dispose()
if (-not $Keep) { Stop-Process -Id $p.Id -Force; "killed pid $($p.Id)" }
