#Requires -Version 5.1

<#
.SYNOPSIS
Installs Vaultorium on Windows with one command: the published release asset
when one is available for this machine, a source build otherwise.

.DESCRIPTION
Installs vaultorium.exe (router) and vaultorium-core.exe (worker) into the
per-user install directory, creates a private config and token, runs doctor,
and connects Claude Desktop when its config directory exists.

Nothing needs to be passed: the installer detects the processor architecture,
picks the release triple (x86_64-pc-windows-msvc, then
x86_64-pc-windows-gnu), finds an Obsidian vault, and falls back to a source
build only when cargo and a checkout are both present. It works when the script
is downloaded and run on its own, without a repository checkout.

No administrator rights, Bash, or systemd are involved. Add -RegisterTask to
start the server at logon.

.PARAMETER Vault
Obsidian vault to serve. Default: $env:VAULTORIUM_VAULT, then the first
non-empty vault among Documents\Obsidian, Obsidian, Documents\Obsidian Vault,
and OneDrive\Documents\Obsidian, then $HOME\vaultorium-vault (created).

.PARAMETER PublicUrl
Public HTTPS origin, for example https://memory.example.com.

.PARAMETER Prefix
Directory that receives the two executables. Same as -InstallDir.

.PARAMETER Channel
auto (default), release, or source. auto tries the release assets and falls
back to a source build when a checkout and cargo are available. release never
builds and fails when no asset matches.

.PARAMETER Version
Release tag (vX.Y.Z) or "latest". Default: latest.

.PARAMETER Repo
Repository that publishes the release, as owner/name.
Default: vancxe/vaultorium.

.PARAMETER User
Per-user install. This is the only mode on Windows; it also leaves the logon
task unregistered.

.PARAMETER SkipBuild
Never compile. Use the release asset, or the existing target\release files.

.PARAMETER NoConnect
Do not run "vaultorium connect claude-desktop --write" automatically, even when
the Claude Desktop config directory exists.

.PARAMETER Quiet
No spinner: print only the final status lines and the summary.

.EXAMPLE
.\scripts\install.ps1 -Vault "$HOME\Documents\Obsidian"

.EXAMPLE
.\scripts\install.ps1 -Channel source -Vault "D:\vault"

.EXAMPLE
.\scripts\install.ps1 -User -RegisterTask -NoConnect

.EXAMPLE
irm https://github.com/vancxe/vaultorium/releases/latest/download/install.ps1 -OutFile "$env:TEMP\vaultorium-install.ps1"
& "$env:TEMP\vaultorium-install.ps1"

Downloads the script and runs it with no options; the vault and install paths
are detected automatically.
#>
[CmdletBinding()]
param(
    [string]$Vault,
    [string]$Alias = $(if ($env:VAULTORIUM_ALIAS) { $env:VAULTORIUM_ALIAS } else { "notes" }),
    [string]$Bind = $(if ($env:VAULTORIUM_BIND) { $env:VAULTORIUM_BIND } else { "127.0.0.1:8787" }),
    [string]$PublicUrl = $env:VAULTORIUM_PUBLIC_URL,
    [string]$Semantic = $(if ($env:VAULTORIUM_SEMANTIC) { $env:VAULTORIUM_SEMANTIC } else { "auto" }),
    [string]$Prefix = $env:VAULTORIUM_PREFIX,
    [ValidateSet("auto", "release", "source")]
    [string]$Channel = $(if ($env:VAULTORIUM_CHANNEL) { $env:VAULTORIUM_CHANNEL } else { "auto" }),
    [string]$Version = $(if ($env:VAULTORIUM_VERSION) { $env:VAULTORIUM_VERSION } else { "latest" }),
    [string]$Repo = $(if ($env:VAULTORIUM_REPO) { $env:VAULTORIUM_REPO } else { "vancxe/vaultorium" }),
    [string]$BinDir,
    [string]$InstallDir = $(if ($env:VAULTORIUM_PREFIX) { $env:VAULTORIUM_PREFIX } elseif ($env:LOCALAPPDATA) { Join-Path $env:LOCALAPPDATA "Vaultorium\bin" } else { Join-Path $HOME "Vaultorium\bin" }),
    [string]$ConfigDir = $(if ($env:VAULTORIUM_ETC) { $env:VAULTORIUM_ETC } elseif ($env:APPDATA) { Join-Path $env:APPDATA "Vaultorium" } else { Join-Path $HOME "Vaultorium\config" }),
    [string]$StateDir = $(if ($env:VAULTORIUM_STATE) { $env:VAULTORIUM_STATE } elseif ($env:LOCALAPPDATA) { Join-Path $env:LOCALAPPDATA "Vaultorium\state" } else { Join-Path $HOME "Vaultorium\state" }),
    [switch]$User,
    [switch]$SkipBuild = ($env:VAULTORIUM_SKIP_BUILD -eq "1"),
    [switch]$RegisterTask,
    [switch]$NoConnect,
    [switch]$Quiet,
    [switch]$Help
)

$ErrorActionPreference = "Stop"
$ProgressPreference = "SilentlyContinue"
$ConfirmPreference = "None"
$WhatIfPreference = $false

if ($Version) { $Version = $Version.Trim() }
if (-not $Version) { $Version = "latest" }
if ($Repo) { $Repo = $Repo.Trim() }

$ReleasesUrl = "https://github.com/$Repo/releases"

$script:Quiet = [bool]$Quiet
$script:NoConnect = [bool]$NoConnect
$script:Failed = $false
$script:Step = "startup"
$script:WorkDir = ""
$script:Triples = @()
$script:InstalledFrom = ""
$script:InstalledVersion = ""
$script:LatestReleaseVersion = ""
$script:ReleaseLookupError = ""
$script:Spinner = $null
$script:SpinnerMessage = ""
$script:SpinnerFrames = ""
$script:UseAnsi = $false
$script:UseColor = $false
$script:Animate = $false

$RepoRoot = ""
if ($PSScriptRoot) { $RepoRoot = Split-Path -Parent $PSScriptRoot }

function Test-Checkout {
    return [bool]($RepoRoot -and (Test-Path -LiteralPath (Join-Path $RepoRoot "Cargo.toml")))
}

function Get-CommandPath {
    param([string]$Name)
    $command = Get-Command $Name -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1
    if (-not $command) { return "" }
    if ($command.Source) { return [string]$command.Source }
    if ($command.Path) { return [string]$command.Path }
    return ""
}

function ConvertTo-ProcessArguments {
    param([string[]]$Arguments)
    if (-not $Arguments) { return "" }
    $parts = New-Object System.Collections.Generic.List[string]
    foreach ($argument in $Arguments) {
        $value = [string]$argument
        if ($value -eq "") {
            $parts.Add('""')
            continue
        }
        if ($value -notmatch '[\s"]') {
            $parts.Add($value)
            continue
        }
        $escaped = [regex]::Replace($value, '(\\*)"', '$1$1\"')
        $escaped = [regex]::Replace($escaped, '(\\+)$', '$1$1')
        $parts.Add('"' + $escaped + '"')
    }
    return ($parts -join ' ')
}

