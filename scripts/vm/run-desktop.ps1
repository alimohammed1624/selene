# Run a command line on the desktop of the logged-in user, which SSH sessions
# do not have. Returns its output and exit code, unless -Detach is given.
# Usage: run-desktop.ps1 -Command 'C:\selene\vkcube.exe --c 100' [-Detach]
param([Parameter(Mandatory)][string]$Command, [switch]$Detach)
$ErrorActionPreference = 'Stop'
$id = [guid]::NewGuid().ToString('N').Substring(0, 8)
$name = "selene-$id"; $base = "C:\selene\run-$id"
# PowerShell itself runs hidden, so that only the program shows.
@"
`$text = & cmd.exe /c '$($Command.Replace("'", "''")) 2>&1'
Set-Content '$base.txt' `$text
Set-Content '$base.rc' `$LASTEXITCODE
"@ | Set-Content "$base.ps1"
$action = New-ScheduledTaskAction -Execute conhost.exe -Argument "--headless powershell.exe -NoProfile -ExecutionPolicy Bypass -File $base.ps1"
$principal = New-ScheduledTaskPrincipal -UserId "$env:COMPUTERNAME\selene" -LogonType Interactive
Register-ScheduledTask $name -Action $action -Principal $principal | Out-Null
Start-ScheduledTask $name
if ($Detach) { Start-Sleep 1; Unregister-ScheduledTask $name -Confirm:$false; exit 0 }
while (-not (Test-Path "$base.rc")) { Start-Sleep -Milliseconds 100 }
Start-Sleep -Milliseconds 100
Get-Content "$base.txt"; $rc = [int](Get-Content "$base.rc")
Unregister-ScheduledTask $name -Confirm:$false; Remove-Item "$base.*"
exit $rc
