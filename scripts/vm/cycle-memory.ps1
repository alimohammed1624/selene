# Disable and enable the memory driver five times, the first time while a program
# uses memory as fast as it can. No crash, and no page may change.
$ErrorActionPreference = 'Stop'
$id = (Get-PnpDevice -PresentOnly | Where-Object InstanceId -like 'PCI\VEN_1AF4&DEV_1045*').InstanceId
$gigabytes = [math]::Floor((Get-CimInstance Win32_ComputerSystem).TotalPhysicalMemory / 1GB * 0.6)
$busy = Start-Process C:\selene\memory.exe -ArgumentList $gigabytes, 4, 0, 40 -RedirectStandardOutput C:\selene\busy.log -PassThru -WindowStyle Hidden
$null = $busy.Handle    # or its exit code is lost
for ($i = 1; $i -le 5; ++$i) {
    Disable-PnpDevice -InstanceId $id -Confirm:$false
    $off = (Get-PnpDeviceProperty -InstanceId $id -KeyName DEVPKEY_Device_ProblemCode).Data
    Enable-PnpDevice -InstanceId $id -Confirm:$false
    $on = (Get-PnpDeviceProperty -InstanceId $id -KeyName DEVPKEY_Device_ProblemCode).Data
    "Cycle ${i}: problem $off, then $on"
    if ($off -ne 22 -or $on -ne 0) { exit 1 }
    if ($i -gt 1) { Start-Sleep 3 }     # so that it holds something the next time
}
if (-not $busy.WaitForExit(120000)) { throw 'the program did not end' }
$result = Get-Content C:\selene\busy.log | Select-Object -Last 1
"The program that used memory meanwhile: $result"
if ($busy.ExitCode -or $result -ne 'PASS') { exit 1 }
