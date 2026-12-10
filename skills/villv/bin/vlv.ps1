#Requires -Version 5.1

$ErrorActionPreference = 'Stop'
$requiredRange = '>=0.1.0, <0.2.0'
$workingDirectory = (Get-Location -PSProvider FileSystem).ProviderPath

function Stop-Launcher([string]$Reason) {
    [Console]::Error.WriteLine("vlv launcher: No valid vlv ($requiredRange) found: $Reason.")
    [Console]::Error.WriteLine('Build or install locally with cargo install --path . or cargo build --release.')
    [Console]::Error.WriteLine('Or set VLV_BIN to your local binary, for example $env:VLV_BIN = "C:\path\to\vlv.exe".')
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
    $info.EnvironmentVariables['VLV_LAUNCHER'] = $launcherPath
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

$launcherPath = Resolve-PhysicalPath (Get-Item -LiteralPath $PSCommandPath -Force)

if ($env:VLV_BIN) {
    $bin = Find-CompatibleBinary $env:VLV_BIN
    if (!$bin) {
        [Console]::Error.WriteLine("vlv launcher: VLV_BIN ($env:VLV_BIN) must point to a regular executable distinct from the launcher and pass the --version check ($requiredRange).")
        exit 1
    }
    Invoke-Vlv $bin $args
}

if ($env:Path) {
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
}

$repoRoot = [IO.Path]::GetDirectoryName($launcherPath)
for ($i = 0; $i -lt 3; $i++) {
    if (!$repoRoot) {
        break
    }
    $repoRoot = [IO.Path]::GetDirectoryName($repoRoot)
}
if ($repoRoot) {
    foreach ($profile in 'release', 'debug') {
        $candidate = Join-Path (Join-Path (Join-Path $repoRoot 'target') $profile) 'vlv.exe'
        $bin = Find-CompatibleBinary $candidate
        if ($bin) {
            Invoke-Vlv $bin $args
        }
    }
}

$cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } elseif ($HOME) { Join-Path $HOME '.cargo' } else { $null }
if ($cargoHome) {
    $bin = Find-CompatibleBinary (Join-Path (Join-Path $cargoHome 'bin') 'vlv.exe')
    if ($bin) {
        Invoke-Vlv $bin $args
    }
}

Stop-Launcher 'not found in VLV_BIN, Path, target\{release,debug}, or CARGO_HOME\bin'
