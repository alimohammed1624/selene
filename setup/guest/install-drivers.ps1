# Installs a driver bundle in the VM: signs and installs Selene's display driver,
# then runs install.ps1 of every other component. Exit code 3010 asks for a restart.
# Usage: install-drivers.ps1 [-Bundle DIRECTORY]
param([string]$Bundle = $PSScriptRoot)
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$home_ = Join-Path $env:ProgramFiles 'Selene'
$restart = $false
function Run {
    $exe, $rest = $args
    $text = (& $exe @rest 2>&1 | Out-String).Trim()
    if ($LASTEXITCODE -eq 3010) { $script:restart = $true }
    elseif ($LASTEXITCODE -notin 0, 259) { throw "$exe failed ($LASTEXITCODE): $text" }
    $text
}

# A new certificate signs this build and its private key is then destroyed, so
# nothing else can be signed with it. Everything used here ships with Windows.
$subject = 'CN=Selene local driver signing'
$package = Join-Path $env:TEMP "selene-driver-$PID"
Remove-Item $package -Recurse -Force -ErrorAction SilentlyContinue
Copy-Item (Join-Path $Bundle 'driver') $package -Recurse
$cert = New-SelfSignedCertificate -Type CodeSigningCert -Subject $subject -CertStoreLocation Cert:\LocalMachine\My `
    -KeyExportPolicy NonExportable -NotAfter (Get-Date).AddYears(10)
try {
    foreach ($name in 'Root', 'TrustedPublisher') {
        $store = New-Object Security.Cryptography.X509Certificates.X509Store $name, 'LocalMachine'
        $store.Open('ReadWrite')
        $store.Add((New-Object Security.Cryptography.X509Certificates.X509Certificate2 (, $cert.RawData)))
        $store.Close()
    }
    function Sign([string]$file) {
        $result = Set-AuthenticodeSignature -FilePath $file -Certificate $cert -HashAlgorithm SHA256
        if ($result.Status -ne 'Valid') { throw "signing ${file}: $($result.StatusMessage)" }
    }
    Sign "$package\selene.sys"
    New-FileCatalog -Path $package -CatalogFilePath "$env:TEMP\selene-$PID.cat" -CatalogVersion 2.0 | Out-Null
    Move-Item "$env:TEMP\selene-$PID.cat" "$package\selene.cat" -Force
    Sign "$package\selene.cat"
} finally {
    Remove-Item "Cert:\LocalMachine\My\$($cert.Thumbprint)" -DeleteKey
}

# Windows keeps an old build with the same version, so remove ours first.
$published = $null
foreach ($line in (pnputil /enum-drivers)) {
    if ($line -match '(oem\d+\.inf)') { $published = $Matches[1] }
    elseif ($line -match '\sselene\.inf\s*$' -and $published) { Run pnputil /delete-driver $published /uninstall /force | Out-Null; $published = $null }
}
Run pnputil /add-driver "$package\selene.inf" /install | Out-Null
Remove-Item $package -Recurse -Force
Get-ChildItem Cert:\LocalMachine\Root, Cert:\LocalMachine\TrustedPublisher |
    Where-Object { $_.Subject -eq $subject -and $_.Thumbprint -ne $cert.Thumbprint } | Remove-Item

# The Vulkan loader, which graphics card installers normally add, and test programs.
New-Item -ItemType Directory -Force $home_ | Out-Null
Copy-Item (Join-Path $Bundle 'vulkan\*') $home_ -Force
Copy-Item (Join-Path $Bundle 'vulkan\vulkan-1.dll') "$env:WINDIR\System32\vulkan-1.dll" -Force
Copy-Item (Join-Path $Bundle 'manifest.json') $home_ -Force

# Draw the Remote Desktop session on the CPU. Windows would pick Selene, which has
# no Direct3D driver yet: the compositor then crashes and the screen stays black.
$policy = 'HKLM:\SOFTWARE\Policies\Microsoft\Windows NT\Terminal Services'
if (-not (Test-Path $policy)) { New-Item -Force $policy | Out-Null }
Set-ItemProperty $policy bEnumerateHWBeforeSW 0

# Components stay in the VM, because some are tools that are used later.
$components = Join-Path $home_ 'components'
Remove-Item $components -Recurse -Force -ErrorAction SilentlyContinue
if (Test-Path (Join-Path $Bundle 'components')) { Copy-Item (Join-Path $Bundle 'components') $components -Recurse }
foreach ($component in Get-ChildItem $components -Directory -ErrorAction SilentlyContinue) {
    $script = Join-Path $component.FullName 'install.ps1'
    if (-not (Test-Path $script)) { continue }
    & powershell.exe -NoProfile -ExecutionPolicy Bypass -File $script
    if ($LASTEXITCODE -eq 3010) { $restart = $true }
    elseif ($LASTEXITCODE) { throw "$($component.Name): install.ps1 failed ($LASTEXITCODE)" }
}

$device = Get-PnpDevice -PresentOnly | Where-Object InstanceId -like 'PCI\VEN_1AF4&DEV_1050*' | Select-Object -First 1
if (-not $device) { throw 'Windows does not see the virtual GPU' }
$problem = (Get-PnpDeviceProperty -InstanceId $device.InstanceId -KeyName DEVPKEY_Device_ProblemCode).Data
if ($problem -eq 14) { $restart = $true } elseif ($problem) { throw "Windows could not start $($device.FriendlyName): problem $problem" }
Write-Output "$($device.FriendlyName) is installed"
if ($restart) { exit 3010 }
exit 0
