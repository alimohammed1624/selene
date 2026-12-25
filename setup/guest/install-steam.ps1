# Installs Steam from Valve and opens it on the desktop, where it updates itself
# and then waits for the user to sign in.
$ErrorActionPreference = 'Stop'; $ProgressPreference = 'SilentlyContinue'
$steam = "${env:ProgramFiles(x86)}\Steam\steam.exe"
if (-not (Test-Path $steam)) {
    $setup = Join-Path $env:TEMP 'SteamSetup.exe'
    foreach ($server in 'akamai', 'cloudflare', 'akamai', 'cloudflare') {
        try { Invoke-WebRequest -UseBasicParsing -TimeoutSec 60 "https://cdn.$server.steamstatic.com/client/installer/SteamSetup.exe" -OutFile $setup; break }
        catch { Remove-Item $setup -ErrorAction SilentlyContinue; Start-Sleep 5 }
    }
    if (-not (Test-Path $setup)) { throw 'Valve''s download servers do not answer. Try again later' }
    $signature = Get-AuthenticodeSignature $setup
    if ($signature.Status -ne 'Valid' -or $signature.SignerCertificate.Subject -notmatch 'O=Valve') { throw 'the download is not signed by Valve' }
    Start-Process -Wait $setup /S
    Remove-Item $setup
    if (-not (Test-Path $steam)) { throw 'the installer did not finish' }
}
# Commands over SSH have no desktop. A task that runs as the signed-in user does.
$principal = New-ScheduledTaskPrincipal -UserId "$env:COMPUTERNAME\$env:USERNAME" -LogonType Interactive
Register-ScheduledTask 'Open Steam' -Force -Principal $principal -Action (New-ScheduledTaskAction -Execute $steam) `
    -Settings (New-ScheduledTaskSettingsSet -ExecutionTimeLimit 0 -AllowStartIfOnBatteries) | Out-Null
# Its browser process starts once the update is done. Steam writes a log while it
# downloads. If a download fails or stops, start it again.
$log = "${env:ProgramFiles(x86)}\Steam\logs\bootstrap_log.txt"
function Test-Steam { [bool](Get-Process steamwebhelper -ErrorAction SilentlyContinue) }
for ($try = 0; $try -lt 8 -and -not (Test-Steam); $try++) {
    if (-not (Get-Process steam -ErrorAction SilentlyContinue)) { Start-ScheduledTask 'Open Steam' }
    $moved = Get-Date; $last = ''
    while (-not (Test-Steam) -and (Get-Date) -lt $moved.AddMinutes(4)) {
        Start-Sleep 2
        $new = (Get-Content $log -Tail 3 -ErrorAction SilentlyContinue) -join "`n"
        if ($new -ne $last) { $last = $new; $moved = Get-Date }
        if ($new -match 'Error: ') { break }
    }
    if (-not (Test-Steam)) { Stop-Process -Name steam -Force -ErrorAction SilentlyContinue; Remove-Item $log -ErrorAction SilentlyContinue; Start-Sleep 3 }
}
Unregister-ScheduledTask 'Open Steam' -Confirm:$false
if (-not (Test-Steam)) { throw 'Steam could not update itself. Check the internet connection, then open Steam from the Windows desktop' }
