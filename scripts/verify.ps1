[CmdletBinding()]
param(
    [ValidateSet('core', 'web', 'contract', 'desktop', 'all')]
    [string]$Scope = 'all'
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

function Invoke-CheckedNative {
    param(
        [Parameter(Mandatory = $true)]
        [string]$FilePath,
        [string[]]$Arguments = @(),
        [switch]$CaptureOutput
    )

    if ($CaptureOutput) {
        $output = & $FilePath @Arguments
    } else {
        & $FilePath @Arguments
    }
    $exitCode = $LASTEXITCODE
    if ($exitCode -ne 0) {
        throw "$FilePath exited with code $exitCode"
    }
    if ($CaptureOutput) {
        return $output
    }
}

# ---------------------------------------------------------------------------
# Build environment bootstrap
#
# Three machine-level defects were measured on a Windows developer box and each
# one made `cargo` fail before any code was compiled:
#   * `PATHEXT` had been reduced to `.CPL`, so PowerShell could not resolve
#     `cargo`/`link.exe` at all and `& cargo` failed with "cannot run document";
#   * `%USERPROFILE%\.rustup` was an interrupted install (a toolchain directory
#     with no `lib\rustlib\multirust-channel-manifest.toml`), so every `cargo`
#     call died with "missing manifest in toolchain"; the real rustup home sat
#     next to the cargo home instead;
#   * Git Bash's GNU `link` (`...\Git\usr\bin\link.exe`) shadowed the MSVC
#     linker, and the VS environment did not register the Windows SDK, so the
#     linker then failed on `kernel32.lib` and cc-rs could not find headers.
#
# The bootstrap below repairs those in place. Every step is a no-op when the
# environment already works, which is what keeps CI (where the toolchain action
# and the runner image configure everything) on its existing behaviour.
# `ARK_RUSTUP_HOME`, `ARK_MSVC_ROOT` and `ARK_WINDOWS_SDK_ROOT` override the
# probing for layouts this script does not recognise.
# ---------------------------------------------------------------------------

function Repair-PathExt {
    $parts = @()
    if ($env:PATHEXT) { $parts = @($env:PATHEXT -split ';' | Where-Object { $_ }) }
    $missing = @()
    foreach ($extension in @('.COM', '.EXE', '.BAT', '.CMD')) {
        $present = $false
        foreach ($part in $parts) {
            if ($part -ieq $extension) { $present = $true; break }
        }
        if (-not $present) { $missing += $extension }
    }
    if ($missing.Count -gt 0) {
        $env:PATHEXT = (@($missing) + $parts) -join ';'
    }
}

# A rustup home is only usable when the toolchain it points at actually carries
# its channel manifest. The interrupted install on the measured box had the
# directory but not the manifest, which is why existence alone is not enough.
function Test-UsableRustupHome {
    param([string]$Path)

    if (-not $Path) { return $false }
    $toolchains = Join-Path $Path 'toolchains'
    if (-not (Test-Path -LiteralPath $toolchains)) { return $false }
    $directories = Get-ChildItem -LiteralPath $toolchains -Directory -ErrorAction SilentlyContinue
    foreach ($directory in $directories) {
        $manifest = Join-Path $directory.FullName 'lib\rustlib\multirust-channel-manifest.toml'
        if (Test-Path -LiteralPath $manifest) { return $true }
    }
    return $false
}

function Get-CargoExecutable {
    $command = Get-Command cargo -ErrorAction SilentlyContinue
    if ($command) { return $command.Source }
    return $null
}

function Resolve-RustupHome {
    $candidates = New-Object System.Collections.Generic.List[string]
    if ($env:ARK_RUSTUP_HOME) { $candidates.Add($env:ARK_RUSTUP_HOME) }
    if ($env:RUSTUP_HOME) { $candidates.Add($env:RUSTUP_HOME) }
    if ($env:USERPROFILE) { $candidates.Add((Join-Path $env:USERPROFILE '.rustup')) }
    $cargo = Get-CargoExecutable
    if ($cargo) {
        # `cargo.exe` lives in `<cargo home>\bin`. On the measured box the real
        # rustup home is the sibling of the cargo home (`E:\software\rustup`
        # next to `E:\software\cargo`), which is the layout rustup's installer
        # produces when it is pointed at a custom CARGO_HOME.
        $cargoHome = Split-Path -Parent (Split-Path -Parent $cargo)
        $parent = Split-Path -Parent $cargoHome
        if ($parent) { $candidates.Add((Join-Path $parent 'rustup')) }
    }
    foreach ($candidate in $candidates) {
        if (Test-UsableRustupHome $candidate) { return $candidate }
    }
    return $null
}

# `${env:ProgramFiles(x86)}` can be unset on a shell handed down from Git Bash
# (measured on the box this bootstrap was written for), which made `Join-Path`
# fail on an empty path. The folder API resolves the same directory from the
# Win32 known-folder table instead of the environment.
function Get-ProgramFilesPath {
    param([switch]$X86)

    if ($X86) {
        return [Environment]::GetFolderPath('ProgramFilesX86')
    }
    return [Environment]::GetFolderPath('ProgramFiles')
}

function Get-VswherePath {
    $base = Get-ProgramFilesPath -X86
    if (-not $base) { return $null }
    $candidate = Join-Path $base 'Microsoft Visual Studio\Installer\vswhere.exe'
    if (Test-Path -LiteralPath $candidate) { return $candidate }
    return $null
}

# Highest-numbered `MSVC\<version>` directory, or the only one when the names do
# not parse as versions.
function Get-MsvcVersionDir {
    param([string]$ToolsRoot)

    if (-not $ToolsRoot -or -not (Test-Path -LiteralPath $ToolsRoot)) { return $null }
    $directories = Get-ChildItem -LiteralPath $ToolsRoot -Directory -ErrorAction SilentlyContinue
    $best = $null
    $bestVersion = $null
    foreach ($directory in $directories) {
        $parsed = $null
        if ([version]::TryParse($directory.Name, [ref]$parsed)) {
            if (-not $bestVersion -or $parsed -gt $bestVersion) {
                $bestVersion = $parsed
                $best = $directory.FullName
            }
        } elseif (-not $best) {
            $best = $directory.FullName
        }
    }
    return $best
}

function Resolve-MsvcVersionDir {
    $installRoots = New-Object System.Collections.Generic.List[string]
    if ($env:ARK_MSVC_ROOT) { $installRoots.Add($env:ARK_MSVC_ROOT) }
    $vswhere = Get-VswherePath
    if ($vswhere) {
        # A Build Tools install that was not registered with the installer
        # returns nothing here (measured), so the layout guesses below are the
        # fallback rather than the primary source.
        $installations = & $vswhere -latest -products '*' -requires 'Microsoft.VisualStudio.Component.VC.Tools.x86.x64' -property installationPath 2>$null
        foreach ($installation in @($installations)) {
            if ($installation) { $installRoots.Add($installation.Trim()) }
        }
    }
    foreach ($base in @(
        'C:\Program Files\Microsoft Visual Studio\2022',
        'C:\Program Files (x86)\Microsoft Visual Studio\2022',
        'C:\Program Files\Microsoft Visual Studio\2019',
        'E:\software',
        'D:\software'
    )) {
        if (-not (Test-Path -LiteralPath $base)) { continue }
        foreach ($child in (Get-ChildItem -LiteralPath $base -Directory -ErrorAction SilentlyContinue)) {
            $installRoots.Add($child.FullName)
        }
    }
    foreach ($installRoot in $installRoots) {
        foreach ($relative in @('VC\Tools\MSVC', 'Tools\MSVC')) {
            $version = Get-MsvcVersionDir (Join-Path $installRoot $relative)
            if ($version) { return $version }
        }
    }
    return $null
}

function Resolve-WindowsSdkRoot {
    if ($env:ARK_WINDOWS_SDK_ROOT) { return $env:ARK_WINDOWS_SDK_ROOT }
    $key = 'HKLM:\SOFTWARE\WOW6432Node\Microsoft\Windows Kits\Installed Roots'
    if (Test-Path -LiteralPath $key) {
        $value = (Get-ItemProperty -LiteralPath $key -ErrorAction SilentlyContinue).KitsRoot10
        if ($value -and (Test-Path -LiteralPath $value)) { return $value.TrimEnd('\') }
    }
    $programFilesX86 = Get-ProgramFilesPath -X86
    if ($programFilesX86) {
        $default = Join-Path $programFilesX86 'Windows Kits\10'
        if (Test-Path -LiteralPath $default) { return $default }
    }
    return $null
}

# The highest SDK version present under `<root>\Lib`, as a bare version string.
#
# `Lib` and `Include` are sibling trees keyed by the same version, so the
# caller must resolve one version once and rebuild both roots from it. Deriving
# the version from `Lib` and then reusing that *path* for `Include` produced
# `...\Lib\10.0.26100.0\um` for INCLUDE (measured), which only stayed unnoticed
# while the first verified scope (`ark-contract`) had no C dependencies.
function Get-WindowsSdkVersion {
    param([string]$SdkRoot)

    if (-not $SdkRoot) { return $null }
    $libRoot = Join-Path $SdkRoot 'Lib'
    if (-not (Test-Path -LiteralPath $libRoot)) { return $null }
    $best = $null
    $bestVersion = $null
    foreach ($directory in (Get-ChildItem -LiteralPath $libRoot -Directory -ErrorAction SilentlyContinue)) {
        $parsed = $null
        if ([version]::TryParse($directory.Name, [ref]$parsed)) {
            if (-not $bestVersion -or $parsed -gt $bestVersion) {
                $bestVersion = $parsed
                $best = $directory.Name
            }
        }
    }
    return $best
}

# True when `link.exe` already resolves inside the MSVC toolchain we found, i.e.
# nothing shadows it and PATH needs no change.
function Test-MsvcBinOnPath {
    param([string]$MsvcBin)

    if (-not $MsvcBin) { return $false }
    $link = Get-Command link.exe -ErrorAction SilentlyContinue
    if (-not $link -or -not $link.Source) { return $false }
    return ($link.Source -like "$($MsvcBin.TrimEnd('\'))\*")
}

# Append the entries that are missing from a `;`-separated path list, skipping
# directories that do not exist. Existing entries keep their order and are never
# duplicated, so calling this twice changes nothing.
function Merge-PathList {
    param(
        [string]$Current,
        [string[]]$Entries = @()
    )

    $parts = @()
    if ($Current) { $parts = @($Current -split ';' | Where-Object { $_ }) }
    foreach ($entry in $Entries) {
        if (-not $entry) { continue }
        if (-not (Test-Path -LiteralPath $entry)) { continue }
        $normalized = $entry.TrimEnd('\')
        $already = $false
        foreach ($part in $parts) {
            if ($part.TrimEnd('\') -ieq $normalized) { $already = $true; break }
        }
        if (-not $already) { $parts += $normalized }
    }
    return ($parts -join ';')
}

function Test-CargoRunnable {
    try {
        $null = & cargo --version 2>$null
    } catch {
        return $false
    }
    return ($LASTEXITCODE -eq 0)
}

function Initialize-BuildEnvironment {
    Repair-PathExt

    $rustupHome = Resolve-RustupHome
    if ($rustupHome -and $env:RUSTUP_HOME -ne $rustupHome) {
        $env:RUSTUP_HOME = $rustupHome
    }

    $msvcVersionDir = Resolve-MsvcVersionDir
    if ($msvcVersionDir) {
        $msvcBin = Join-Path $msvcVersionDir 'bin\HostX64\x64'
        if ((Test-Path -LiteralPath $msvcBin) -and -not (Test-MsvcBinOnPath $msvcBin)) {
            # Prepend, not append: Git's `usr\bin` is earlier in PATH on this
            # machine and ships a GNU `link`, so appending would still let it win.
            $env:Path = "$msvcBin;$env:Path"
            # Only when the toolchain had to be injected do the SDK and CRT
            # search paths have to be supplied too: rustc picks `link.exe` off
            # PATH but adds no LIBPATH for a toolchain it did not probe itself.
            # `Lib` and `Include` are sibling trees keyed by the same SDK
            # version, so resolve the version once and rebuild both roots from
            # it. Reusing the `Lib\<version>` path to build INCLUDE produced
            # `...\Lib\10.0.26100.0\um` and dropped `shared`, which went
            # unnoticed while the first verified scope had no C dependencies.
            $sdkRoot = Resolve-WindowsSdkRoot
            $sdkVersion = Get-WindowsSdkVersion $sdkRoot
            $libEntries = @((Join-Path $msvcVersionDir 'lib\x64'))
            $includeEntries = @((Join-Path $msvcVersionDir 'include'))
            if ($sdkRoot -and $sdkVersion) {
                $sdkLib = Join-Path $sdkRoot "Lib\$sdkVersion"
                $sdkInclude = Join-Path $sdkRoot "Include\$sdkVersion"
                $libEntries += @(
                    (Join-Path $sdkLib 'um\x64'),
                    (Join-Path $sdkLib 'ucrt\x64')
                )
                $includeEntries += @(
                    (Join-Path $sdkInclude 'um'),
                    (Join-Path $sdkInclude 'ucrt'),
                    (Join-Path $sdkInclude 'shared')
                )
            }
            $env:LIB = Merge-PathList $env:LIB $libEntries
            $env:INCLUDE = Merge-PathList $env:INCLUDE $includeEntries
            if (-not (Test-MsvcBinOnPath $msvcBin)) {
                throw "MSVC toolchain at $msvcBin is still shadowed on PATH (resolved: $((Get-Command link.exe -ErrorAction SilentlyContinue).Source)). Set ARK_MSVC_ROOT to the Visual Studio installation and retry."
            }
        }
    }

    if (-not (Test-CargoRunnable)) {
        throw 'cargo is not runnable. Install the Rust toolchain, or set ARK_RUSTUP_HOME to a rustup home whose toolchains carry lib\rustlib\multirust-channel-manifest.toml, then retry verification.'
    }
}

function Enable-GnuToolchain {
    Initialize-BuildEnvironment
    if (-not (Get-Command dlltool.exe -ErrorAction SilentlyContinue) -and $env:ARK_MINGW_BIN) {
        $env:Path = "$env:ARK_MINGW_BIN;$env:Path"
    }
    $rustcVersion = Invoke-CheckedNative -FilePath rustc -Arguments @('-vV') -CaptureOutput
    $hostTarget = $rustcVersion | Select-String '^host:' | ForEach-Object { $_.ToString().Split(':')[1].Trim() }
    if ($hostTarget -like '*-gnu' -and -not (Get-Command dlltool.exe -ErrorAction SilentlyContinue)) {
        throw 'GNU Rust needs dlltool.exe. Add its directory to PATH or set ARK_MINGW_BIN before running verification.'
    }
}

function Invoke-CoreChecks {
    Enable-GnuToolchain
    Invoke-CheckedNative node @('scripts/check-change-impact.mjs')
    Invoke-CheckedNative node @('--test', 'scripts/change-impact.test.mjs')
    Invoke-CheckedNative cargo @('test', '-p', 'ark-common', '--test', 'dependency_direction')
    Invoke-CheckedNative cargo @('fmt', '--all', '--', '--check')
    Invoke-CheckedNative cargo @('check', '--workspace')
    Invoke-CheckedNative cargo @('clippy', '--workspace', '--all-targets', '--', '-D', 'warnings')
    Invoke-CheckedNative cargo @('test', '--workspace', '--exclude', 'ark-desktop')
    & "$PSScriptRoot/check-architecture.ps1"
}

function Invoke-WebChecks {
    Invoke-CheckedNative node @('--test', 'scripts/code-size.test.mjs')
    Invoke-CheckedNative npm @('--prefix', 'web', 'test')
    Invoke-CheckedNative npm @('--prefix', 'web', 'run', 'typecheck')
    Invoke-CheckedNative npm @('--prefix', 'web', 'run', 'check:rules')
    Invoke-CheckedNative node @('--test', 'web/scripts/check-feature-imports.test.mjs')
    Invoke-CheckedNative npm @('--prefix', 'web', 'run', 'build')
}

function Invoke-ContractChecks {
    Enable-GnuToolchain
    Invoke-CheckedNative cargo @('test', '-p', 'ark-contract', '--lib', 'ts_export')
    Invoke-CheckedNative git @('diff', '--exit-code', 'web/src/generated')
}

function Invoke-DesktopChecks {
    Enable-GnuToolchain
    Invoke-CheckedNative cargo @('check', '-p', 'ark-desktop')
    Invoke-CheckedNative node @('--test', 'apps/ark-desktop/scripts/desktop-layout.test.mjs', 'apps/ark-desktop/scripts/release.test.mjs')
    Invoke-CheckedNative npm @('--prefix', 'apps/ark-desktop', 'run', 'build:web')
}

switch ($Scope) {
    'core' { Invoke-CoreChecks }
    'web' { Invoke-WebChecks }
    'contract' { Invoke-ContractChecks }
    'desktop' { Invoke-DesktopChecks }
    'all' {
        Invoke-CoreChecks
        Invoke-ContractChecks
        Invoke-WebChecks
        Invoke-DesktopChecks
    }
}
