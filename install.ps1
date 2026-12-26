# Builds Clipper, puts it in C:\Users\<you>\Clipper and starts it whenever you log in.
# To remove: Unregister-ScheduledTask Clipper, quit Clipper next to the clock and delete the Clipper folder.
param([string]$exe)
$ErrorActionPreference = 'Stop'
$folder = Join-Path $env:USERPROFILE 'Clipper'
$target = Join-Path $folder 'clipper.exe'

if (-not $exe) {
  cargo build --release --manifest-path "$PSScriptRoot\Cargo.toml"
  if ($LASTEXITCODE) { throw 'Build failed' }
  $build = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { "$PSScriptRoot\target" }
  $exe = "$build\release\clipper.exe"
}
Get-Process clipper -ea 0 | Where-Object Path -eq $target | Stop-Process -Force
Start-Sleep -Milliseconds 500
New-Item -ItemType Directory -Force $folder | Out-Null
Copy-Item $exe $target -Force

$me = "$env:USERDOMAIN\$env:USERNAME"
$task = @{
  TaskName    = 'Clipper'
  Description = 'Saves the last 30 seconds of your game with F2'
  Action      = New-ScheduledTaskAction -Execute $target -WorkingDirectory $folder
  Trigger     = New-ScheduledTaskTrigger -AtLogOn -User $me
  Principal   = New-ScheduledTaskPrincipal -UserId $me -LogonType Interactive -RunLevel Limited
  # On battery too, without a time limit, and with normal priority (a task gets a low one by default).
  Settings    = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -ExecutionTimeLimit 0 -Priority 4 -MultipleInstances IgnoreNew -RestartCount 3 -RestartInterval (New-TimeSpan -Minutes 1)
}
Register-ScheduledTask @task -Force | Out-Null
Start-ScheduledTask Clipper
Start-Sleep 2
Get-ScheduledTask Clipper | Select-Object TaskName, State
Get-Process clipper -ea 0 | Select-Object Id, Path, PriorityClass, @{n='RAM (MB)';e={[math]::Round($_.WorkingSet64/1MB,1)}}
