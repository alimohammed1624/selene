@echo off
rem Runs in Windows PE, the small Windows on the ISO: puts Windows and, if it needs one, an update on
rem the disk, and this VM's policy beside the boot files. Windows only trusts the policy's key if it
rem is there before Windows starts for the first time, and only from build 26100.8328 on.
rem Windows PE has no serial port, so progress goes to selene.log on a small USB disk, which
rem setup/selene reads. It ends with "selene: done", or "selene: FAILED: " and what went wrong. What
rem the programs say goes beside it, into a file for each step, so that no step writes over the
rem percentages of another.
set HERE=%~dp0
set TRIES=0
:look
for %%d in (C D E F G H I J K) do (
  if exist %%d:\sources\install.wim set IMAGE=%%d:\sources\install.wim
  if exist %%d:\sources\install.esd set IMAGE=%%d:\sources\install.esd
  if exist %%d:\update.msu set UPDATE=%%d:\update.msu
  if exist %%d:\selene.log set DRIVE=%%d:
)
set /a TRIES+=1
if not defined DRIVE if %TRIES% lss 30 ping -n 2 127.0.0.1 >nul & goto :look
if not defined DRIVE set DRIVE=X:
set LOG=%DRIVE%\selene.log
set OUTPUT=%DRIVE%\copying.txt

for %%n in (4 3 2 1 0) do (
  (echo select disk %%n& echo detail disk)>X:\look.txt
  diskpart /s X:\look.txt | find "NVMe" >nul && set DISK=%%n
)
if not defined DISK set WHAT=Windows doesn't see its disk.& goto :fail
set WHAT=The disk could not be prepared.
(echo select disk %DISK%& type "%HERE%disk.txt")>X:\disk.txt
diskpart /s X:\disk.txt >%OUTPUT% || goto :fail

call :say Copying Windows to the disk
set WHAT=Windows could not be copied to the disk. The ISO may be damaged.
dism /English /Apply-Image /ImageFile:%IMAGE% /Index:@INDEX@ /ApplyDir:W:\ >%OUTPUT% || goto :fail

if not defined UPDATE goto :boot
set OUTPUT=%DRIVE%\update.txt
call :say Adding the update to Windows
set WHAT=The update could not be added to Windows.
md W:\selene-scratch
dism /English /Image:W:\ /Add-Package /PackagePath:%UPDATE% /ScratchDir:W:\selene-scratch >%OUTPUT% || goto :fail
rd /s /q W:\selene-scratch

:boot
set OUTPUT=%DRIVE%\boot.txt
call :say Preparing the first start
set WHAT=The boot files could not be written.
bcdboot W:\Windows /s S: /f UEFI >%OUTPUT% || goto :fail
set WHAT=Selene's files could not be copied.
set POLICIES=S:\EFI\Microsoft\Boot\CiPolicies\Active
md %POLICIES%
copy /y "%HERE%policy.cip" "%POLICIES%\@POLICY@.cip" >%OUTPUT% || goto :fail
attrib -r "%POLICIES%\@POLICY@.cip"
md W:\Windows\Panther 2>nul
copy /y "%HERE%unattend.xml" W:\Windows\Panther\unattend.xml >%OUTPUT% || goto :fail
md W:\selene-setup
copy /y "%HERE%first-logon.ps1" W:\selene-setup\ >%OUTPUT% || goto :fail
copy /y "%HERE%id.pub" W:\selene-setup\ >%OUTPUT% || goto :fail
rem Memory integrity, before Windows can turn it on by itself: Selene's drivers don't work with it.
reg load HKLM\selene W:\Windows\System32\config\SYSTEM >%OUTPUT% || goto :fail
reg add HKLM\selene\ControlSet001\Control\DeviceGuard\Scenarios\HypervisorEnforcedCodeIntegrity /v Enabled /t REG_DWORD /d 0 /f >%OUTPUT% || goto :fail
reg unload HKLM\selene >nul
call :say done
wpeutil shutdown
ping -n 600 127.0.0.1 >nul
exit /b 0

:fail
call :say FAILED: %WHAT%
rem The host turns the VM off. Without this, Windows Setup would go on by itself.
ping -n 100000 127.0.0.1 >nul
exit /b 1
:say
echo selene: %*>>%LOG%
exit /b 0
