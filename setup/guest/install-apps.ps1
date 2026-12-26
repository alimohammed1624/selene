# Installs the helper that lists and opens programs for the client: compiles
# selene-apps.cs, selene-mouse.cs and selene-programs.cs, lets Remote Desktop show single programs, and
# starts the helper and its part for the mouse whenever the user signs in. Safe to run again.
$ErrorActionPreference = 'Stop'
$folder = Join-Path $env:ProgramFiles 'Selene'
$program = Join-Path $folder 'selene-apps.exe'
$new = Join-Path $folder 'selene-apps.new.exe'
$compiler = "$env:WINDIR\Microsoft.NET\Framework64\v4.0.30319\csc.exe"
$output = & $compiler /nologo /optimize /target:winexe "/out:$new" /r:System.Web.Extensions.dll (Join-Path $folder 'selene-apps.cs') (Join-Path $folder 'selene-mouse.cs') (Join-Path $folder 'selene-programs.cs') 2>&1
if ($LASTEXITCODE) { throw "The helper could not be compiled: $output" }

$task = 'Selene apps'
$mouse = 'Selene mouse'
Stop-ScheduledTask $task -ErrorAction SilentlyContinue
Stop-ScheduledTask $mouse -ErrorAction SilentlyContinue
Get-Process selene-apps -ErrorAction SilentlyContinue | Stop-Process -Force
for ($i = 0; $i -lt 20; $i++) { try { Move-Item $new $program -Force; break } catch { if ($i -eq 19) { throw }; Start-Sleep -Milliseconds 250 } }

# Windows Pro shows single programs only if they are on this list. The helper is
# the only entry: it opens everything else inside the session.
$list = 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Terminal Server\TSAppAllowList\Applications\selene-apps'
New-Item -Force $list | Out-Null
Set-ItemProperty $list Name 'Selene'
Set-ItemProperty $list Path $program
Set-ItemProperty $list CommandLineSetting 0

$user = "$env:COMPUTERNAME\$env:USERNAME"
$atLogOn = New-ScheduledTaskTrigger -AtLogOn -User $user
Register-ScheduledTask $task -Force -Action (New-ScheduledTaskAction -Execute $program) -Trigger $atLogOn `
    -Principal (New-ScheduledTaskPrincipal -UserId $user -LogonType Interactive -RunLevel Limited) `
    -Settings (New-ScheduledTaskSettingsSet -ExecutionTimeLimit 0 -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries) | Out-Null
# With administrator rights, or games that have them would not get the movement. Parallel: each session has its own.
Register-ScheduledTask $mouse -Force -Action (New-ScheduledTaskAction -Execute $program -Argument mouse) -Trigger $atLogOn `
    -Principal (New-ScheduledTaskPrincipal -UserId $user -LogonType Interactive -RunLevel Highest) `
    -Settings (New-ScheduledTaskSettingsSet -ExecutionTimeLimit 0 -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -MultipleInstances Parallel) | Out-Null
Start-ScheduledTask $task
Start-ScheduledTask $mouse
