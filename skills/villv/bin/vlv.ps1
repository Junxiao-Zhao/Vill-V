#Requires -Version 5.1

$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$releaseVersion = '0.1.0'
$requiredRange = '>=0.1.0, <0.2.0'
$workingDirectory = (Get-Location -PSProvider FileSystem).ProviderPath

function Stop-Launcher([string]$Reason) {
    [Console]::Error.WriteLine("vlv launcher: No valid vlv ($requiredRange) found: $Reason.")
    [Console]::Error.WriteLine('Build from source with cargo install --path . or cargo build --release.')
    [Console]::Error.WriteLine('Set VLV_BIN to your local binary, for example $env:VLV_BIN = "C:\path\to\vlv.exe".')
    [Console]::Error.WriteLine('Set VLV_RELEASE_BASE_URL or VLV_REPO=<owner>/villv to enable precompiled releases.')
    exit 1
}

function Resolve-PhysicalPath([IO.FileSystemInfo]$Item) {
    $parent = [IO.Path]::GetDirectoryName($Item.FullName)
    if (!$parent) {
        return $Item.FullName
    }

    if ($Item.LinkType -in 'SymbolicLink', 'Junction') {
        $target = @($Item.Target)[0]
        return Resolve-PhysicalPath (Get-Item -LiteralPath ([IO.Path]::Combine($parent, $target)) -Force)
    }

    $physicalParent = Resolve-PhysicalPath (Get-Item -LiteralPath $parent -Force)
    return [IO.Path]::Combine($physicalParent, $Item.Name)
}

function Format-WindowsArg([string]$Argument) {
    # CRT parsing requires doubling backslashes before an escaped or closing quote.
    $escaped = $Argument -replace '(\\*)"', '$1$1\"' -replace '(\\+)\z', '$1$1'
    return '"' + $escaped + '"'
}

function New-ProcessStartInfo([string]$FilePath, [string[]]$Arguments) {
    $info = [System.Diagnostics.ProcessStartInfo]::new()
    $info.FileName = $FilePath
    $info.WorkingDirectory = $workingDirectory
    $info.UseShellExecute = $false

    if ($info.PSObject.Properties['ArgumentList']) {
        foreach ($argument in $Arguments) {
            $info.ArgumentList.Add($argument)
        }
    }
    else {
        $escaped = foreach ($argument in $Arguments) {
            Format-WindowsArg $argument
        }
        $info.Arguments = $escaped -join ' '
    }
    return $info
}

function Find-CompatibleBinary([string]$Path) {
    try {
        $file = Get-Item -LiteralPath $Path -Force
        if ($file -isnot [IO.FileInfo] -or ![IO.File]::Exists($file.FullName) -or
            (Resolve-PhysicalPath $file) -eq $launcherPath) {
            return
        }
    }
    catch [System.ArgumentException],
          [System.Management.Automation.ItemNotFoundException],
          [System.Management.Automation.DriveNotFoundException],
          [System.Management.Automation.ProviderNotFoundException],
          [System.UnauthorizedAccessException] {
        return
    }

    $info = New-ProcessStartInfo $file.FullName @('--version')
    $info.RedirectStandardInput = $true
    $info.RedirectStandardOutput = $true
    $info.RedirectStandardError = $true
    $info.StandardOutputEncoding = [System.Text.UTF8Encoding]::new($false)
    try {
        $probe = [System.Diagnostics.Process]::Start($info)
    }
    catch [System.ComponentModel.Win32Exception] {
        return
    }
    try {
        $probe.StandardInput.Close()
        $stderrDrain = $probe.StandardError.BaseStream.CopyToAsync([IO.Stream]::Null)
        $version = $probe.StandardOutput.ReadToEnd()
        $probe.WaitForExit()
        [void]$stderrDrain.GetAwaiter().GetResult()
        if ($probe.ExitCode -ne 0) {
            return
        }
    }
    finally {
        $probe.Dispose()
    }

    $identifier = '[0-9A-Za-z-]+'
    $semver = [regex]::Match($version, "\A\s*(?:(?:vlv|villv)[^\S\r\n]+)?0\.1\.(?<patch>0|[1-9][0-9]*)(?:-(?<pre>$identifier(?:\.$identifier)*))?(?:\+$identifier(?:\.$identifier)*)?\s*\z")
    $prerelease = $semver.Groups['pre'].Value
    if ($semver.Success -and
        !($semver.Groups['patch'].Value -eq '0' -and $prerelease) -and
        $prerelease -notmatch '(^|\.)0[0-9]+(\.|$)') {
        return $file.FullName
    }
}

