#Requires -Version 7
# Usage: pwsh -File bench\smoke.ps1 [-Config <file>] [-Release] [-TimeoutSec <n>] [-- <app arguments>]
# (PowerShell 7: its Remove-Item does not follow a junction an agent left in the data folder, and
# its ProcessStartInfo.ArgumentList quotes each argument.)
[CmdletBinding(PositionalBinding = $false)]
param(
  # A config to start with (copied into the throwaway folder); without
  # one, a config with Discord's presence off.
  [string] $Config = "",
  # The release build instead of the debug build.
  [switch] $Release,
  # Seconds to wait for the app to end before it is ended by PID; 0 waits until it ends.
  [int] $TimeoutSec = 0,
  # The rest, after `--`: arguments for the app (--actions, --keys, --run, --panes …), each as
  # given, spaces included.
  [Parameter(ValueFromRemainingArguments)]
  [string[]] $Arguments = @()
)
# A smoke run of the app on this machine (#1011): builds the app, the askpass helper and the
# holder, starts the app on a new throwaway data folder with the smoke config and a cleaned
# environment, waits for it to end, then ends what is left of it by PID (the app, the holders it
# kept in that folder) and removes the folder. Never types into anything: input comes from the
# app's own --run / --actions / --keys options. Exit code: the app's (0 when it was ended at
# -TimeoutSec), or 1 when something of the run was left behind.
$ErrorActionPreference = 'Stop'

# Windows only.
if ([Environment]::OSVersion.Platform -ne 'Win32NT') {
  Write-Output "smoke.ps1 runs on Windows only."
  exit 1
}