# Windows PowerShell 5.1 turns redirected native stderr into error records that
# honour $ErrorActionPreference and can throw NativeCommandError even when the
# tool exits 0. Run native tools through Process with OS-level redirection and
# check ExitCode instead of using PowerShell stream redirection.
function Invoke-NativeProcess {
    param(
        [string]$FilePath,
        [string[]]$Arguments = @(),
        [string]$LogPath,
        [string]$WorkingDirectory
    )
    $startInfo = New-Object System.Diagnostics.ProcessStartInfo
    $startInfo.FileName = $FilePath
    $startInfo.Arguments = ConvertTo-ProcessArguments -Arguments $Arguments
    $startInfo.UseShellExecute = $false
    $startInfo.CreateNoWindow = $true
    $startInfo.RedirectStandardOutput = $true
    $startInfo.RedirectStandardError = $true
    $startInfo.StandardOutputEncoding = [System.Text.Encoding]::UTF8
    $startInfo.StandardErrorEncoding = [System.Text.Encoding]::UTF8
    if ($WorkingDirectory) { $startInfo.WorkingDirectory = $WorkingDirectory }
    $process = New-Object System.Diagnostics.Process
    $process.StartInfo = $startInfo
    $stdout = ""
    $stderr = ""
    $exitCode = -1
    try {
        if (-not $process.Start()) {
            throw "could not start $FilePath"
        }
        $stdoutTask = $process.StandardOutput.ReadToEndAsync()
        $stderrTask = $process.StandardError.ReadToEndAsync()
        $process.WaitForExit()
        $stdout = [string]$stdoutTask.GetAwaiter().GetResult()
        $stderr = [string]$stderrTask.GetAwaiter().GetResult()
        $exitCode = [int]$process.ExitCode
    }
    finally {
        $process.Dispose()
    }
    $combined = $stdout
    if ($stderr) {
        if ($combined -and -not $combined.EndsWith("`n")) { $combined += "`n" }
        $combined += $stderr
    }
    if ($LogPath) {
        try {
            Set-Content -LiteralPath $LogPath -Value $combined -Encoding UTF8
        }
        catch {
            # Diagnostics are best effort; the process exit code is authoritative.
        }
    }
    return [pscustomobject]@{
        ExitCode = $exitCode
        StandardOutput = $stdout
        StandardError = $stderr
        Output = $combined
    }
}

function Test-InteractiveConsole {
    try {
        if ($Host.Name -eq "Windows PowerShell ISE Host") { return $false }
        return (-not [Console]::IsOutputRedirected)
    }
    catch {
        return $false
    }
}

function Test-AnsiConsole {
    if ($env:WT_SESSION) { return $true }
    if ($env:TERM_PROGRAM -eq "vscode") { return $true }
    try {
        if ($PSVersionTable.PSEdition -eq "Core") { return $true }
    }
    catch {
    }
    return $false
}

function Show-Usage {
    Write-Host @"
Vaultorium installer for Windows: release asset when available, source build otherwise.

Usage: .\install.ps1 [options]
       No options are needed: the vault, architecture, and release asset are
       detected automatically.

Options:
  -Vault <path>        Obsidian vault to serve. Default: -Vault, then
                       `$env:VAULTORIUM_VAULT, then the first non-empty vault in
                       Documents\Obsidian, Obsidian, Documents\Obsidian Vault,
                       OneDrive\Documents\Obsidian, then `$HOME\vaultorium-vault
  -PublicUrl <url>     Public HTTPS origin, e.g. https://memory.example.com
  -Prefix <dir>        Directory that receives vaultorium.exe and vaultorium-core.exe
  -Version <tag>       Release tag (vX.Y.Z) or "latest". Default: latest
  -Channel <channel>   auto (default), release, or source
  -Repo <owner/name>   Repository that publishes the release
  -BinDir <dir>        Prebuilt binaries for -SkipBuild. Default: target\release
  -User                Per-user install; leaves the logon task unregistered
  -SkipBuild           Never compile; use the release asset or target\release
  -RegisterTask        Start the server at logon
  -NoConnect           Skip the automatic Claude Desktop connection
  -Quiet               No spinner; print status lines and the summary
  -Help                Print this help and exit

Environment (a parameter always wins): VAULTORIUM_VAULT, VAULTORIUM_PUBLIC_URL,
VAULTORIUM_BIND, VAULTORIUM_ALIAS, VAULTORIUM_SEMANTIC, VAULTORIUM_PREFIX,
VAULTORIUM_ETC, VAULTORIUM_STATE, VAULTORIUM_SKIP_BUILD, VAULTORIUM_CHANNEL,
VAULTORIUM_VERSION, VAULTORIUM_REPO, VAULTORIUM_NO_UPDATE_CHECK.
NO_COLOR and VAULTORIUM_PLAIN disable styled output. HTTPS_PROXY and HTTP_PROXY
are honored for downloads.
"@
}

function Write-Step {
    param([string]$Message)
    if ($script:Quiet) { return }
    Write-Host "[install] $Message"
}

function Write-Header {
    param([string]$Message)
    if ($script:Quiet) { return }
    Write-Host ""
    Write-Host $Message
    Write-Host ""
}

function Write-Status {
    param(
        [ValidateSet("ok", "warn")]
        [string]$Status,
        [string]$Message
    )
    $label = "[ ok ]"
    $color = "32"
    if ($Status -eq "warn") {
        $label = "[warn]"
        $color = "33"
    }
    if ($script:UseAnsi) {
        $esc = [char]27
        Write-Host (([string]$esc + "[" + $color + "m") + $label + ([string]$esc + "[0m") + " " + $Message)
    }
    elseif ($script:UseColor) {
        $colorName = "Green"
        if ($Status -eq "warn") { $colorName = "Yellow" }
        Write-Host ($label + " " + $Message) -ForegroundColor $colorName
    }
    else {
        Write-Host ($label + " " + $Message)
    }
}

function Write-Warn {
    param([string]$Message)
    Write-Status -Status "warn" -Message $Message
}

function Stop-Install {
    param([string]$Message)
    throw [System.InvalidOperationException]::new($Message)
}

function Show-LogTail {
    param([string]$Path, [int]$Lines = 20)
    if (-not (Test-Path -LiteralPath $Path)) { return }
    try {
        $tail = Get-Content -LiteralPath $Path -Tail $Lines -ErrorAction Stop
        foreach ($line in $tail) {
            $clean = ([string]$line) -replace "$([char]27)\[[0-9;]*[A-Za-z]", ""
            $clean = $clean -replace "`r", ""
            $clean = $clean.TrimEnd()
            if ($clean -match '\S') { Write-Host ("  " + $clean) }
        }
    }
    catch {
    }
}