function Invoke-Vlv([string]$FilePath, [string[]]$Arguments) {
    $info = New-ProcessStartInfo $FilePath $Arguments
    $info.RedirectStandardOutput = $true
    $info.RedirectStandardError = $true
    $info.StandardOutputEncoding = [System.Text.UTF8Encoding]::new($false)
    $process = [System.Diagnostics.Process]::Start($info)
    try {
        # Drain stderr concurrently so a full pipe cannot block stdout.
        $stderrDrain = $process.StandardError.BaseStream.CopyToAsync([Console]::OpenStandardError())
        while ($null -ne ($line = $process.StandardOutput.ReadLine())) {
            $line
        }
        $process.WaitForExit()
        [void]$stderrDrain.GetAwaiter().GetResult()
        $exitCode = $process.ExitCode
    }
    finally {
        $process.Dispose()
    }
    exit $exitCode
}

function Install-Release([string]$BaseUrl, [string]$CacheDir, [string]$Destination, [string]$Asset) {
    $tempDir = [IO.Path]::Combine($CacheDir, '.download.' + [guid]::NewGuid().ToString('N'))
    [void][IO.Directory]::CreateDirectory($tempDir)
    try {
        $requestOptions = @{ TimeoutSec = 120 }
        if ($PSVersionTable.PSVersion.Major -eq 5) {
            $requestOptions.UseBasicParsing = $true
        }
        foreach ($name in $Asset, "$Asset.sha256") {
            try {
                Invoke-WebRequest @requestOptions -Uri "$BaseUrl/$name" -OutFile ([IO.Path]::Combine($tempDir, $name)) | Out-Null
            }
            catch {
                throw "download failed for $BaseUrl/$name ($($_.Exception.Message))"
            }
        }

        $downloaded = [IO.Path]::Combine($tempDir, $Asset)
        $checksum = Get-Content -LiteralPath "$downloaded.sha256" -Raw
        $expected = [regex]::Match([string]$checksum, '\A\s*([0-9a-fA-F]{64})(?:\s|\z)')
        if (!$expected.Success) {
            throw 'invalid SHA256 checksum'
        }
        $actual = (Get-FileHash -LiteralPath $downloaded -Algorithm SHA256).Hash
        if ($actual -ne $expected.Groups[1].Value) {
            throw 'SHA256 checksum mismatch'
        }
        if (!(Find-CompatibleBinary $downloaded)) {
            throw "downloaded vlv failed the executable and --version check (required $requiredRange)"
        }

        # Replace an existing file atomically on both .NET Framework and newer .NET.
        if ([IO.File]::Exists($Destination)) {
            [IO.File]::Replace($downloaded, $Destination, [NullString]::Value)
        }
        else {
            [IO.File]::Move($downloaded, $Destination)
        }
    }
    finally {
        Remove-Item -LiteralPath $tempDir -Recurse -Force
    }
}

$launcherPath = Resolve-PhysicalPath (Get-Item -LiteralPath $PSCommandPath -Force)

if ($env:VLV_BIN) {
    $bin = Find-CompatibleBinary $env:VLV_BIN
    if (!$bin) {
        [Console]::Error.WriteLine("vlv launcher: VLV_BIN ($env:VLV_BIN) must point to a regular executable distinct from the launcher and pass the --version check ($requiredRange).")
        exit 1
    }
    Invoke-Vlv $bin $args
}

foreach ($entry in $env:Path -split ';') {
    $directory = $entry.Trim('"')
    if (!$directory) {
        $directory = '.'
    }
    try {
        $candidate = [IO.Path]::Combine($directory, 'vlv.exe')
    }
    catch [System.ArgumentException] {
        continue
    }
    $bin = Find-CompatibleBinary $candidate
    if ($bin) {
        Invoke-Vlv $bin $args
    }
}

$architecture = $env:PROCESSOR_ARCHITEW6432
if (!$architecture) {
    $architecture = $env:PROCESSOR_ARCHITECTURE
}
if ($architecture -notin 'AMD64', 'X64') {
    Stop-Launcher "unsupported Windows architecture ($architecture)"
}
$target = 'x86_64-pc-windows-msvc'

$cacheRoot = $env:LOCALAPPDATA
if (!$cacheRoot) {
    $cacheRoot = [Environment]::GetFolderPath('LocalApplicationData')
}
$cacheDir = Join-Path $cacheRoot "villv\bin\v$releaseVersion\$target"
$destination = Join-Path $cacheDir 'vlv.exe'
$bin = Find-CompatibleBinary $destination
if ($bin) {
    Invoke-Vlv $bin $args
}

if ($env:VLV_RELEASE_BASE_URL) {
    $baseUrl = $env:VLV_RELEASE_BASE_URL.TrimEnd('/')
}
elseif ($env:VLV_REPO) {
    $baseUrl = "https://github.com/$env:VLV_REPO/releases/download/v$releaseVersion"
}
else {
    Stop-Launcher 'no release URL configured'
}

try {
    Install-Release $baseUrl $cacheDir $destination "vlv-v$releaseVersion-$target.exe"
}
catch {
    Stop-Launcher $_.Exception.Message
}
Invoke-Vlv $destination $args
