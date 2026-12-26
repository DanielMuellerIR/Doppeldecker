<#
.SYNOPSIS
Startet Doppeldecker unter Windows in einer markierten Wegwerf-Sandbox.

.DESCRIPTION
Entspricht dem Vertrag von tools/run-test-sandbox.sh: Erzeugt einen isolierten
Testbereich unter %TEMP% mit der Markerdatei .doppeldecker-test-sandbox sowie
getrennten quelle\- und ziel\-Ordnern. Setzt DOPPELDECKER_SANDBOX und
DOPPELDECKER_TEST_COPY_DELAY_MS=5, damit GUI-Schreibtests niemals Nutzerdaten
oder die echte Konfiguration berühren.
#>
[CmdletBinding()]
param(
    [switch]$Prepare,
    [switch]$Release,
    [switch]$Installed,
    [string]$Binary = "",
    [string]$Reuse = "",
    [switch]$Help
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

if ($Help) {
    Write-Host "Verwendung: .\tools\run-test-sandbox.ps1 -Prepare"
    Write-Host "Verwendung: .\tools\run-test-sandbox.ps1 [-Release|-Installed|-Binary <Programm>] [-Reuse <Testbereich>]"
    Write-Host "  -Prepare   Markierten Testbereich anlegen und nur den Pfad ausgeben"
    Write-Host "  -Release   Gebautes Windows-Release-Binary (target\release\doppeldecker.exe) starten"
    Write-Host "  -Installed Installierte Doppeldecker.exe aus dem Benutzer-/Programmordner starten"
    Write-Host "  -Binary    Konkretes fertiges Programm unverändert starten"
    Write-Host "  -Reuse     Vorhandenen markierten Testbereich für Recovery erneut öffnen"
    exit 0
}

$modeCount = @($Release.IsPresent, $Installed.IsPresent, (-not [string]::IsNullOrWhiteSpace($Binary))).Where({ $_ }).Count
if ($modeCount -gt 1) {
    [Console]::Error.WriteLine("-Release, -Installed und -Binary schließen einander aus.")
    exit 2
}

$scriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$projectDir = Split-Path -Parent $scriptDir

if (-not [string]::IsNullOrWhiteSpace($Binary)) {
    if (-not (Test-Path -LiteralPath $Binary -PathType Leaf)) {
        [Console]::Error.WriteLine("Angegebenes Programm fehlt: $Binary")
        exit 2
    }
    $Binary = (Resolve-Path -LiteralPath $Binary).Path
}

if (-not [string]::IsNullOrWhiteSpace($Reuse)) {
    if (-not (Test-Path -LiteralPath $Reuse -PathType Container)) {
        [Console]::Error.WriteLine("Testbereich existiert nicht oder ist kein Ordner.")
        exit 2
    }
    $sandbox = (Resolve-Path -LiteralPath $Reuse).Path
    $markerPath = Join-Path $sandbox ".doppeldecker-test-sandbox"
    $quellePath = Join-Path $sandbox "quelle"
    $zielPath = Join-Path $sandbox "ziel"
    if (-not (Test-Path -LiteralPath $markerPath -PathType Leaf) -or
        -not (Test-Path -LiteralPath $quellePath -PathType Container) -or
        -not (Test-Path -LiteralPath $zielPath -PathType Container)) {
        [Console]::Error.WriteLine("Wiederanlauf verlangt Marker sowie quelle\ und ziel\.")
        exit 2
    }
} else {
    $tempBase = [System.IO.Path]::GetTempPath()
    $suffix = [System.Guid]::NewGuid().ToString("N").Substring(0, 10)
    $sandbox = Join-Path $tempBase "doppeldecker-test.$suffix"
    $null = New-Item -ItemType Directory -Path $sandbox -Force
    $null = New-Item -ItemType Directory -Path (Join-Path $sandbox "quelle") -Force
    $null = New-Item -ItemType Directory -Path (Join-Path $sandbox "ziel") -Force
    $utf8NoBom = New-Object System.Text.UTF8Encoding($false)
    [System.IO.File]::WriteAllText((Join-Path $sandbox ".doppeldecker-test-sandbox"), "DOPPELDECKER TEST SANDBOX`n", $utf8NoBom)
    $sandbox = (Resolve-Path -LiteralPath $sandbox).Path
}

if ($Prepare) {
    Write-Output $sandbox
    exit 0
}

Write-Host "Doppeldecker-Testbereich:"
Write-Host $sandbox
Write-Host ""

$previousSandbox = $env:DOPPELDECKER_SANDBOX
$previousDelay = $env:DOPPELDECKER_TEST_COPY_DELAY_MS

try {
    $env:DOPPELDECKER_SANDBOX = $sandbox
    $env:DOPPELDECKER_TEST_COPY_DELAY_MS = "5"
    Push-Location $projectDir
    try {
        if ($Installed) {
            $candidates = @(
                (Join-Path $env:LOCALAPPDATA "Programs\Doppeldecker\Doppeldecker.exe"),
                (Join-Path $env:LOCALAPPDATA "Doppeldecker\Doppeldecker.exe"),
                (Join-Path $env:ProgramFiles "Doppeldecker\Doppeldecker.exe")
            ) | Where-Object { -not [string]::IsNullOrWhiteSpace($_) }
            $installedExe = $candidates | Where-Object { Test-Path -LiteralPath $_ -PathType Leaf } | Select-Object -First 1
            if (-not $installedExe) {
                [Console]::Error.WriteLine("Installiertes Doppeldecker-Programm wurde nicht gefunden.")
                exit 1
            }
            & $installedExe
            exit $LASTEXITCODE
        } elseif ($Release) {
            $releaseExe = Join-Path $projectDir "target\release\doppeldecker.exe"
            if (-not (Test-Path -LiteralPath $releaseExe -PathType Leaf)) {
                [Console]::Error.WriteLine("Release-Binary fehlt: $releaseExe")
                exit 1
            }
            & $releaseExe
            exit $LASTEXITCODE
        } elseif (-not [string]::IsNullOrWhiteSpace($Binary)) {
            & $Binary
            exit $LASTEXITCODE
        } else {
            & cargo run -p doppeldecker
            exit $LASTEXITCODE
        }
    } finally {
        Pop-Location
    }
} finally {
    if ($null -eq $previousSandbox) {
        Remove-Item Env:DOPPELDECKER_SANDBOX -ErrorAction SilentlyContinue
    } else {
        $env:DOPPELDECKER_SANDBOX = $previousSandbox
    }
    if ($null -eq $previousDelay) {
        Remove-Item Env:DOPPELDECKER_TEST_COPY_DELAY_MS -ErrorAction SilentlyContinue
    } else {
        $env:DOPPELDECKER_TEST_COPY_DELAY_MS = $previousDelay
    }
    Write-Host ""
    Write-Host "Testbereich für Ergebnisprüfung und Wiederanlauf:"
    Write-Host $sandbox
}
