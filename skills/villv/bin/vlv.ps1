#Requires -Version 7.3

$ErrorActionPreference = 'Stop'
if ($env:VLV_LAUNCHER_PROBING -eq '1') { exit 1 }
$hasPipelineInput = $MyInvocation.ExpectingInput
$pipelineInput = if ($hasPipelineInput) { @($input) } else { @() }
$requiredRange = '>=0.1.0, <0.2.0'
$workingDirectory = (Get-Location -PSProvider FileSystem).ProviderPath

function Stop-Launcher([string]$Reason) {
    [Console]::Error.WriteLine("vlv launcher: No valid vlv ($requiredRange) found: $Reason.")
    [Console]::Error.WriteLine('Build or install locally with cargo install --path . or cargo build --release.')
    [Console]::Error.WriteLine('Or set VLV_BIN to your local binary, for example $env:VLV_BIN = "C:\path\to\vlv.exe".')
    exit 1
}

function Resolve-PhysicalPath([IO.FileSystemInfo]$Item, [int]$Depth = 0) {
    $parent = [IO.Path]::GetDirectoryName($Item.FullName)
    if (!$parent) {
        return $Item.FullName
    }

    if ($Item.LinkType -in 'SymbolicLink', 'Junction') {
        if ($Depth -ge 40) {
            throw [IO.IOException]::new("Too many symbolic link or junction hops while resolving '$($Item.FullName)'.")
        }
        $target = @($Item.Target)[0]
        if ([string]::IsNullOrEmpty($target)) {
            throw [IO.IOException]::new("Empty link target while resolving '$($Item.FullName)'.")
        }
        return Resolve-PhysicalPath (Get-Item -LiteralPath ([IO.Path]::Combine($parent, $target)) -Force) ($Depth + 1)
    }

    $physicalParent = Resolve-PhysicalPath (Get-Item -LiteralPath $parent -Force) $Depth
    return [IO.Path]::Combine($physicalParent, $Item.Name)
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
          [System.IO.IOException],
          [System.UnauthorizedAccessException] {
        return
    }

    $info = [System.Diagnostics.ProcessStartInfo]::new()
    $info.FileName = $file.FullName
    $info.WorkingDirectory = $workingDirectory
    $info.UseShellExecute = $false
    $info.ArgumentList.Add('--version')
    $info.EnvironmentVariables['VLV_LAUNCHER_PROBING'] = '1'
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

function Invoke-Vlv([string]$FilePath, [string[]]$Arguments, [bool]$HasPipelineInput, [object[]]$PipelineInput) {
    $PSNativeCommandArgumentPassing = 'Standard'
    $PSNativeCommandUseErrorActionPreference = $false
    if ($null -eq $Arguments) { $Arguments = @() }
    $prevLauncher = [Environment]::GetEnvironmentVariable('VLV_LAUNCHER', 'Process')
    try {
        $env:VLV_LAUNCHER = $launcherPath
        if ($HasPipelineInput) {
            $PipelineInput | & $FilePath @Arguments
        }
        else {
            & $FilePath @Arguments
        }
        $exitCode = $LASTEXITCODE
    }
    finally {
        if ($null -eq $prevLauncher) {
            Remove-Item Env:VLV_LAUNCHER -ErrorAction SilentlyContinue
        }
        else {
            $env:VLV_LAUNCHER = $prevLauncher
        }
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
    Invoke-Vlv $bin $args $hasPipelineInput $pipelineInput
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
            Invoke-Vlv $bin $args $hasPipelineInput $pipelineInput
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
            Invoke-Vlv $bin $args $hasPipelineInput $pipelineInput
        }
    }
}

$cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } elseif ($HOME) { Join-Path $HOME '.cargo' } else { $null }
if ($cargoHome) {
    $bin = Find-CompatibleBinary (Join-Path (Join-Path $cargoHome 'bin') 'vlv.exe')
    if ($bin) {
        Invoke-Vlv $bin $args $hasPipelineInput $pipelineInput
    }
}

Stop-Launcher 'not found in VLV_BIN, Path, target\{release,debug}, or CARGO_HOME\bin'
