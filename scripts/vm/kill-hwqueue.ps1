# Wait for one completed batch, then terminate while the tool submits more.
$ErrorActionPreference = 'Stop'
for ($i = 1; $i -le 10; ++$i) {
    $log = 'C:\selene\hwqueue.log'
    $p = Start-Process C:\selene\hwqueue.exe -ArgumentList '--loop' -RedirectStandardOutput $log -PassThru
    try {
        $deadline = (Get-Date).AddSeconds(60)
        while (-not (Select-String -Quiet -Path $log -Pattern 'First batch complete')) {
            if ($p.HasExited -or (Get-Date) -gt $deadline) { throw "Client failed: $(Get-Content $log)" }
            Start-Sleep -Milliseconds 20
        }
        $p.Kill()
        if (-not $p.WaitForExit(5000)) { throw "Client failed to terminate" }
        "Killed client $i"
    } finally {
        if (-not $p.HasExited) { $p.Kill() }
        $p.Dispose()
    }
    Start-Sleep -Milliseconds 300
}
