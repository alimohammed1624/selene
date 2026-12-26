# Test-sign and install a driver package in the test VM.
# Usage: install-driver.ps1 -Name selene_probe   (files in C:\selene)
param([Parameter(Mandatory)][string]$Name)
$ErrorActionPreference = 'Stop'
function Run { $exe, $rest = $args; $text = & $exe @rest 2>&1 | Out-String; if ($LASTEXITCODE -notin 0, 259, 3010) { throw "$exe failed ($LASTEXITCODE): $text" }; $text.Trim() }
$subject = 'CN=Selene Test Signing'
$cert = Get-ChildItem Cert:\LocalMachine\My | Where-Object Subject -eq $subject | Select-Object -First 1
if (-not $cert) {
    $cert = New-SelfSignedCertificate -Type CodeSigningCert -Subject $subject -CertStoreLocation Cert:\LocalMachine\My
}
Export-Certificate -Cert $cert -FilePath C:\selene\test.cer | Out-Null
foreach ($store in 'Root', 'TrustedPublisher') { Run certutil -f -addstore $store C:\selene\test.cer | Out-Null }
$pkg = "C:\selene\pkg\$Name"
Remove-Item $pkg -Recurse -Force -ErrorAction SilentlyContinue
New-Item -ItemType Directory $pkg | Out-Null
Copy-Item "C:\selene\$Name.inf" $pkg
$section = ''
foreach ($line in (Get-Content "C:\selene\$Name.inf")) {
    if ($line -match '^\[(.+)\]') { $section = $Matches[1] }
    elseif ($section -eq 'SourceDisksFiles' -and $line -match '^([^;=\s]+)\s*=') { Copy-Item "C:\selene\$($Matches[1])" $pkg }
}
Run C:\selene\signtool.exe sign /q /fd SHA256 /sm /s My /n 'Selene Test Signing' "$pkg\$Name.sys"
Run C:\selene\Inf2Cat.exe "/driver:$pkg" /os:10_VB_X64
Run C:\selene\signtool.exe sign /q /fd SHA256 /sm /s My /n 'Selene Test Signing' "$pkg\$Name.cat"
# Windows keeps an old build with the same version, so remove ours first.
$published = $null
foreach ($line in (pnputil /enum-drivers)) {
    if ($line -match '(oem\d+\.inf)') { $published = $Matches[1] }
    elseif ($line -match "\s$Name\.inf\s*$" -and $published) {
        # Windows can count the device as in use for a moment after removing it.
        for ($try = 1; ; ++$try) { try { Run pnputil /delete-driver $published /uninstall /force; break } catch { if ($try -eq 5) { throw }; Start-Sleep 2 } }
        $published = $null
    }
}
Run pnputil /add-driver "$pkg\$Name.inf" /install
$device = if ($Name -eq 'selene_memory') { '1045' } else { '1050' }
Get-PnpDevice -PresentOnly | Where-Object InstanceId -like "PCI\VEN_1AF4&DEV_$device*" | ForEach-Object {
    $problem = (Get-PnpDeviceProperty -InstanceId $_.InstanceId -KeyName DEVPKEY_Device_ProblemCode).Data
    $status = (Get-PnpDeviceProperty -InstanceId $_.InstanceId -KeyName DEVPKEY_Device_ProblemStatus).Data
    '{0}: {1}, problem {2}, status 0x{3:x8}' -f $_.FriendlyName, $_.Status, $problem, $status
}
