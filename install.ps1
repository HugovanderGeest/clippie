# Builds Clippie, puts it in C:\Users\<you>\Clippie and starts it whenever you log in.
# To remove: Unregister-ScheduledTask Clippie, quit Clippie next to the clock and delete the Clippie folder.
param([string]$exe)
$ErrorActionPreference = 'Stop'
$folder = Join-Path $env:USERPROFILE 'Clippie'
$target = Join-Path $folder 'clippie.exe'

if (-not $exe) {
  cargo build --release --manifest-path "$PSScriptRoot\Cargo.toml"
  if ($LASTEXITCODE) { throw 'Build failed' }
  $build = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { "$PSScriptRoot\target" }
  $exe = "$build\release\clippie.exe"
}
Get-Process clippie -ea 0 | Where-Object Path -eq $target | Stop-Process -Force

# Up to version 1.3 it was called Clipper. Take the settings along and leave nothing behind.
$old = Join-Path $env:USERPROFILE 'Clipper'
Get-ScheduledTask Clipper -ea 0 | Unregister-ScheduledTask -Confirm:$false
Get-Process clipper -ea 0 | Where-Object Path -eq "$old\clipper.exe" | Stop-Process -Force
Start-Sleep -Milliseconds 500
if ((Test-Path "$old\clipper.exe") -and -not (Test-Path $folder)) {
  Move-Item $old $folder
  Remove-Item "$folder\clipper.exe"
  if (Test-Path "$folder\clipper.log") { Move-Item "$folder\clipper.log" "$folder\clippie.log" }
}
New-Item -ItemType Directory -Force $folder | Out-Null
Copy-Item $exe $target -Force

$me = "$env:USERDOMAIN\$env:USERNAME"
$task = @{
  TaskName    = 'Clippie'
  Description = 'Saves the last 30 seconds of your game with F2'
  Action      = New-ScheduledTaskAction -Execute $target -WorkingDirectory $folder
  Trigger     = New-ScheduledTaskTrigger -AtLogOn -User $me
  Principal   = New-ScheduledTaskPrincipal -UserId $me -LogonType Interactive -RunLevel Limited
  # On battery too, without a time limit, and with normal priority (a task gets a low one by default).
  Settings    = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -ExecutionTimeLimit 0 -Priority 4 -MultipleInstances IgnoreNew -RestartCount 3 -RestartInterval (New-TimeSpan -Minutes 1)
}
Register-ScheduledTask @task -Force | Out-Null
Start-ScheduledTask Clippie
Start-Sleep 2
Get-ScheduledTask Clippie | Select-Object TaskName, State
Get-Process clippie -ea 0 | Select-Object Id, Path, PriorityClass, @{n='RAM (MB)';e={[math]::Round($_.WorkingSet64/1MB,1)}}
