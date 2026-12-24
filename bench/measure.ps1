<#
.SYNOPSIS
  The measurements of Manifold#1370 on the native app.

.DESCRIPTION
  Fully automatic: startup (process start -> window, -> first shell text), memory with 1/8/16
  panes, and output throughput (how long `cmd /c type` of a 10 MB file takes inside a pane).

  Every process this script starts is stopped by its PID, never by name.

.EXAMPLE
  .\bench\measure.ps1
#>
param(
  [string] $Native = (Join-Path $PSScriptRoot '..\target\release\manifold-native.exe'),
  [int[]] $PaneCounts = @(1, 8, 16),
  [int] $Runs = 5,
  [string] $Out = (Join-Path $PSScriptRoot ("results-{0}.md" -f (Get-Date -Format 'yyyyMMdd-HHmm')))
)

$ErrorActionPreference = 'Stop'
$Native = (Resolve-Path $Native).Path
$work = Join-Path $env:TEMP ("manifold-bench-" + [guid]::NewGuid().ToString('N').Substring(0, 8))
New-Item -ItemType Directory -Path $work | Out-Null
$shellNames = @('powershell.exe', 'pwsh.exe', 'cmd.exe', 'conhost.exe', 'OpenConsole.exe')

function Get-Tree([int] $RootPid) {
  $all = Get-CimInstance Win32_Process -Property ProcessId, ParentProcessId, Name, WorkingSetSize, PrivatePageCount, CreationDate
  $byParent = @{}
  foreach ($p in $all) {
    $key = [int]$p.ParentProcessId
    if (-not $byParent.ContainsKey($key)) { $byParent[$key] = New-Object System.Collections.ArrayList }
    [void]$byParent[$key].Add($p)
  }
  $root = $all | Where-Object { $_.ProcessId -eq $RootPid }
  if (-not $root) { return @() }
  $tree = New-Object System.Collections.ArrayList
  $queue = New-Object System.Collections.Queue
  $queue.Enqueue($root)
  while ($queue.Count -gt 0) {
    $p = $queue.Dequeue()
    # A recycled PID can name an older process as parent; children are never older than parents.
    [void]$tree.Add($p)
    if ($byParent.ContainsKey([int]$p.ProcessId)) {
      foreach ($c in $byParent[[int]$p.ProcessId]) {
        if ($c.CreationDate -ge $p.CreationDate) { $queue.Enqueue($c) }
      }
    }
  }
  return $tree
}

function Measure-Memory([int] $RootPid) {
  $tree = Get-Tree $RootPid
  $app = $tree | Where-Object { $shellNames -notcontains $_.Name }
  $shells = $tree | Where-Object { $shellNames -contains $_.Name }
  $mb = { param($xs, $prop) [math]::Round((($xs | Measure-Object -Property $prop -Sum).Sum) / 1MB, 1) }
  [pscustomobject]@{
    AppPrivateMB = & $mb $app 'PrivatePageCount'
    AppWorkingSetMB = & $mb $app 'WorkingSetSize'
    AppProcesses = @($app).Count
    ShellPrivateMB = & $mb $shells 'PrivatePageCount'
    Shells = @($shells | Where-Object { $_.Name -in 'powershell.exe', 'pwsh.exe' }).Count
  }
}

# Stops the tree by PID + start time, so a PID reused in between is never hit (bench/tree.ps1).
function Stop-Tree([int] $RootPid) {
  & (Join-Path $PSScriptRoot 'tree.ps1') -RootPid $RootPid -Kill
}

function Wait-Until([scriptblock] $Condition, [int] $TimeoutMs = 30000) {
  $sw = [Diagnostics.Stopwatch]::StartNew()
  while ($sw.ElapsedMilliseconds -lt $TimeoutMs) {
    if (& $Condition) { return $true }
    Start-Sleep -Milliseconds 25
  }
  return $false
}

function Median([double[]] $xs) {
  $s = $xs | Sort-Object
  if ($s.Count -eq 0) { return $null }
  if ($s.Count % 2) { return $s[[int][math]::Floor($s.Count / 2)] }
  return ($s[$s.Count / 2 - 1] + $s[$s.Count / 2]) / 2
}

function Read-Timing([string] $File, [string] $Label) {
  if (-not (Test-Path $File)) { return $null }
  $line = Get-Content $File | Where-Object { $_ -like "$Label *" } | Select-Object -First 1
  if ($line) { return [double]($line -split ' ')[1] }
  return $null
}

function Start-Native([string[]] $Arguments) {
  # Windows PowerShell in every pane, whatever the settings pick: the numbers stay comparable with
  # the earlier ones, and the `--run` commands below are PowerShell.
  $Arguments = @('--shell', 'powershell') + $Arguments
  # Windows PowerShell's Start-Process joins the list with spaces and quotes nothing.
  $line = ($Arguments | ForEach-Object { if ($_ -match '\s') { '"' + $_ + '"' } else { $_ } }) -join ' '
  $sw = [Diagnostics.Stopwatch]::StartNew()
  $p = Start-Process -FilePath $Native -ArgumentList $line -PassThru -WorkingDirectory $work
  [pscustomobject]@{ Process = $p; Clock = $sw }
}

$report = New-Object System.Collections.ArrayList
function Say([string] $Line) { Write-Host $Line; [void]$report.Add($Line) }