$root = Split-Path $PSScriptRoot -Parent
# A name the app stored, from the one file they are written in.
function Get-StoredName([string] $Constant) {
  $names = Get-Content -Raw -LiteralPath (Join-Path $root 'crates\core\src\names.rs')
  if ($names -notmatch "(?m)^pub const ${Constant}: &str = `"(.*)`";") { throw "no $Constant in names.rs" }
  $Matches[1]
}
$buildProfile = if ($Release) { 'release' } else { 'debug' }
$exe = Join-Path $root "target\$buildProfile\trunkr.exe"
if ($Config -and -not (Test-Path -LiteralPath $Config -PathType Leaf)) {
  Write-Output "No config at $Config."
  exit 1
}

$build = @('build', '-p', 'trunkr', '-p', 'trunkr_askpass', '-p', 'trunkr_holder')
if ($Release) { $build += '--release' }
Push-Location $root
try { & cargo @build } finally { Pop-Location }
if ($LASTEXITCODE -ne 0) { Write-Output "Build failed."; exit $LASTEXITCODE }

$data = Join-Path ([IO.Path]::GetTempPath()) ("trunkr-smoke-" + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $data | Out-Null
# The temp folder can come in its short 8.3 form, a process's path always in its long one.
Add-Type -Namespace Smoke -Name Path -MemberDefinition @'
[DllImport("kernel32.dll", CharSet = CharSet.Unicode)]
public static extern uint GetLongPathNameW(string shortPath, System.Text.StringBuilder longPath, uint size);
'@
$long = [Text.StringBuilder]::new(32768)
if ([Smoke.Path]::GetLongPathNameW($data, $long, $long.Capacity) -gt 0) { $data = $long.ToString() }
$configFile = Join-Path $data (Get-StoredName 'CONFIG_FILE')
if ($Config) {
  Copy-Item -LiteralPath $Config -Destination $configFile
} else {
  # Rich Presence is on by default: keep the run out of the user's Discord status.
  Set-Content -LiteralPath $configFile -Value '{ "settings": { "discordPresence": false } }' -Encoding UTF8
}

# The app inherits this process's environment: what a session or a shell set for itself
# (CLAUDE*, the panes' own, NO_COLOR) goes for the run and comes back after it.
$cleaned = @{}
$paneVar, $formerVar = (Get-StoredName 'PANE_VAR'), (Get-StoredName 'FORMER_PANE_VAR')
Get-ChildItem Env: | Where-Object { $_.Name -like 'CLAUDE*' -or $_.Name -like "$paneVar*" -or $_.Name -like "$formerVar*" -or $_.Name -eq 'NO_COLOR' } |
  ForEach-Object { $cleaned[$_.Name] = $_.Value }
foreach ($name in $cleaned.Keys) { Remove-Item -LiteralPath "Env:$name" }
# Whatever the config says, the run stays out of the user's real Discord status.
$env:TRUNKR_DISCORD_OFF = '1'

# The holders this run kept: their binary is the copy in <data>\holders\bin.
function Get-RunHolders {
  Get-Process -Name 'trunkr-holder' -ErrorAction SilentlyContinue |
    Where-Object { $_.Path -and $_.Path.StartsWith("$data\", [StringComparison]::OrdinalIgnoreCase) }
}

$code = 1
$app = $null
try {
  # Process.Start keeps the process's handle, so its exit code can be read after it ended, and
  # ArgumentList quotes each argument on its own.
  $start = [Diagnostics.ProcessStartInfo]::new($exe)
  $start.UseShellExecute = $false
  $start.WorkingDirectory = Split-Path $exe
  foreach ($arg in @('--data-dir', $data) + $Arguments) { $start.ArgumentList.Add($arg) }
  $app = [Diagnostics.Process]::Start($start)
  Write-Output "started pid $($app.Id), data folder $data"
  $timedOut = $false
  if ($TimeoutSec -gt 0) {
    if (-not $app.WaitForExit($TimeoutSec * 1000)) {
      Write-Output "still running after $TimeoutSec s: ended by PID"
      $timedOut = $true
      Stop-Process -Id $app.Id -Force
      $app.WaitForExit()
    }
  } else {
    $app.WaitForExit()
  }
  # Ended at -TimeoutSec is the run's planned end, not the app's failure.
  $code = if ($timedOut) { 0 } else { $app.ExitCode }
  Write-Output "app ended, code $($app.ExitCode)"
} finally {
  Remove-Item -LiteralPath Env:TRUNKR_DISCORD_OFF -ErrorAction SilentlyContinue
  foreach ($name in $cleaned.Keys) { Set-Item -LiteralPath "Env:$name" -Value $cleaned[$name] }
  if ($app -and -not $app.HasExited) { Stop-Process -Id $app.Id -Force -ErrorAction SilentlyContinue }
  # What "End all…" did not end: by PID, never by name.
  foreach ($holder in Get-RunHolders) {
    Write-Output "holder pid $($holder.Id) still running: ended by PID"
    Stop-Process -Id $holder.Id -Force -ErrorAction SilentlyContinue
    try { $holder.WaitForExit(5000) | Out-Null } catch {}
  }
  # A link inside the folder (a junction an agent made) goes as a link, never what it points to.
  Get-ChildItem -LiteralPath $data -Recurse -Force -Attributes ReparsePoint -ErrorAction SilentlyContinue |
    Sort-Object { $_.FullName.Length } -Descending |
    ForEach-Object { try { $_.Delete() } catch {} }
  # A process that just ended can hold its files a moment longer.
  for ($try = 0; $try -lt 20 -and (Test-Path -LiteralPath $data); $try++) {
    try { Remove-Item -LiteralPath $data -Recurse -Force } catch { Start-Sleep -Milliseconds 250 }
  }
}

$left = @()
if (@(Get-RunHolders).Count -gt 0) { $left += 'a trunkr-holder process' }
if (Test-Path -LiteralPath $data) { $left += "the data folder $data" }
if ($left.Count -gt 0) {
  Write-Output ("Left behind: " + ($left -join ', '))
  exit 1
}
Write-Output "nothing left behind"
exit $code
