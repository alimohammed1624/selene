# Runs once at first logon in the test VM: SSH access and test signing.
Start-Transcript C:\selene-setup.log
$media = $PSScriptRoot
powercfg /hibernate off
powercfg /change standby-timeout-ac 0
powercfg /change monitor-timeout-ac 0
for ($i = 0; $i -lt 20 -and -not (Get-Service sshd -ErrorAction SilentlyContinue); $i++) {
    try { Add-WindowsCapability -Online -Name OpenSSH.Server~~~~0.0.1.0 -ErrorAction Stop } catch { Write-Output $_; Start-Sleep 15 }
}
New-Item -ItemType Directory -Force C:\ProgramData\ssh | Out-Null
$keys = 'C:\ProgramData\ssh\administrators_authorized_keys'
Copy-Item (Join-Path $media 'id.pub') $keys -Force
(Get-Item $keys).IsReadOnly = $false
icacls $keys /inheritance:r /grant '*S-1-5-32-544:F' /grant '*S-1-5-18:F'
New-Item -Force HKLM:\SOFTWARE\OpenSSH | Out-Null
Set-ItemProperty HKLM:\SOFTWARE\OpenSSH DefaultShell "$env:WINDIR\System32\WindowsPowerShell\v1.0\powershell.exe"
Set-Service sshd -StartupType Automatic
Get-NetFirewallRule -Name *OpenSSH-Server* | Set-NetFirewallRule -Profile Any -Enabled True
bcdedit /set testsigning on
Stop-Transcript
Restart-Computer -Force