Say "# Manifold#1370 measurements, $(Get-Date -Format 'yyyy-MM-dd HH:mm')"
Say ""
Say ("Machine: {0}, {1} logical CPUs, {2} GB RAM, {3}" -f (Get-CimInstance Win32_Processor | Select-Object -First 1).Name.Trim(),
  (Get-CimInstance Win32_ComputerSystem).NumberOfLogicalProcessors,
  [math]::Round((Get-CimInstance Win32_ComputerSystem).TotalPhysicalMemory / 1GB),
  ((Get-CimInstance Win32_VideoController | Where-Object { $_.Name -notlike '*Virtual*' } | Select-Object -First 1).Name))
Say "Native: $Native ($([math]::Round((Get-Item $Native).Length / 1MB, 1)) MB)"
Say ""

try {
  # --- Startup ---------------------------------------------------------------------------------
  Say "## Startup (native, $Runs runs; the first one is the coldest)"
  Say ""
  Say "| run | process start -> window (ms) | main -> window (ms) | main -> first shell text (ms) |"
  Say "|---|---|---|---|"
  $toWindow = @(); $toText = @()
  for ($i = 1; $i -le $Runs; $i++) {
    $timing = Join-Path $work "timing-$i.txt"
    $run = Start-Native @('--timing', $timing)
    $ok = Wait-Until { $run.Process.Refresh(); $run.Process.MainWindowHandle -ne [IntPtr]::Zero }
    $external = $run.Clock.ElapsedMilliseconds
    [void](Wait-Until { (Read-Timing $timing 'first-text') -ne $null } 15000)
    $window = Read-Timing $timing 'window-open'
    $text = Read-Timing $timing 'first-text'
    Stop-Tree $run.Process.Id
    if ($ok) { $toWindow += $external }
    if ($text) { $toText += $text }
    Say "| $i | $external | $window | $text |"
    Start-Sleep -Milliseconds 500
  }
  Say "| median | $(Median $toWindow) | | $(Median $toText) |"
  Say ""

  # --- Memory ----------------------------------------------------------------------------------
  Say "## Memory (native)"
  Say ""
  Say "App = the app's own processes; shells (PowerShell + its console host) are listed apart, they cost the same in both apps."
  Say ""
  Say "| panes | app private (MB) | app working set (MB) | app processes | shells | shells private (MB) |"
  Say "|---|---|---|---|---|---|"
  foreach ($n in $PaneCounts) {
    $run = Start-Native @('--panes', "$n")
    [void](Wait-Until { (Get-Tree $run.Process.Id | Where-Object { $_.Name -eq 'powershell.exe' }).Count -ge $n } 30000)
    Start-Sleep -Seconds 4 # every prompt drawn, the first-frame allocations settled
    $m = Measure-Memory $run.Process.Id
    Stop-Tree $run.Process.Id
    Say "| $n | $($m.AppPrivateMB) | $($m.AppWorkingSetMB) | $($m.AppProcesses) | $($m.Shells) | $($m.ShellPrivateMB) |"
    Start-Sleep -Milliseconds 500
  }
  Say ""

  # --- Throughput ------------------------------------------------------------------------------
  $big = Join-Path $work 'big.txt'
  $line = ('The quick brown fox jumps over the lazy dog 0123456789 ' * 2).TrimEnd()
  $sb = New-Object System.Text.StringBuilder
  for ($i = 0; $i -lt 100000; $i++) { [void]$sb.Append($i).Append(' ').AppendLine($line) }
  [IO.File]::WriteAllText($big, $sb.ToString())
  $bigMB = [math]::Round((Get-Item $big).Length / 1MB, 1)
  $result = Join-Path $work 'type-ms.txt'
  # The same line works pasted into any terminal: the shell itself times how long the output takes
  # to get through the pty, which is as fast as the terminal reading it.
  # Single quotes only: Windows PowerShell's Start-Process does not escape inner double quotes.
  $typeCommand = "`$t = Measure-Command { cmd /c type '$big' }; [math]::Round(`$t.TotalMilliseconds) | Out-File -Encoding ascii '$result'"

  Say "## Output throughput (native, $bigMB MB, 100 000 lines, cmd /c type)"
  Say ""
  Say "| run | time (ms) | MB/s |"
  Say "|---|---|---|"
  $times = @()
  for ($i = 1; $i -le 3; $i++) {
    Remove-Item $result -ErrorAction SilentlyContinue
    $run = Start-Native @('--run', "$typeCommand; exit")
    [void](Wait-Until { Test-Path $result } 120000)
    [void](Wait-Until { $run.Process.HasExited } 10000)
    Stop-Tree $run.Process.Id
    $ms = [double](Get-Content $result -ErrorAction SilentlyContinue | Select-Object -First 1)
    if ($ms) { $times += $ms; Say "| $i | $ms | $([math]::Round($bigMB / ($ms / 1000), 1)) |" } else { Say "| $i | (no result) | |" }
  }
  Say "| median | $(Median $times) | |"
  Say ""

  $report | Set-Content -Encoding utf8 $Out
  Write-Host "`nSaved: $Out"
} finally {
  # Also on a throw or Ctrl+C: the 11 MB test file must go.
  Remove-Item -Recurse -Force $work -ErrorAction SilentlyContinue
}
