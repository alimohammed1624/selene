# Runs once, at the first logon of a new VM: remote access, power and update
# settings. Progress goes to the serial port, where setup/selene on the host reads it.
param([string]$TimeZone)
Start-Transcript C:\selene-setup.log
$media = $PSScriptRoot
$port = New-Object IO.Ports.SerialPort COM1
try { $port.Open() } catch { Write-Output $_ }
function Say([string]$text) { Write-Output $text; if ($port.IsOpen) { $port.WriteLine("selene: $text") } }
function Set-Value([string]$key, [string]$name, $value) {
    if (-not (Test-Path $key)) { New-Item -Force $key | Out-Null }
    Set-ItemProperty $key $name $value
}

Say 'Changing power and update settings'
powercfg /hibernate off
powercfg /change standby-timeout-ac 0
powercfg /change monitor-timeout-ac 0
powercfg /setacvalueindex scheme_current sub_buttons pbuttonaction 3   # the power button shuts down
powercfg /setactive scheme_current
bcdedit /set '{current}' bootstatuspolicy ignoreallfailures            # no repair screen after a power cut
# Updates still install by themselves, but wait for the user to restart.
$update = 'HKLM:\SOFTWARE\Policies\Microsoft\Windows\WindowsUpdate\AU'
Set-Value $update NoAutoUpdate 0
Set-Value $update AUOptions 4
Set-Value $update ScheduledInstallDay 0
Set-Value $update ScheduledInstallTime 3
Set-Value $update NoAutoRebootWithLoggedOnUsers 1
# No full-screen "finish setting up your PC" page over a session.
Set-Value HKCU:\Software\Microsoft\Windows\CurrentVersion\UserProfileEngagement ScoobeSystemSettingEnabled 0

# Selene's drivers are refused, or programs get wrong results from the GPU, with memory integrity on.
# Windows turns it on by itself, but not where it was switched off.
Set-Value HKLM:\SYSTEM\CurrentControlSet\Control\DeviceGuard\Scenarios\HypervisorEnforcedCodeIntegrity Enabled 0

if ($TimeZone) {
    # The host has a name like Europe/Paris. Windows' own ICU library translates it.
    Add-Type -Namespace Selene -Name Icu -MemberDefinition '[DllImport("icu.dll", CharSet = CharSet.Unicode)] public static extern int ucal_getWindowsTimeZoneID(string id, int length, System.Text.StringBuilder result, int capacity, ref int status);'
    $zone = New-Object Text.StringBuilder 128; $status = 0
    if ([Selene.Icu]::ucal_getWindowsTimeZoneID($TimeZone, -1, $zone, 128, [ref]$status) -gt 0) { tzutil /s $zone.ToString() }
}

# The games disk, if there is one. The Windows disk already has partitions.
Get-Disk | Where-Object { $_.PartitionStyle -eq 'RAW' -and $_.SerialNumber -like '*selene1*' } | ForEach-Object {
    Say 'Preparing the games disk'
    $_ | Initialize-Disk -PartitionStyle GPT -PassThru | New-Partition -DriveLetter G -UseMaximumSize |
        Format-Volume -FileSystem NTFS -NewFileSystemLabel Games | Out-Null
}

Say 'Turning on Remote Desktop'
$terminal = 'HKLM:\SYSTEM\CurrentControlSet\Control\Terminal Server'
Set-Value "$terminal\WinStations\RDP-Tcp" UserAuthentication 1        # Network Level Authentication
Set-Value "$terminal\WinStations\RDP-Tcp" SecurityLayer 2             # TLS
Set-Value "$terminal\WinStations" DWMFRAMEINTERVAL 15                 # 60 frames a second instead of 30
Set-Value 'HKLM:\SOFTWARE\Policies\Microsoft\Windows NT\Terminal Services' AVC444ModePreferred 1
Set-Value $terminal fDenyTSConnections 0
Enable-NetFirewallRule -Name RemoteDesktop-UserMode-In-TCP, RemoteDesktop-UserMode-In-UDP

# Microsoft's own installer takes seconds. Windows' optional component is the same
# server, but installing it took 10 to 18 minutes, so it is only the fallback.
# Windows' name lookup can take some minutes to work after the first start.
for ($i = 0; $i -lt 60; $i++) {
    try { [Net.Dns]::GetHostAddresses('github.com') | Out-Null; break } catch { Write-Output $_ }
    if ($i -eq 5) { Say 'Waiting for the internet connection' }
    Clear-DnsClientCache; Start-Sleep 5
}
Say 'Downloading the SSH server from Microsoft'
$release = 'https://github.com/PowerShell/Win32-OpenSSH/releases/download/10.4.0.0p1-Preview/OpenSSH-Win64-v10.4.0.0.msi'
$sha256 = '788D8643464A01EB63640A2FD746F9ED23D106B5A901A35F88DC8CD40E446AC9'
$installer = Join-Path $env:TEMP 'openssh.msi'
$ProgressPreference = 'SilentlyContinue'
for ($i = 0; $i -lt 6 -and -not (Get-Service sshd -ErrorAction SilentlyContinue); $i++) {
    try {
        Invoke-WebRequest -UseBasicParsing -TimeoutSec 60 $release -OutFile $installer
        if ((Get-FileHash $installer).Hash -ne $sha256 -or (Get-AuthenticodeSignature $installer).Status -ne 'Valid') { throw 'the download is damaged' }
        Start-Process -Wait msiexec "/i `"$installer`" /qn /norestart"
    } catch { Write-Output $_; Start-Sleep 10 }
}
if (-not (Get-Service sshd -ErrorAction SilentlyContinue)) { Say 'Trying the SSH server from Windows Update, which can take 20 minutes' }
for ($i = 1; -not (Get-Service sshd -ErrorAction SilentlyContinue); $i++) {
    try { Add-WindowsCapability -Online -Name OpenSSH.Server~~~~0.0.1.0 -ErrorAction Stop }
    catch { Write-Output $_; if ($i -ge 20) { Say 'FAILED: Windows could not download its SSH server. Check the internet connection.'; exit 1 }; Start-Sleep 15 }
}
Stop-Service sshd -ErrorAction SilentlyContinue      # the host waits for it to come back after the restart
New-Item -ItemType Directory -Force C:\ProgramData\ssh | Out-Null
$keys = 'C:\ProgramData\ssh\administrators_authorized_keys'
Copy-Item (Join-Path $media 'id.pub') $keys -Force
(Get-Item $keys).IsReadOnly = $false
icacls $keys /inheritance:r /grant '*S-1-5-32-544:F' /grant '*S-1-5-18:F'
# Keys only: the password is for the desktop.
Set-Content C:\ProgramData\ssh\sshd_config @'
PubkeyAuthentication yes
PasswordAuthentication no
AuthorizedKeysFile .ssh/authorized_keys
Subsystem sftp sftp-server.exe
Match Group administrators
       AuthorizedKeysFile __PROGRAMDATA__/ssh/administrators_authorized_keys
'@
Set-Value HKLM:\SOFTWARE\OpenSSH DefaultShell "$env:WINDIR\System32\WindowsPowerShell\v1.0\powershell.exe"
Set-Service sshd -StartupType Automatic
New-NetFirewallRule -Name Selene-SSH -DisplayName 'SSH for Selene' -Direction Inbound -Protocol TCP -LocalPort 22 -Action Allow | Out-Null

Say 'Windows is set up, restarting'
Stop-Transcript
Remove-Item -Recurse -Force $media                    # this script and what it needed
Restart-Computer -Force
