param(
  [Parameter(Mandatory=$true)][string]$Installer,
  [switch]$Desktop,
  [switch]$Phase3,
  [switch]$Phase4,
  [switch]$Office,
  [switch]$Projectless,
  [string]$UpgradeFrom,
  [switch]$ProviderUpgrade,
  [string]$Screenshots = (Join-Path (Split-Path $PSScriptRoot) 'docs/screenshots')
)
$ErrorActionPreference = 'Stop'
$setup = (Resolve-Path -LiteralPath $Installer).Path
$registered = Get-ItemProperty 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\*' -ErrorAction SilentlyContinue |
  Where-Object { $_.DisplayName -eq 'Giga Harness' }
if ($registered) { throw 'Уже существует зарегистрированная установка Giga Harness. Выберите чистый Windows профиль для теста установки.' }
$installDir = Join-Path ([IO.Path]::GetTempPath()) ('giga-install-'+[guid]::NewGuid().ToString('N'))
$initialSetup = $setup
if ($UpgradeFrom) {
  if (-not $Desktop) { throw 'UpgradeFrom requires Desktop acceptance.' }
  $initialSetup = (Resolve-Path -LiteralPath $UpgradeFrom).Path
}
$started = Start-Process -FilePath $initialSetup -ArgumentList @('/S',"/D=$installDir") -WindowStyle Hidden -PassThru -Wait
if ($started.ExitCode -ne 0) { throw "NSIS завершился с кодом $($started.ExitCode)" }
try {
  $app = Join-Path $installDir 'giga-harness.exe'
  $worker = Join-Path $installDir 'giga-worker.exe'
  if (-not (Test-Path -LiteralPath $app -PathType Leaf)) { throw 'Настольное приложение отсутствует после установки' }
  if (-not (Test-Path -LiteralPath $worker -PathType Leaf)) { throw 'Worker отсутствует после установки' }
  $initialVersion = (Get-Item -LiteralPath $app).VersionInfo.ProductVersion
  if ($Desktop) {
    $desktopOptions = @($app, $Screenshots)
    if ($Phase3) { $desktopOptions += '--phase3' }
    if ($Phase4) { $desktopOptions += '--phase4' }
    if ($Office) { $desktopOptions += '--office' }
    if ($Projectless) { $desktopOptions += '--projectless' }
    if ($UpgradeFrom) { $desktopOptions += @('--upgrade-to', $setup) }
    if ($ProviderUpgrade) { $desktopOptions += '--provider-upgrade' }
    & node (Join-Path $PSScriptRoot 'desktop-acceptance.mjs') @desktopOptions
    if ($LASTEXITCODE -ne 0) { throw 'Установленное настольное приложение не прошло приёмку' }
  }
  $installedVersion = (Get-Item -LiteralPath $app).VersionInfo.ProductVersion
  if ($UpgradeFrom -and $installedVersion -eq $initialVersion) { throw 'Desktop version did not change after update.' }
  & node (Join-Path $PSScriptRoot 'worker-acceptance.mjs') $worker
  if ($LASTEXITCODE -ne 0) { throw 'Установленный Worker не прошёл приёмку' }
  $verification = [ordered]@{
    installer = $setup
    initial_version = $initialVersion
    installed_version = $installedVersion
    desktop_sha256 = (Get-FileHash -LiteralPath $app -Algorithm SHA256).Hash
    worker_sha256 = (Get-FileHash -LiteralPath $worker -Algorithm SHA256).Hash
    desktop_smoke = [bool]$Desktop
  }
} finally {
  $uninstall = Join-Path $installDir 'uninstall.exe'
  if (Test-Path -LiteralPath $uninstall -PathType Leaf) {
    $removed = Start-Process -FilePath $uninstall -ArgumentList @('/S',"_?=$installDir") -WindowStyle Hidden -PassThru -Wait
    if ($removed.ExitCode -ne 0) { throw "NSIS деинсталлятор завершился с кодом $($removed.ExitCode)" }
  }
}
$verification.uninstalled = -not (Test-Path -LiteralPath (Join-Path $installDir 'giga-harness.exe'))
if (-not $verification.uninstalled) { throw 'Исполняемый файл остался после удаления' }
$verification | ConvertTo-Json
