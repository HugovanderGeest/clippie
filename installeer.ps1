# Bouwt Clipper, zet hem in C:\Users\<jij>\Clipper en start hem voortaan mee als je inlogt.
# Weghalen: Unregister-ScheduledTask Clipper, sluit Clipper af bij de klok en verwijder de map Clipper.
param([string]$exe)
$ErrorActionPreference = 'Stop'
$map = Join-Path $env:USERPROFILE 'Clipper'
$doel = Join-Path $map 'clipper.exe'

if (-not $exe) {
  cargo build --release --manifest-path "$PSScriptRoot\Cargo.toml"
  if ($LASTEXITCODE) { throw 'Bouwen lukte niet' }
  $bouwmap = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { "$PSScriptRoot\target" }
  $exe = "$bouwmap\release\clipper.exe"
}
Get-Process clipper -ea 0 | Where-Object Path -eq $doel | Stop-Process -Force
Start-Sleep -Milliseconds 500
New-Item -ItemType Directory -Force $map | Out-Null
Copy-Item $exe $doel -Force

$ik = "$env:USERDOMAIN\$env:USERNAME"
$taak = @{
  TaskName    = 'Clipper'
  Description = 'Bewaart de laatste 30 seconden van je spel met F2'
  Action      = New-ScheduledTaskAction -Execute $doel -WorkingDirectory $map
  Trigger     = New-ScheduledTaskTrigger -AtLogOn -User $ik
  Principal   = New-ScheduledTaskPrincipal -UserId $ik -LogonType Interactive -RunLevel Limited
  # Ook op de accu, zonder tijdslimiet, en met gewone prioriteit (standaard krijgt een taak een lage).
  Settings    = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -ExecutionTimeLimit 0 -Priority 4 -MultipleInstances IgnoreNew -RestartCount 3 -RestartInterval (New-TimeSpan -Minutes 1)
}
Register-ScheduledTask @taak -Force | Out-Null
Start-ScheduledTask Clipper
Start-Sleep 2
Get-ScheduledTask Clipper | Select-Object TaskName, State
Get-Process clipper -ea 0 | Select-Object Id, Path, PriorityClass, @{n='RAM (MB)';e={[math]::Round($_.WorkingSet64/1MB,1)}}
