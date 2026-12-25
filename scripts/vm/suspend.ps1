# Stop or continue every thread of a process. Usage: suspend.ps1 -Name vkcube [-Resume]
param([Parameter(Mandatory)][string]$Name, [switch]$Resume)
$ErrorActionPreference = 'Stop'
Add-Type -Namespace Selene -Name Nt -MemberDefinition '[DllImport("ntdll.dll")] public static extern int NtSuspendProcess(IntPtr p); [DllImport("ntdll.dll")] public static extern int NtResumeProcess(IntPtr p);'
$handle = (Get-Process $Name).Handle
$status = if ($Resume) { [Selene.Nt]::NtResumeProcess($handle) } else { [Selene.Nt]::NtSuspendProcess($handle) }
if ($status -ne 0) { throw "status $status" }