function Expand-Home {
    param([string]$Path)
    if (-not $Path) { return $Path }
    if ($Path -eq "~") { return $HOME }
    if ($Path.StartsWith("~\") -or $Path.StartsWith("~/")) {
        return (Join-Path $HOME $Path.Substring(2))
    }
    return $Path
}

function Resolve-PathArg {
    param([string]$Path)
    if (-not $Path) { return "" }
    $expanded = Expand-Home $Path
    $expanded = [Environment]::ExpandEnvironmentVariables($expanded)
    if (-not $expanded) { return "" }
    if ([System.IO.Path]::IsPathRooted($expanded)) {
        return [System.IO.Path]::GetFullPath($expanded)
    }
    $base = ""
    try { $base = (Get-Location).ProviderPath } catch { }
    if (-not $base) {
        return [System.IO.Path]::GetFullPath($expanded)
    }
    return [System.IO.Path]::GetFullPath((Join-Path $base $expanded))
}

function Test-VaultDir {
    param([string]$Path)
    if (-not (Test-Path -LiteralPath $Path -PathType Container)) { return $false }
    $item = Get-ChildItem -LiteralPath $Path -Force -ErrorAction SilentlyContinue | Select-Object -First 1
    return [bool]$item
}

function Resolve-VaultPath {
    param([string]$Requested)
    if ($Requested -and $Requested.Trim()) {
        return (Resolve-PathArg -Path $Requested)
    }
    if ($env:VAULTORIUM_VAULT -and $env:VAULTORIUM_VAULT.Trim()) {
        return (Resolve-PathArg -Path $env:VAULTORIUM_VAULT)
    }
    $documents = Join-Path $HOME "Documents"
    $candidates = @(
        (Join-Path $documents "Obsidian"),
        (Join-Path $HOME "Obsidian"),
        (Join-Path $documents "Obsidian Vault"),
        (Join-Path (Join-Path $HOME "OneDrive") "Documents\Obsidian")
    )
    foreach ($candidate in $candidates) {
        if (Test-VaultDir -Path $candidate) {
            return [System.IO.Path]::GetFullPath($candidate)
        }
    }
    return [System.IO.Path]::GetFullPath((Join-Path $HOME "vaultorium-vault"))
}

function Get-TargetDir {
    if ($env:CARGO_TARGET_DIR) { return (Join-Path $env:CARGO_TARGET_DIR "release") }
    if (-not $RepoRoot) { return "" }
    return (Join-Path $RepoRoot "target\release")
}

function Get-WorkspaceVersion {
    if (-not (Test-Checkout)) { return "" }
    $inBlock = $false
    foreach ($line in Get-Content -LiteralPath (Join-Path $RepoRoot "Cargo.toml")) {
        if ($line -match '^\[workspace\.package\]') { $inBlock = $true; continue }
        if ($line -match '^\[') { $inBlock = $false }
        if ($inBlock -and $line -match '^\s*version\s*=\s*"([^"]+)"') {
            return $Matches[1]
        }
    }
    return ""
}

function Get-ArchTriples {
    if ($env:OS -ne "Windows_NT") {
        Stop-Install "this installer runs on Windows only. On Linux or macOS use scripts/install.sh; releases: $ReleasesUrl"
    }
    $arch = $env:PROCESSOR_ARCHITEW6432
    if (-not $arch) { $arch = $env:PROCESSOR_ARCHITECTURE }
    if ($arch -eq "ARM64") {
        Stop-Install "Windows on ARM64 is not supported: no native asset is published, and this installer will not run an emulated build. Releases: $ReleasesUrl. Use a 64-bit x86 Windows machine, or build from source with cargo."
    }
    if ($arch -ne "AMD64") {
        Stop-Install "this installer needs 64-bit x86 Windows (AMD64), but the processor reports '$arch'. Releases: $ReleasesUrl"
    }
    return @("x86_64-pc-windows-msvc", "x86_64-pc-windows-gnu")
}

function New-NetworkError {
    param([string]$Uri, $Cause)
    $detail = "no response"
    if ($Cause) {
        try { $detail = ([string]$Cause.Exception.Message).Trim() } catch { }
    }
    if (-not $detail) { $detail = "no response" }
    $proxy = $env:HTTPS_PROXY
    if (-not $proxy) { $proxy = $env:HTTP_PROXY }
    if ($proxy) {
        $hint = "a proxy is configured in `$env:HTTPS_PROXY or HTTP_PROXY; confirm it allows this host, or unset it"
    }
    else {
        $hint = 'if you are behind a proxy, set $env:HTTPS_PROXY = "http://proxy:8080" and rerun; otherwise check the network, or wait if GitHub is rate-limiting this IP'
    }
    return "GET $Uri failed after 3 attempts: $detail. Likely cause: no network, a proxy, or a GitHub rate limit. $hint"
}

function Get-ProxyUri {
    $value = $env:HTTPS_PROXY
    if (-not $value) { $value = $env:HTTP_PROXY }
    if (-not $value) { return $null }
    $value = ([string]$value).Trim()
    if (-not $value) { return $null }
    if ($value -notmatch '^[A-Za-z][A-Za-z0-9+.-]*://') { $value = "http://" + $value }
    try {
        return (New-Object System.Uri($value))
    }
    catch {
        return $null
    }
}

function Get-JsonRetry {
    param([string]$Uri, [int]$TimeoutSec = 20)
    $attempt = 0
    $last = $null
    $proxy = Get-ProxyUri
    while ($attempt -lt 3) {
        $attempt++
        try {
            $request = @{
                Uri            = $Uri
                Headers        = @{ "User-Agent" = "vaultorium-install"; "Accept" = "application/vnd.github+json" }
                UseBasicParsing = $true
                TimeoutSec     = $TimeoutSec
            }
            if ($proxy) { $request["Proxy"] = $proxy }
            return Invoke-RestMethod @request
        }
        catch {
            $last = $_
            if ($attempt -lt 3) { Start-Sleep -Seconds $attempt }
        }
    }
    throw (New-NetworkError -Uri $Uri -Cause $last)
}

function Save-RemoteFileOnce {
    param([string]$Uri, [string]$Path, [int]$TimeoutSec)
    $proxy = Get-ProxyUri
    $clientType = $null
    try {
        Add-Type -AssemblyName System.Net.Http -ErrorAction SilentlyContinue
        $clientType = "System.Net.Http.HttpClient" -as [type]
    }
    catch {
        $clientType = $null
    }
    if ($clientType) {
        $client = $null
        $handler = $null
        $response = $null
        $stream = $null
        $file = $null
        try {
            if ($proxy) {
                $handler = New-Object System.Net.Http.HttpClientHandler
                $handler.UseProxy = $true
                $handler.Proxy = New-Object System.Net.WebProxy($proxy)
                $client = New-Object System.Net.Http.HttpClient($handler)
            }
            else {
                $client = New-Object System.Net.Http.HttpClient
            }
            $client.Timeout = [TimeSpan]::FromSeconds($TimeoutSec)
            [void]$client.DefaultRequestHeaders.UserAgent.ParseAdd("vaultorium-install")
            $response = $client.GetAsync($Uri, [System.Net.Http.HttpCompletionOption]::ResponseHeadersRead).GetAwaiter().GetResult()
            [void]$response.EnsureSuccessStatusCode()
            $total = [long]0
            if ($response.Content.Headers.ContentLength) {
                $total = [long]$response.Content.Headers.ContentLength
            }
            if ($script:Spinner) { $script:Spinner.State.Total = $total }
            $stream = $response.Content.ReadAsStreamAsync().GetAwaiter().GetResult()
            try { $stream.ReadTimeout = $TimeoutSec * 1000 } catch { }
            $file = [System.IO.File]::Create($Path)
            $buffer = New-Object byte[] 81920
            while ($true) {
                $read = $stream.Read($buffer, 0, $buffer.Length)
                if ($read -le 0) { break }
                $file.Write($buffer, 0, $read)
                if ($script:Spinner) {
                    $script:Spinner.State.Bytes = $script:Spinner.State.Bytes + $read
                }
            }
            $file.Flush()
        }
        finally {
            if ($file) { $file.Dispose() }
            if ($stream) { $stream.Dispose() }
            if ($response) { $response.Dispose() }
            if ($client) { $client.Dispose() }
            elseif ($handler) { $handler.Dispose() }
        }
        return
    }
    $request = @{
        Uri             = $Uri
        OutFile         = $Path
        UseBasicParsing = $true
        TimeoutSec      = $TimeoutSec
    }
    if ($proxy) { $request["Proxy"] = $proxy }
    Invoke-WebRequest @request
    if ($script:Spinner -and (Test-Path -LiteralPath $Path)) {
        $length = (Get-Item -LiteralPath $Path).Length
        $script:Spinner.State.Total = $length
        $script:Spinner.State.Bytes = $length
    }
}

function Save-RemoteFile {
    param([string]$Uri, [string]$Path, [int]$TimeoutSec = 300)
    $attempt = 0
    $last = $null
    while ($attempt -lt 3) {
        $attempt++
        if ($script:Spinner) {
            $script:Spinner.State.Bytes = [long]0
            $script:Spinner.State.Total = [long]0
            $script:Spinner.State.BytesText = ""
        }
        try {
            Save-RemoteFileOnce -Uri $Uri -Path $Path -TimeoutSec $TimeoutSec
            return
        }
        catch {
            $last = $_
            if (Test-Path -LiteralPath $Path) {
                Remove-Item -LiteralPath $Path -Force -ErrorAction SilentlyContinue
            }
            if ($attempt -lt 3) { Start-Sleep -Seconds $attempt }
        }
    }
    throw (New-NetworkError -Uri $Uri -Cause $last)
}

function Test-UnicodeConsole {
    if (-not $script:Animate) { return $false }
    try {
        $codePage = [int][Console]::OutputEncoding.CodePage
        if ($codePage -eq 65001 -or $codePage -eq 1200 -or $codePage -eq 1201) {
            return $true
        }
    }
    catch {
    }
    if ($env:WT_SESSION) { return $true }
    try {
        $chcpPath = Get-CommandPath "chcp"
        if ($chcpPath) {
            $chcp = Invoke-NativeProcess -FilePath $chcpPath
            if ($chcp.ExitCode -eq 0 -and ([string]$chcp.StandardOutput) -match "65001") {
                return $true
            }
        }
    }
    catch {
    }
    return $false
}

function Stop-SpinnerRun {
    if (-not $script:Spinner) { return }
    $spinner = $script:Spinner
    $script:Spinner = $null
    try { $spinner.State.Running = $false } catch { }
    try {
        if ($spinner.Handle) { [void]$spinner.Handle.AsyncWaitHandle.WaitOne(2000) }
    }
    catch {
    }
    try {
        if ($spinner.PowerShell -and $spinner.Handle) {
            [void]$spinner.PowerShell.EndInvoke($spinner.Handle)
        }
    }
    catch {
    }
    try {
        if ($spinner.PowerShell) { $spinner.PowerShell.Dispose() }
    }
    catch {
    }
    try {
        if ($spinner.Runspace) { $spinner.Runspace.Dispose() }
    }
    catch {
    }
    $width = 0
    try { $width = [int]$spinner.State.Last } catch { }
    if ($width -gt 0) {
        try { [Console]::Write("`r" + (" " * $width) + "`r") } catch { }
    }
    if ($script:UseAnsi) {
        try { [Console]::Write(([string][char]27) + "[?25h") } catch { }
    }
}

function Start-Spinner {
    param([string]$Message)
    if (-not $Message) { $Message = "working" }
    if ($script:Spinner) { Stop-SpinnerRun }
    $script:SpinnerMessage = $Message
    if (-not $script:Animate) { return }
    $state = [hashtable]::Synchronized(@{
        Running   = $true
        Message   = $Message
        Bytes     = [long]0
        Total     = [long]0
        BytesText = ""
        Frame     = 0
        Last      = 0
    })
    $runspace = $null
    $powerShell = $null
    $handle = $null
    try {
        $runspace = [runspacefactory]::CreateRunspace()
        $runspace.ApartmentState = [System.Threading.ApartmentState]::MTA
        $runspace.ThreadOptions = [System.Management.Automation.Runspaces.PSThreadOptions]::UseNewThread
        $runspace.Open()
        $powerShell = [powershell]::Create()
        $powerShell.Runspace = $runspace
        $body = {
            param($state, $frames)
            $started = [DateTime]::UtcNow
            $lastBytesAt = [DateTime]::MinValue
            while ($state.Running) {
                $state.Frame = ($state.Frame + 1) % $frames.Length
                $now = [DateTime]::UtcNow
                if ($state.Bytes -gt 0 -and ($now - $lastBytesAt).TotalMilliseconds -ge 200) {
                    $lastBytesAt = $now
                    $megabytes = [double]$state.Bytes / 1MB
                    if ($state.Total -gt 0) {
                        $percent = [int](($state.Bytes * 100) / $state.Total)
                        $state.BytesText = [string]::Format(
                            [System.Globalization.CultureInfo]::InvariantCulture,
                            "{0:0.0} MB ({1}%)",
                            $megabytes,
                            $percent)
                    }
                    else {
                        $state.BytesText = [string]::Format(
                            [System.Globalization.CultureInfo]::InvariantCulture,
                            "{0:0.0} MB",
                            $megabytes)
                    }
                }
                $elapsed = [int]($now - $started).TotalSeconds
                $line = "  " + [string]$frames[$state.Frame] + " " + [string]$state.Message + " [" + $elapsed + "s]"
                if ($state.BytesText) { $line = $line + " " + [string]$state.BytesText }
                $consoleWidth = 0
                try { $consoleWidth = [Console]::WindowWidth } catch { }
                if ($consoleWidth -gt 1 -and $line.Length -gt ($consoleWidth - 1)) {
                    $line = $line.Substring(0, $consoleWidth - 1)
                }
                $pad = [Math]::Max(0, [int]$state.Last - $line.Length)
                try { [Console]::Write("`r" + $line + (" " * $pad)) } catch { }
                $state.Last = $line.Length
                Start-Sleep -Milliseconds 110
            }
        }
        [void]$powerShell.AddScript($body).AddArgument($state).AddArgument($script:SpinnerFrames)
        $handle = $powerShell.BeginInvoke()
        $script:Spinner = @{
            State      = $state
            PowerShell = $powerShell
            Runspace   = $runspace
            Handle     = $handle
        }
        if ($script:UseAnsi) {
            try { [Console]::Write(([string][char]27) + "[?25l") } catch { }
        }
    }
    catch {
        $script:Spinner = $null
        if ($powerShell) { try { $powerShell.Dispose() } catch { } }
        if ($runspace) { try { $runspace.Dispose() } catch { } }
    }
}

function Stop-Spinner {
    param(
        [ValidateSet("ok", "warn")]
        [string]$Status = "ok"
    )
    if ($script:Spinner) { Stop-SpinnerRun }
    if ($script:SpinnerMessage) {
        Write-Status -Status $Status -Message $script:SpinnerMessage
        $script:SpinnerMessage = ""
    }
}

function Get-LatestTagFromRedirect {
    # The /releases/latest redirect carries the tag in its Location header and
    # costs no API quota; the JSON API is the fallback for older curl builds.
    $curlPath = Get-CommandPath "curl"
    if (-not $curlPath) { return "" }
    try {
        $final = & $curlPath -fsSIL --connect-timeout 5 --max-time 20 -o NUL -w "%{url_effective}" "https://github.com/$Repo/releases/latest" 2>$null
        $final = ([string]$final).Trim()
        if ($final -match '/releases/tag/([^/]+)$') { return ($Matches[1] -replace '^v', '') }
    }
    catch {
    }
    return ""
}

function Get-ReleaseVersions {
    $list = New-Object System.Collections.Generic.List[string]
    if ($Version -ne "latest") {
        $list.Add(($Version -replace '^v', ''))
        return $list.ToArray()
    }
    $tag = Get-LatestTagFromRedirect
    if ($tag) {
        $script:LatestReleaseVersion = $tag
        $list.Add($tag)
    }
    else {
        try {
            $release = Get-JsonRetry -Uri "https://api.github.com/repos/$Repo/releases/latest" -TimeoutSec 20
            if ($release.tag_name) {
                $tag = ([string]$release.tag_name) -replace '^v', ''
                $script:LatestReleaseVersion = $tag
                $list.Add($tag)
            }
        }
        catch {
            $script:ReleaseLookupError = $_.Exception.Message
        }
    }
    if (Test-Checkout) {
        $workspaceVersion = Get-WorkspaceVersion
        if ($workspaceVersion -and -not $list.Contains($workspaceVersion)) {
            $list.Add($workspaceVersion)
        }
    }
    return $list.ToArray()
}

function Get-LatestReleaseVersion {
    if ($script:LatestReleaseVersion) { return $script:LatestReleaseVersion }
    $tag = Get-LatestTagFromRedirect
    if ($tag) {
        $script:LatestReleaseVersion = $tag
        return $tag
    }
    $release = Get-JsonRetry -Uri "https://api.github.com/repos/$Repo/releases/latest" -TimeoutSec 20
    if ($release.tag_name) {
        $tag = ([string]$release.tag_name) -replace '^v', ''
        $script:LatestReleaseVersion = $tag
        return $tag
    }
    return ""
}

function Get-InstalledVersion {
    param([string]$RouterPath)
    if ($script:InstalledVersion) { return $script:InstalledVersion }
    try {
        $probe = Invoke-NativeProcess -FilePath $RouterPath -Arguments @("--version")
        if ($probe.ExitCode -eq 0 -and $probe.Output) {
            $match = [regex]::Match([string]$probe.Output, '\d+\.\d+\.\d+(?:[-+][0-9A-Za-z.+-]+)?')
            if ($match.Success) { return $match.Value }
        }
    }
    catch {
    }
    return ""
}

function Get-UpdateLine {
    param([string]$RouterPath)
    $installed = Get-InstalledVersion -RouterPath $RouterPath
    if (-not $installed) {
        return "installed version could not be determined"
    }
    $latest = $script:LatestReleaseVersion
    if (-not $latest) {
        if ($env:VAULTORIUM_NO_UPDATE_CHECK) {
            return "update check skipped (VAULTORIUM_NO_UPDATE_CHECK)"
        }
        if ($script:ReleaseLookupError) {
            Write-Warn $script:ReleaseLookupError
            return "update check unavailable (network or GitHub API rate limit)"
        }
        Start-Spinner "checking the latest release"
        $updateError = ""
        try {
            $latest = Get-LatestReleaseVersion
        }
        catch {
            $latest = ""
            $updateError = $_.Exception.Message
        }
        if ($latest) {
            $script:SpinnerMessage = "checked the latest release"
            Stop-Spinner -Status "ok"
        }
        else {
            $script:SpinnerMessage = "could not check the latest release"
            Stop-Spinner -Status "warn"
        }
        if (-not $latest) {
            if ($updateError) { Write-Warn $updateError }
            return "update check unavailable (network or GitHub API rate limit)"
        }
    }
    if ($installed -eq $latest) {
        return "vaultorium $installed is up to date"
    }
    return "vaultorium $latest is available; rerun this script to upgrade"
}

function Copy-Binaries {
    param([string]$RouterSource, [string]$CoreSource)
    New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null
    $pairs = @(
        @{ Source = $RouterSource; Name = "vaultorium.exe" },
        @{ Source = $CoreSource; Name = "vaultorium-core.exe" }
    )
    foreach ($pair in $pairs) {
        $destination = Join-Path $InstallDir $pair.Name
        $temporary = Join-Path $InstallDir (".tmp-" + $pair.Name)
        try {
            Copy-Item -LiteralPath $pair.Source -Destination $temporary -Force
            try {
                Move-Item -LiteralPath $temporary -Destination $destination -Force
            }
            catch {
                throw "could not replace $destination; stop any running vaultorium process and rerun ($($_.Exception.Message))"
            }
        }
        finally {
            if (Test-Path -LiteralPath $temporary) {
                Remove-Item -LiteralPath $temporary -Force -ErrorAction SilentlyContinue
            }
        }
    }
}

function Resolve-Semantic {
    if ($Semantic -eq "1" -or $Semantic -eq "0") { return $Semantic }
    if ($Semantic -ne "auto") {
        Stop-Install "VAULTORIUM_SEMANTIC must be auto, 1, or 0"
    }
    if (-not (Test-Path -LiteralPath $Config)) { return "0" }
    $text = Get-Content -LiteralPath $Config -Raw
    if ($text -match '(?ms)^\[semantic\](.*?)(^\[|\z)') {
        $block = $Matches[1]
        if ($block -match '(?m)^\s*enabled\s*=\s*true') { return "1" }
    }
    return "0"
}

function Install-Release {
    $script:Step = "install the release asset"
    $tarPath = Get-CommandPath "tar"
    if (-not $tarPath) {
        Write-Warn "tar.exe is required to unpack a release asset; Windows 10 1803 and later include it. Releases: $ReleasesUrl"
        return $false
    }
    Start-Spinner "resolving the $Repo release"
    $versions = @(Get-ReleaseVersions)
    if ($versions.Count -eq 0) {
        $script:SpinnerMessage = "could not resolve the release version"
        Stop-Spinner -Status "warn"
        Write-Warn "no release version could be resolved from $Repo; releases: $ReleasesUrl"
        if ($script:ReleaseLookupError) { Write-Warn $script:ReleaseLookupError }
        return $false
    }
    $script:SpinnerMessage = "resolved the $Repo release"
    Stop-Spinner -Status "ok"
    $work = Join-Path $script:WorkDir ("release-" + [guid]::NewGuid().ToString("N"))
    New-Item -ItemType Directory -Force -Path $work | Out-Null
    try {
        foreach ($triple in $script:Triples) {
            foreach ($candidate in $versions) {
                if (-not $candidate) { continue }
                $asset = "vaultorium-$candidate-$triple.tar.gz"
                if ($Version -eq "latest") {
                    $base = "https://github.com/$Repo/releases/latest/download"
                }
                else {
                    $tag = "v" + ($Version -replace '^v', '')
                    $base = "https://github.com/$Repo/releases/download/$tag"
                }
                $url = "$base/$asset"
                $archive = Join-Path $work $asset
                $checksumFile = "$archive.sha256"
                if (Test-Path -LiteralPath $archive) {
                    Remove-Item -LiteralPath $archive -Force -ErrorAction SilentlyContinue
                }
                Start-Spinner "downloading $asset"
                try {
                    Save-RemoteFile -Uri $url -Path $archive -TimeoutSec 300
                }
                catch {
                    Stop-Spinner -Status "warn"
                    Write-Warn "release asset unavailable: $asset"
                    Write-Warn $_.Exception.Message
                    continue
                }
                $script:SpinnerMessage = "downloaded $asset"
                Stop-Spinner -Status "ok"

                $checksumMissing = $false
                $checksumError = ""
                Start-Spinner "verifying $asset"
                try {
                    Save-RemoteFile -Uri "$url.sha256" -Path $checksumFile -TimeoutSec 60
                }
                catch {
                    $checksumMissing = $true
                    $checksumError = $_.Exception.Message
                }
                if ($checksumMissing) {
                    Stop-Spinner -Status "warn"
                    Write-Warn "checksum unavailable for $asset; trying the next asset"
                    if ($checksumError) { Write-Warn $checksumError }
                    continue
                }
                else {
                    $expected = ""
                    try {
                        $expected = ([string](Get-Content -LiteralPath $checksumFile -TotalCount 1)).Trim()
                        $expected = ($expected -split '\s+')[0].ToLowerInvariant()
                    }
                    catch {
                        $expected = ""
                    }
                    $actual = (Get-FileHash -LiteralPath $archive -Algorithm SHA256).Hash.ToLowerInvariant()
                    if (-not $expected -or $expected -ne $actual) {
                        Stop-Spinner -Status "warn"
                        Write-Warn "checksum mismatch for $asset (expected $expected, got $actual); trying the next asset"
                        continue
                    }
                    $script:SpinnerMessage = "verified the SHA-256 of $asset"
                    Stop-Spinner -Status "ok"
                }

                $unpack = Join-Path $work ("unpack-" + [guid]::NewGuid().ToString("N"))
                try {
                    New-Item -ItemType Directory -Force -Path $unpack | Out-Null
                    $tarLog = Join-Path $work "tar.log"
                    Start-Spinner "unpacking $asset"
                    $tarResult = Invoke-NativeProcess -FilePath $tarPath `
                        -Arguments @("-xzf", $archive, "-C", $unpack) `
                        -LogPath $tarLog
                    if ($tarResult.ExitCode -ne 0) {
                        Stop-Spinner -Status "warn"
                        Write-Warn "could not unpack $asset"
                        Show-LogTail -Path $tarLog -Lines 10
                        continue
                    }
                    $router = Get-ChildItem -LiteralPath $unpack -Recurse -Filter "vaultorium.exe" -File |
                        Select-Object -First 1
                    $core = Get-ChildItem -LiteralPath $unpack -Recurse -Filter "vaultorium-core.exe" -File |
                        Select-Object -First 1
                    if (-not $router -or -not $core) {
                        Stop-Spinner -Status "warn"
                        Write-Warn "$asset does not contain vaultorium.exe and vaultorium-core.exe"
                        continue
                    }
                    Copy-Binaries -RouterSource $router.FullName -CoreSource $core.FullName
                    $script:InstalledVersion = $candidate
                    $script:InstalledFrom = "release $candidate ($triple)"
                    $script:SpinnerMessage = "installed vaultorium $candidate to $InstallDir"
                    Stop-Spinner -Status "ok"
                    return $true
                }
                finally {
                    if (Test-Path -LiteralPath $unpack) {
                        Remove-Item -LiteralPath $unpack -Recurse -Force -ErrorAction SilentlyContinue
                    }
                }
            }
        }
        return $false
    }
    finally {
        if (Test-Path -LiteralPath $work) {
            Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue
        }
    }
}

function Build-From-Source {
    $script:Step = "source build"
    if (-not (Test-Checkout)) {
        Stop-Install "a source build needs the Vaultorium checkout; run this script from the repository, or download an asset from $ReleasesUrl"
    }
    $cargoPath = Get-CommandPath "cargo"
    if (-not $cargoPath) {
        Stop-Install "a source build needs cargo; install Rust from https://rustup.rs, or download an asset from $ReleasesUrl"
    }
    $cargoArgs = @("build", "--locked", "--release", "-p", "vaultorium", "-p", "vaultorium-core")
    if ((Resolve-Semantic) -eq "1") { $cargoArgs += @("--features", "semantic") }
    $log = Join-Path $script:WorkDir "cargo.log"
    Start-Spinner "building from source (this can take several minutes)"
    $buildResult = Invoke-NativeProcess -FilePath $cargoPath `
        -Arguments $cargoArgs `
        -LogPath $log `
        -WorkingDirectory $RepoRoot
    $buildCode = $buildResult.ExitCode
    if ($buildCode -ne 0) {
        $script:SpinnerMessage = "source build failed"
        Stop-Spinner -Status "warn"
        Write-Warn "cargo build failed (exit $buildCode); last lines:"
        Show-LogTail -Path $log -Lines 20
        throw "cargo build failed; fix the errors above and rerun the installer"
    }
    $script:SpinnerMessage = "built the source binaries"
    Stop-Spinner -Status "ok"
    $target = Get-TargetDir
    $router = Join-Path $target "vaultorium.exe"
    $core = Join-Path $target "vaultorium-core.exe"
    if (-not (Test-Path -LiteralPath $router) -or -not (Test-Path -LiteralPath $core)) {
        Stop-Install "cargo build did not produce both binaries in $target"
    }
    Copy-Binaries -RouterSource $router -CoreSource $core
    $script:InstalledVersion = Get-WorkspaceVersion
    $script:InstalledFrom = "source build"
    Write-Status -Status "ok" -Message "installed the source build to $InstallDir"
}

function Install-Prebuilt {
    $script:Step = "install the prebuilt binaries"
    if ($BinDir) {
        $target = Resolve-PathArg -Path $BinDir
    }
    else {
        $target = Get-TargetDir
    }
    if (-not $target) {
        Stop-Install "-SkipBuild needs a source checkout with prebuilt binaries, or a release install; releases: $ReleasesUrl"
    }
    $router = Join-Path $target "vaultorium.exe"
    $core = Join-Path $target "vaultorium-core.exe"
    if (-not (Test-Path -LiteralPath $router) -or -not (Test-Path -LiteralPath $core)) {
        Stop-Install "-SkipBuild but $target does not hold vaultorium.exe and vaultorium-core.exe; releases: $ReleasesUrl"
    }
    Copy-Binaries -RouterSource $router -CoreSource $core
    if (-not $script:InstalledVersion) { $script:InstalledVersion = Get-WorkspaceVersion }
    $script:InstalledFrom = "prebuilt $target"
    Write-Status -Status "ok" -Message "installed the prebuilt binaries from $target"
}

# The script stays ASCII so Windows PowerShell 5.1 reads it identically on every
# code page. ANSI sequences are built from [char]27 and used only on hosts that
# process them; legacy conhost gets Write-Host colors instead.
$script:Interactive = Test-InteractiveConsole
$script:TermOk = ($env:TERM -ne "dumb")
$script:UseColor = $script:Interactive -and (-not $env:NO_COLOR) -and $script:TermOk -and (-not $env:VAULTORIUM_PLAIN)
$script:UseAnsi = $script:UseColor -and (Test-AnsiConsole)
$script:Animate = $script:Interactive -and $script:TermOk -and (-not $script:Quiet)

if ($Help) {
    Show-Usage
    exit 0
}

if (Test-UnicodeConsole) {
    # U+280B U+2819 U+2839 U+2838 U+283C U+2834 U+2826 U+2827 U+2807 U+280F
    $script:SpinnerFrames = -join @(
        [char]0x280B, [char]0x2819, [char]0x2839, [char]0x2838, [char]0x283C,
        [char]0x2834, [char]0x2826, [char]0x2827, [char]0x2807, [char]0x280F
    )
}
else {
    $script:SpinnerFrames = -join @('|', '/', '-', '\')
}

Write-Header "Vaultorium installer for Windows"

try {
    $script:Step = "check options"
    if (-not $Repo -or $Repo -notmatch '^[A-Za-z0-9._-]+/[A-Za-z0-9._-]+$') {
        Stop-Install "-Repo must look like owner/name, got: $Repo"
    }
    $ReleasesUrl = "https://github.com/$Repo/releases"
    if ($User -and $RegisterTask) {
        Write-Warn "-User leaves the logon task unregistered; ignoring -RegisterTask"
        $RegisterTask = $false
    }
    try {
        [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
    }
    catch {
        # Older hosts already negotiate TLS 1.2 or do not need the setting.
    }

    $script:Step = "detect the platform"
    $script:Triples = @(Get-ArchTriples)

    $script:Step = "resolve paths"
    if ($Prefix) { $InstallDir = $Prefix }
    $InstallDir = Resolve-PathArg -Path $InstallDir
    $ConfigDir = Resolve-PathArg -Path $ConfigDir
    $StateDir = Resolve-PathArg -Path $StateDir
    if (-not $InstallDir) { $InstallDir = Join-Path $HOME "Vaultorium\bin" }
    if (-not $ConfigDir) { $ConfigDir = Join-Path $HOME "Vaultorium\config" }
    if (-not $StateDir) { $StateDir = Join-Path $HOME "Vaultorium\state" }
    $Vault = Resolve-VaultPath -Requested $Vault
    $Config = Join-Path $ConfigDir "config.toml"
    $Token = Join-Path $ConfigDir "token"

    $script:WorkDir = Join-Path ([System.IO.Path]::GetTempPath()) ("vaultorium-install-" + [guid]::NewGuid().ToString("N"))
    New-Item -ItemType Directory -Force -Path $script:WorkDir | Out-Null

    # An upgrade keeps the existing config, so the summary should report the
    # public origin that config already serves.
    if (-not $PublicUrl -and (Test-Path -LiteralPath $Config)) {
        $match = [regex]::Match((Get-Content -LiteralPath $Config -Raw), '(?m)^\s*public_url\s*=\s*"([^"]*)"')
        if ($match.Success) { $PublicUrl = $match.Groups[1].Value }
    }

    if (Test-Path -LiteralPath $Vault -PathType Container) {
        Write-Status -Status "ok" -Message "vault: $Vault"
    }
    else {
        Write-Status -Status "ok" -Message "vault: $Vault (will be created)"
    }

    $script:Step = "check the semantic setting"
    $Semantic = Resolve-Semantic

    $script:Step = "install binaries"
    switch ($Channel) {
        "source" {
            if ($SkipBuild) { Install-Prebuilt } else { Build-From-Source }
        }
        "release" {
            if (-not (Install-Release)) {
                Stop-Install "-Channel release found no usable asset for $Repo on x86_64 Windows; releases: $ReleasesUrl. Use -Channel auto with a source checkout, or download an asset manually."
            }
        }
        "auto" {
            if (-not (Install-Release)) {
                Write-Warn "release install unavailable; falling back to a source build"
                if ($SkipBuild) {
                    Install-Prebuilt
                }
                elseif (-not (Test-Checkout)) {
                    Stop-Install "no release asset could be installed from $ReleasesUrl and this script is not running from a source checkout, so a source build is impossible. Download an asset manually from $ReleasesUrl, or clone the repository and run scripts\install.ps1 again."
                }
                elseif (-not (Get-CommandPath "cargo")) {
                    Stop-Install "no release asset could be installed from $ReleasesUrl and cargo is not installed, so the source build cannot run. Install Rust from https://rustup.rs and rerun this script, or download an asset manually from $ReleasesUrl."
                }
                else {
                    Build-From-Source
                }
            }
        }
    }

    $Router = Join-Path $InstallDir "vaultorium.exe"
    $Core = Join-Path $InstallDir "vaultorium-core.exe"
    if (-not (Test-Path -LiteralPath $Router)) { Stop-Install "missing $Router after install" }
    if (-not (Test-Path -LiteralPath $Core)) { Stop-Install "missing $Core after install" }

    $script:Step = "prepare directories"
    New-Item -ItemType Directory -Force -Path $ConfigDir, $StateDir | Out-Null
    if (-not (Test-Path -LiteralPath $Vault)) {
        New-Item -ItemType Directory -Force -Path $Vault | Out-Null
        Write-Step "created vault at $Vault"
    }

    $script:Step = "write the configuration"
    if (-not (Test-Path -LiteralPath $Config)) {
        Start-Spinner "writing $Config"
        $initLog = Join-Path $script:WorkDir "init.log"
        $init = @(
            "--config", $Config, "init",
            "--vault", $Vault,
            "--alias", $Alias,
            "--bind", $Bind,
            "--state-dir", $StateDir,
            "--token-file", $Token,
            "--core-bin", $Core
        )
        if ($PublicUrl) { $init += @("--public-url", $PublicUrl) }
        if ($Semantic -eq "1") { $init += @("--semantic") }
        $initResult = Invoke-NativeProcess -FilePath $Router -Arguments $init -LogPath $initLog
        $initCode = $initResult.ExitCode
        if ($initCode -ne 0) {
            Stop-Spinner -Status "warn"
            Write-Warn "vaultorium init failed (exit $initCode); last lines:"
            Show-LogTail -Path $initLog -Lines 20
            throw "vaultorium init failed; the output above names the cause"
        }
        $script:SpinnerMessage = "wrote $Config"
        Stop-Spinner -Status "ok"
    }
    else {
        Write-Status -Status "ok" -Message "kept the existing config and token (upgrade)"
    }

    $script:Step = "run doctor"
    Start-Spinner "running doctor"
    $doctorLog = Join-Path $script:WorkDir "doctor.log"
    $doctorResult = Invoke-NativeProcess -FilePath $Router `
        -Arguments @("--config", $Config, "doctor") `
        -LogPath $doctorLog
    $doctorCode = $doctorResult.ExitCode
    if ($doctorCode -ne 0) {
        Stop-Spinner -Status "warn"
        Write-Warn "doctor reported a failure (exit $doctorCode); last lines:"
        Show-LogTail -Path $doctorLog -Lines 30
        throw "doctor failed; fix the checks above and rerun the installer"
    }
    $script:SpinnerMessage = "doctor passed"
    Stop-Spinner -Status "ok"

    $claudeDir = ""
    if ($env:APPDATA) { $claudeDir = Join-Path $env:APPDATA "Claude" }
    if (-not $script:NoConnect -and $claudeDir -and (Test-Path -LiteralPath $claudeDir -PathType Container)) {
        $script:Step = "connect Claude Desktop"
        Start-Spinner "connecting Claude Desktop"
        $connectLog = Join-Path $script:WorkDir "connect.log"
        $connectResult = Invoke-NativeProcess -FilePath $Router `
            -Arguments @("--config", $Config, "connect", "claude-desktop", "--write") `
            -LogPath $connectLog
        $connectCode = $connectResult.ExitCode
        if ($connectCode -eq 0) {
            $script:SpinnerMessage = "connected Claude Desktop; restart it to load the server"
            Stop-Spinner -Status "ok"
        }
        else {
            Stop-Spinner -Status "warn"
            Write-Warn "Claude Desktop setup failed (exit $connectCode); run this manually:"
            Write-Host "  & `"$Router`" --config `"$Config`" connect claude-desktop --write"
            Show-LogTail -Path $connectLog -Lines 12
        }
    }

    if ($RegisterTask) {
        $script:Step = "register the logon task"
        Start-Spinner "registering the logon task"
        $action = New-ScheduledTaskAction -Execute $Router -Argument "--config `"$Config`" serve"
        $trigger = New-ScheduledTaskTrigger -AtLogOn
        $principal = New-ScheduledTaskPrincipal -UserId $env:USERNAME -LogonType Interactive -RunLevel Limited
        Register-ScheduledTask -TaskName "Vaultorium" -Action $action -Trigger $trigger -Principal $principal -Force | Out-Null
        $script:SpinnerMessage = "registered the logon task: Vaultorium"
        Stop-Spinner -Status "ok"
    }

    $script:Step = "check for updates"
    $updateLine = Get-UpdateLine -RouterPath $Router

    $script:Step = "print the summary"
    Write-Host ""
    Write-Host "Vaultorium installed for $env:USERNAME."
    Write-Host "  Router   : $Router"
    Write-Host "  Core     : $Core"
    Write-Host "  Config   : $Config"
    Write-Host "  Token    : $Token"
    Write-Host "  Vault    : $Vault (alias: $Alias)"
    Write-Host "  State    : $StateDir"
    Write-Host "  Bind     : $Bind"
    if ($PublicUrl) {
        Write-Host "  Public   : $PublicUrl"
    }
    else {
        Write-Host "  Public   : not configured; Claude Desktop works without it"
    }
    Write-Host "  Source   : $script:InstalledFrom"
    if ($Semantic -eq "1") {
        Write-Host "  Semantic : enabled"
    }
    else {
        Write-Host "  Semantic : disabled"
    }
    Write-Host ""
    Write-Host "Start the server:"
    Write-Host "  & `"$Router`" --config `"$Config`" serve"
    Write-Host ""

    $pathEntries = $env:Path -split ';'
    if ($pathEntries -notcontains $InstallDir) {
        Write-Host "Add $InstallDir to PATH to run vaultorium from any shell:"
        Write-Host "  [Environment]::SetEnvironmentVariable('Path', `"$InstallDir;`$env:Path`", 'User')"
        Write-Host ""
    }

    Write-Host "ChatGPT (remote MCP, OAuth):"
    if ($PublicUrl) {
        Write-Host "  URL: $($PublicUrl.TrimEnd('/'))/mcp"
    }
    else {
        Write-Host "  needs an HTTPS origin; rerun with -PublicUrl https://your-host"
    }
    Write-Host "  & `"$Router`" --config `"$Config`" connect chatgpt"
    Write-Host ""
    Write-Host "From a source checkout:"
    Write-Host "  .\scripts\install.ps1 -Channel source"
    Write-Host ""
    Write-Host $updateLine
}
catch {
    Stop-Spinner -Status "warn"
    $message = $_.Exception.Message
    if (-not $message) { $message = [string]$_ }
    [Console]::Error.WriteLine("[install] error: $($script:Step): $message")
    $script:Failed = $true
}
finally {
    Stop-Spinner
    if ($script:WorkDir -and (Test-Path -LiteralPath $script:WorkDir)) {
        Remove-Item -LiteralPath $script:WorkDir -Recurse -Force -ErrorAction SilentlyContinue
    }
}

if ($script:Failed) { exit 1 }
$global:LASTEXITCODE = 0
