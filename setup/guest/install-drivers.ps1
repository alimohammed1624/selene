# Installs a driver bundle in the VM: signs and installs Selene's display driver
# and the one that gives unused memory back to Linux, then runs install.ps1 of
# every other component. Exit code 3010 asks for a restart.
# Usage: install-drivers.ps1 [-Bundle DIRECTORY] [-Memory GB] [-Key FILE -Password FILE]
# -Memory is what the VM has after the restart, if that is not what it has now.
# -Key is the VM's own certificate with its private key, and -Password holds what opens it. Both files
# are deleted. Without them, the VM has to be in test mode.
param([string]$Bundle = $PSScriptRoot, [int]$Memory, [string]$Key, [string]$Password)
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

# The VM's own certificate signs this build, because Windows trusts only that one. A VM in test
# mode takes any, so it gets a new one. Either way, the private key is then destroyed here, so
# nothing else can be signed with it. Everything used here ships with Windows.
$subject = if ($Key) { 'CN=Selene VM Driver Signer' } else { 'CN=Selene local driver signing' }
$packages = @{ selene = 'driver' }
if (Test-Path (Join-Path $Bundle 'memory')) { $packages.selene_memory = 'memory' }    # older bundles have none
$work = Join-Path $env:TEMP "selene-drivers-$PID"
Remove-Item $work -Recurse -Force -ErrorAction SilentlyContinue
New-Item -ItemType Directory $work | Out-Null
if ($Key) {
    try { $cert = Import-PfxCertificate $Key -CertStoreLocation Cert:\LocalMachine\My -Password (Get-Content $Password | ConvertTo-SecureString -AsPlainText -Force) }
    finally { Remove-Item $Key, $Password }
} else {
    $cert = New-SelfSignedCertificate -Type CodeSigningCert -Subject $subject -CertStoreLocation Cert:\LocalMachine\My `
        -KeyExportPolicy NonExportable -NotAfter (Get-Date).AddYears(10)
}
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
    foreach ($name in $packages.Keys) {
        $package = "$work\$name"
        Copy-Item (Join-Path $Bundle $packages[$name]) $package -Recurse
        Sign "$package\$name.sys"
        New-FileCatalog -Path $package -CatalogFilePath "$work\$name.cat" -CatalogVersion 2.0 | Out-Null
        Move-Item "$work\$name.cat" $package
        Sign "$package\$name.cat"
    }
} finally {
    Remove-Item "Cert:\LocalMachine\My\$($cert.Thumbprint)" -DeleteKey
}

# Windows keeps an old build with the same version, so remove ours first.
foreach ($name in $packages.Keys) {
    $published = $null
    foreach ($line in (pnputil /enum-drivers)) {
        if ($line -match '(oem\d+\.inf)') { $published = $Matches[1] }
        elseif ($line -match "\s$name\.inf\s*$" -and $published) { Run pnputil /delete-driver $published /uninstall /force | Out-Null; $published = $null }
    }
    Run pnputil /add-driver "$work\$name\$name.inf" /install | Out-Null
}
Remove-Item $work -Recurse -Force
Get-ChildItem Cert:\LocalMachine\Root, Cert:\LocalMachine\TrustedPublisher |
    Where-Object { $_.Subject -eq $subject -and $_.Thumbprint -ne $cert.Thumbprint } | Remove-Item

# Windows counts memory that was given back as promised to a program, and promises
# no more than its memory and page file together. So make the page file as large as
# the memory, or as a quarter of the space for it on C:. It takes no space on the host
# until Windows writes to it. No program may get less than before: if that would be
# smaller than Windows' own file, nothing changes, and it can grow as far as that one,
# to three times the memory or an eighth of C:. A size that somebody else chose stays.
if ($packages.selene_memory) {
    $computer = Get-CimInstance Win32_ComputerSystem
    $file = Get-CimInstance Win32_PageFileSetting | Select-Object -First 1
    $key = 'HKLM:\SOFTWARE\Selene'
    $ours = (Get-ItemProperty $key -ErrorAction SilentlyContinue).PageFileMB
    $disk = Get-CimInstance Win32_LogicalDisk -Filter "DeviceID = '$env:SystemDrive'"
    $now = (Get-CimInstance Win32_PageFileUsage | Measure-Object AllocatedBaseSize -Sum).Sum
    $wanted = if ($Memory) { $Memory * 1024 } else { [math]::Ceiling($computer.TotalPhysicalMemory / 1MB) }
    $size = [uint32][math]::Min($wanted, ($disk.FreeSpace / 1MB + $now) / 4)
    $most = [uint32][math]::Max(2 * $size, [math]::Min([math]::Max(3 * $wanted, 4096), $disk.Size / 1MB / 8))
    if (($computer.AutomaticManagedPagefile -and $size -ge [math]::Min($now, $wanted)) -or
        ($file -and $ours -and $file.InitialSize -eq $ours -and $size -gt $ours)) {
        Set-CimInstance -InputObject $computer -Property @{ AutomaticManagedPagefile = $false }
        $file = Get-CimInstance Win32_PageFileSetting | Select-Object -First 1
        if (-not $file) { $file = New-CimInstance Win32_PageFileSetting -Property @{ Name = "$env:SystemDrive\pagefile.sys" } }
        Set-CimInstance -InputObject $file -Property @{ InitialSize = $size; MaximumSize = $most }
        if (-not (Test-Path $key)) { New-Item $key | Out-Null }
        Set-ItemProperty $key PageFileMB $size
        $restart = $true
    }
}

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
