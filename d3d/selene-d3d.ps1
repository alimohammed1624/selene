# SPDX-License-Identifier: MIT
# Make a 64-bit game draw through Selene: put DXVK, vkd3d-proton and the Vulkan
# loader beside its program file, where Windows looks first. Nothing else on the
# system changes, and -Remove puts the folder back as it was.
#
#   selene-d3d.ps1 'D:\Games\Some Game'            find the game's program and install
#   selene-d3d.ps1 'D:\Games\Some Game\game.exe'   install beside this program
#   selene-d3d.ps1 -Remove PATH                    undo
#   selene-d3d.ps1 -Status PATH                    show what is there
#
# Run it again after a game update that brings its own copies of these files.
param([Parameter(Mandatory, Position = 0)][string]$Path, [switch]$Remove, [switch]$Status,
      [string]$Source)
$ErrorActionPreference = 'Stop'
# Not as a default above: Windows PowerShell does not know the script's folder there.
if (-not $Source) { $Source = Join-Path $PSScriptRoot 'x64' }
$names = 'd3d8.dll', 'd3d9.dll', 'd3d10core.dll', 'd3d11.dll', 'dxgi.dll', 'd3d12.dll', 'd3d12core.dll', 'vulkan-1.dll'
$record = 'selene-d3d.json'; $suffix = '.before-selene'

# 0x8664 for a 64-bit program, 0 if it is not a program.
function Get-Machine([string]$File) {
    $stream = [IO.File]::Open($File, 'Open', 'Read', 'ReadWrite'); $reader = [IO.BinaryReader]::new($stream)
    try {
        if ($stream.Length -lt 64 -or $reader.ReadUInt16() -ne 0x5a4d) { return 0 }
        $stream.Position = 0x3c; $at = $reader.ReadUInt32()
        if ($at + 6 -gt $stream.Length) { return 0 }
        $stream.Position = $at; if ($reader.ReadUInt32() -ne 0x4550) { return 0 }
        $reader.ReadUInt16()
    } finally { $reader.Dispose() }
}
# Launchers in a game's top folder start the real program elsewhere.
function Find-Programs([string]$Folder) {
    $all = @(Get-ChildItem -LiteralPath $Folder -Recurse -File -Filter *.exe -ErrorAction SilentlyContinue)
    $found = @($all | Where-Object { $_.Name -match '-(Win64|WinGDK)-(Shipping|Test)\.exe$' })                       # Unreal Engine
    if (-not $found) { $found = @($all | Where-Object { (Test-Path -LiteralPath (Join-Path $_.DirectoryName 'UnityPlayer.dll')) -and $_.Name -notmatch 'CrashHandler' }) }
    if (-not $found) { $found = @($all | Where-Object { $_.Name -notmatch 'crash|unins|setup|redist|install|launcher|report' }) }
    $found
}
function Get-Hash([string]$File) { (Get-FileHash -LiteralPath $File -Algorithm SHA256).Hash }
# Whether this file is one that Selene put there, or a broken rest of it: a power cut can leave one.
function Test-Ours([string]$File, $Entry) {
    if ((@($Entry.sha256) + @($Entry.earlier)) -contains (Get-Hash $File)) { return $true }
    $Entry.original -and (Test-Path -LiteralPath ($File + $suffix)) -and -not (Get-Machine $File)
}

