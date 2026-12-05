param(
  [Parameter(ParameterSetName='Launch',Mandatory=$true)][string]$Executable,
  [Parameter(ParameterSetName='Existing',Mandatory=$true)][int]$ExistingProcessId,
  [ValidateRange(10,300)][int]$Seconds = 20,
  [ValidateRange(1,60)][int]$WarmupSeconds = 8,
  [switch]$GpuCounters
)
$ErrorActionPreference = 'Stop'
$profile = $null
if ($PSCmdlet.ParameterSetName -eq 'Existing') {
  $app = Get-Process -Id $ExistingProcessId
} else {
  $absoluteExe = (Resolve-Path -LiteralPath $Executable).Path
  $profile = New-Item -ItemType Directory -Path (Join-Path ([IO.Path]::GetTempPath()) ('giga-idle-'+[guid]::NewGuid().ToString('N')))
  $previous = [Environment]::GetEnvironmentVariable('GIGA_HARNESS_PROFILE','Process')
  [Environment]::SetEnvironmentVariable('GIGA_HARNESS_PROFILE',$profile.FullName,'Process')
  try {
    $app = Start-Process -FilePath $absoluteExe -WindowStyle Hidden -PassThru
  } finally {
    [Environment]::SetEnvironmentVariable('GIGA_HARNESS_PROFILE',$previous,'Process')
  }
}
function Get-AppTree([int]$Root) {
  $processes = @(Get-CimInstance Win32_Process)
  $pids = [Collections.Generic.HashSet[int]]::new()
  [void]$pids.Add($Root)
  do {
    $changed = $false
    foreach ($row in $processes) {
      if ($pids.Contains([int]$row.ParentProcessId) -and $pids.Add([int]$row.ProcessId)) { $changed = $true }
    }
  } while ($changed)
  Get-Process -Id @($pids) -ErrorAction SilentlyContinue
}
function Snapshot([int]$Root) {
  $processes = @(Get-AppTree $Root)
  $ids = @($processes.Id)
  $privateWorking = @(Get-CimInstance -ClassName Win32_PerfFormattedData_PerfProc_Process -OperationTimeoutSec 5 -ErrorAction SilentlyContinue |
    Where-Object { $ids -contains $_.IDProcess })
  $running = $processes | Measure-Object CPU -Sum
  $rootProcess = $processes | Where-Object Id -eq $Root | Select-Object -First 1
  [ordered]@{
    timestamp = [DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds()
    names = @($processes | Group-Object ProcessName | ForEach-Object { "$($_.Name) x$($_.Count)" })
    processes = $processes.Count
    process_ids = $ids
    cpu_seconds = [double]$running.Sum
    working_set_mib = [math]::Round((($processes | Measure-Object WorkingSet64 -Sum).Sum / 1MB),2)
    private_bytes_mib = [math]::Round((($processes | Measure-Object PrivateMemorySize64 -Sum).Sum / 1MB),2)
    root_private_bytes_mib = [math]::Round(($rootProcess.PrivateMemorySize64 / 1MB),2)
    private_working_set_mib = if ($privateWorking.Count -eq $ids.Count) {
      [math]::Round((($privateWorking | Measure-Object WorkingSetPrivate -Sum).Sum / 1MB),2)
    } else { $null }
  }
}
function GpuSnapshot([int[]]$ProcessIds) {
  $engine = @(Get-CimInstance Win32_PerfFormattedData_GPUPerformanceCounters_GPUEngine -OperationTimeoutSec 5 -ErrorAction SilentlyContinue)
  $memory = @(Get-CimInstance Win32_PerfFormattedData_GPUPerformanceCounters_GPUProcessMemory -OperationTimeoutSec 5 -ErrorAction SilentlyContinue)
  if (!$engine.Count -or !$memory.Count) { return }
  $engines = @($engine | Where-Object { $_.Name -match '^pid_(\d+)_' -and $ProcessIds -contains [int]$Matches[1] } |
    Group-Object { $_.Name -replace '^pid_\d+_', '' } | ForEach-Object { ($_.Group | Measure-Object UtilizationPercentage -Sum).Sum })
  $usage = @($memory | Where-Object { $_.Name -match '^pid_(\d+)_' -and $ProcessIds -contains [int]$Matches[1] })
  [ordered]@{
    busiest_engine_percent = [double](($engines | Measure-Object -Maximum).Maximum)
    dedicated_mib = [math]::Round((($usage | Measure-Object DedicatedUsage -Sum).Sum / 1MB),2)
    shared_mib = [math]::Round((($usage | Measure-Object SharedUsage -Sum).Sum / 1MB),2)
  }
}

try {
  Start-Sleep -Seconds $WarmupSeconds
  if ($app.HasExited) { throw "Giga Harness exited with code $($app.ExitCode)" }
  $first = Snapshot $app.Id
  $gpu = @()
  if ($GpuCounters) {
    $time = [Diagnostics.Stopwatch]::StartNew()
    while ($time.Elapsed.TotalSeconds -lt $Seconds) {
      $snapshot = GpuSnapshot $first.process_ids
      if ($snapshot) { $gpu += $snapshot }
      Start-Sleep -Seconds 2
    }
  } else {
    Start-Sleep -Seconds $Seconds
  }
  $last = Snapshot $app.Id
  $duration = ($last.timestamp - $first.timestamp)/1000.0
  [ordered]@{
    warmup_seconds = $WarmupSeconds
    duration_seconds = [math]::Round($duration,2)
    average_cpu_percent_of_one_core = [math]::Round([math]::Max(0.0,100.0*($last.cpu_seconds-$first.cpu_seconds)/$duration),2)
    gpu_samples = $gpu
    first = $first
    last = $last
  } | ConvertTo-Json -Depth 5
} finally {
  if ($profile) {
    if (-not $app.HasExited) {
      $app.CloseMainWindow() | Out-Null
      if (-not $app.WaitForExit(3000)) { Stop-Process -Id $app.Id -ErrorAction SilentlyContinue }
    }
    $tempRoot = [IO.Path]::GetFullPath([IO.Path]::GetTempPath()).TrimEnd('\') + '\'
    $target = [IO.Path]::GetFullPath($profile.FullName)
    if ($target.StartsWith($tempRoot,[StringComparison]::OrdinalIgnoreCase) -and $profile.Name.StartsWith('giga-idle-')) {
      Remove-Item -LiteralPath $target -Recurse -Force -ErrorAction SilentlyContinue
    }
  }
}
