# Terminate Vulkan programs in the middle of their work: by turns the compute
# test and vkcube on the desktop.
$ErrorActionPreference = 'Stop'
for ($i = 1; $i -le 10; ++$i) {
    $log = "C:\selene\kill-$i.log"
    if ($i % 2) {
        $p = Start-Process C:\selene\vkfill.exe -ArgumentList '--loop' -RedirectStandardOutput $log -PassThru
        $ready = { Select-String -Quiet -Path $log -Pattern 'First run correct' }
    } else {
        & C:\selene\run-desktop.ps1 -Detach -Command 'C:\selene\vkcube.exe'
        for ($n = 0; $n -lt 200 -and -not ($p = Get-Process vkcube -ErrorAction SilentlyContinue); ++$n) { Start-Sleep -Milliseconds 50 }
        # Its CPU time says nothing, see the lessons on Direct3D in docs/design.md.
        $ready = { $p.Refresh(); $p.Modules.ModuleName -contains 'vulkan_virtio.dll' -and ((Get-Date) - $p.StartTime).TotalSeconds -gt 2 }
    }
    $deadline = (Get-Date).AddSeconds(60)
    while (-not (& $ready)) {
        if ($p.HasExited -or (Get-Date) -gt $deadline) { throw "$($p.Name) did not start: $(Get-Content $log -ErrorAction SilentlyContinue)" }
        Start-Sleep -Milliseconds 20
    }
    # A different moment each time.
    Start-Sleep -Milliseconds (Get-Random -Maximum 300)
    if ($p.HasExited) { throw "$($p.Name) ended by itself" }
    $name = $p.Name; $p.Kill()
    if (-not $p.WaitForExit(10000)) { throw "$name did not die" }
    "Killed $name ($i)"
    Start-Sleep -Milliseconds 300
}
