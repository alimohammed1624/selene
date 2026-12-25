# Disable and enable the adapter five times, the first time with a compute
# program and vkcube running on it. Vulkan must work again after each cycle.
$ErrorActionPreference = 'Stop'
$id = (Get-PnpDevice -PresentOnly | Where-Object InstanceId -like 'PCI\VEN_1AF4&DEV_1050*').InstanceId
$busy = Start-Process C:\selene\vkfill.exe -ArgumentList '--loop' -RedirectStandardOutput C:\selene\busy.log -PassThru
& C:\selene\run-desktop.ps1 -Detach -Command 'C:\selene\vkcube.exe'
for ($n = 0; $n -lt 100 -and -not (Get-Process vkcube -ErrorAction SilentlyContinue); ++$n) { Start-Sleep -Milliseconds 100 }
Start-Sleep 1
if ($busy.HasExited) { throw 'the compute program ended early' }
for ($i = 1; $i -le 5; ++$i) {
    Disable-PnpDevice -InstanceId $id -Confirm:$false
    if ($i -eq 1) {
        # It crashes, and Windows can take a while over its report.
        if (-not $busy.WaitForExit(90000)) { throw 'the compute program did not notice' }
        "With the device gone, the compute program said: $(Get-Content C:\selene\busy.log | Select-Object -Last 1)"
        Stop-Process -Name vkcube -Force -ErrorAction SilentlyContinue
    }
    $off = (Get-PnpDeviceProperty -InstanceId $id -KeyName DEVPKEY_Device_ProblemCode).Data
    Enable-PnpDevice -InstanceId $id -Confirm:$false
    $on = (Get-PnpDeviceProperty -InstanceId $id -KeyName DEVPKEY_Device_ProblemCode).Data
    $result = C:\selene\vkfill.exe 10 | Select-Object -Last 1
    "Cycle ${i}: problem $off, then $on. $result"
    if ($off -ne 22 -or $on -ne 0 -or $result -notlike 'PASS*') { exit 1 }
}
