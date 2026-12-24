<#
.SYNOPSIS
  Memory of a process and everything it started, as JSON; with -Kill, stops that tree instead.

.DESCRIPTION
  App processes and shells (PowerShell, cmd and their console hosts) are summed apart: the shells
  cost the same in every terminal. A child counts only if it started after its parent (a recycled
  PID can name an older process as parent), and -Kill stops only processes whose PID AND start time
  still match what was found — never anything by name.
#>
param([Parameter(Mandatory)] [int] $RootPid, [switch] $Kill)

$shellNames = @('powershell.exe', 'pwsh.exe', 'cmd.exe', 'conhost.exe', 'OpenConsole.exe')
$all = Get-CimInstance Win32_Process -Property ProcessId, ParentProcessId, Name, WorkingSetSize, PrivatePageCount, CreationDate
$byParent = @{}
foreach ($p in $all) {
  $key = [int]$p.ParentProcessId
  if (-not $byParent.ContainsKey($key)) { $byParent[$key] = New-Object System.Collections.ArrayList }
  [void]$byParent[$key].Add($p)
}
$tree = New-Object System.Collections.ArrayList
$root = $all | Where-Object { $_.ProcessId -eq $RootPid }
if ($root) {
  $queue = New-Object System.Collections.Queue
  $queue.Enqueue($root)
  while ($queue.Count -gt 0) {
    $p = $queue.Dequeue()
    [void]$tree.Add($p)
    if ($byParent.ContainsKey([int]$p.ProcessId)) {
      foreach ($c in $byParent[[int]$p.ProcessId]) { if ($c.CreationDate -ge $p.CreationDate) { $queue.Enqueue($c) } }
    }
  }
}

if ($Kill) {
  foreach ($t in $tree) {
    $now = Get-CimInstance Win32_Process -Filter "ProcessId=$($t.ProcessId)" -Property CreationDate
    if ($now -and $now.CreationDate -eq $t.CreationDate) {
      try { Stop-Process -Id $t.ProcessId -Force -ErrorAction Stop } catch {}
    }
  }
  return
}

$app = @($tree | Where-Object { $shellNames -notcontains $_.Name })
$shells = @($tree | Where-Object { $shellNames -contains $_.Name })
$mb = { param($xs, $prop) [math]::Round((($xs | Measure-Object -Property $prop -Sum).Sum) / 1MB, 1) }
[pscustomobject]@{
  appPrivateMB = & $mb $app 'PrivatePageCount'
  appWorkingSetMB = & $mb $app 'WorkingSetSize'
  appProcesses = $app.Count
  shells = @($shells | Where-Object { $_.Name -in 'powershell.exe', 'pwsh.exe' }).Count
  shellPrivateMB = & $mb $shells 'PrivatePageCount'
} | ConvertTo-Json -Compress