$item = Get-Item -LiteralPath $Path
if ($item.PSIsContainer -and (Test-Path -LiteralPath (Join-Path $item.FullName $record))) { $folders = @($item.FullName) }
elseif ($item.PSIsContainer) {
    $programs = @(Find-Programs $item.FullName)
    $folders = @($programs | ForEach-Object DirectoryName | Select-Object -Unique)
    if (-not $folders) { throw "No program found in $Path" }
    if ($folders.Count -gt 1) { throw "Several programs found. Name the one that draws the game:`n  " + (($programs | ForEach-Object FullName) -join "`n  ") }
} else { $programs = @($item); $folders = @($item.DirectoryName) }
$folder = $folders[0]; $list = Join-Path $folder $record
if (($folder + '\').StartsWith($env:SystemRoot + '\', 'OrdinalIgnoreCase')) { throw "$folder belongs to Windows" }
$installed = if (Test-Path -LiteralPath $list) { Get-Content -LiteralPath $list -Raw | ConvertFrom-Json } else { $null }

if ($Status) {
    if (-not $installed) { "Not installed in $folder"; exit 1 }
    foreach ($file in $installed.files) {
        $at = Join-Path $folder $file.name
        $state = if (-not (Test-Path -LiteralPath $at)) { 'missing' } elseif ((Get-Hash $at) -ne $file.sha256) { 'replaced by something else' } else { 'in place' }
        '{0,-14} {1}{2}' -f $file.name, $state, $(if ($file.original) { ', the original is kept' })
    }
    exit 0
}
if ($Remove) {
    if (-not $installed) { "Not installed in $folder"; exit 0 }
    foreach ($file in $installed.files) {
        if ($names -notcontains $file.name) { throw "$list names an unexpected file: $($file.name)" }
        $at = Join-Path $folder $file.name; $kept = $at + $suffix
        # A game update may have replaced ours since. Its file is the newer original.
        if ((Test-Path -LiteralPath $at) -and (Test-Ours $at $file)) { Remove-Item -LiteralPath $at -Force }
        if ($file.original -and (Test-Path -LiteralPath $kept)) {
            if (Test-Path -LiteralPath $at) { Remove-Item -LiteralPath $kept -Force } else { Move-Item -LiteralPath $kept $at }
        }
    }
    Remove-Item -LiteralPath $list -Force
    "Removed from $folder"; exit 0
}

if ($programs) {
    foreach ($program in $programs) {
        switch (Get-Machine $program.FullName) { 0x8664 {} 0x14c { throw "$($program.Name) is a 32-bit program, which Selene cannot run yet" } default { throw "$($program.Name) is not an x64 program" } }
    }
}
foreach ($name in $names) { if (-not (Test-Path -LiteralPath (Join-Path $Source $name))) { throw "$name is missing from $Source" } }
$before = @{}; if ($installed) { foreach ($file in $installed.files) { $before[$file.name] = $file } }
$files = foreach ($name in $names) {
    $from = Join-Path $Source $name; $to = Join-Path $folder $name; $old = $before[$name]; $sha256 = Get-Hash $from
    $theirs = (Test-Path -LiteralPath $to) -and -not ($old -and (Test-Ours $to $old))
    [pscustomobject]@{ name = $name; from = $from; to = $to; new = $to + '.selene-new'; theirs = $theirs; sha256 = $sha256
        # Until every file is replaced, the ones from last time are ours as well.
        earlier = [string[]]@(@($old.sha256) + @($old.earlier) | Where-Object { $_ -and $_ -ne $sha256 } | Select-Object -Unique)
        original = $theirs -or [bool]$old.original -or (Test-Path -LiteralPath ($to + $suffix)) }
}
# The program's own files must survive a full drive, a file in use or a power cut at any point. So
# make the copies first, then write the record, which tells how to undo it, and only then swap.
try {
    foreach ($file in $files) { Copy-Item -LiteralPath $file.from $file.new -Force }
    @{ version = 1; files = @($files | Select-Object name, sha256, earlier, original) } | ConvertTo-Json -Depth 4 | Set-Content -LiteralPath "$list.new" -Encoding UTF8
    if (@((Get-Content -LiteralPath "$list.new" -Raw | ConvertFrom-Json).files).Count -ne $names.Count) { throw "The drive with $folder is full" }
    Move-Item -LiteralPath "$list.new" $list -Force
    foreach ($file in $files) {
        if ($file.theirs) { Move-Item -LiteralPath $file.to ($file.to + $suffix) -Force }
        Move-Item -LiteralPath $file.new $file.to -Force
    }
} finally {
    foreach ($left in @($files | ForEach-Object new) + "$list.new") { if (Test-Path -LiteralPath $left) { Remove-Item -LiteralPath $left -Force } }
}
"Installed in $folder"
