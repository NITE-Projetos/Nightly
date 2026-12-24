$ErrorActionPreference = "Stop"

$RepoRoot = Split-Path -Parent $PSScriptRoot
Set-Location $RepoRoot

Write-Host "[dev] Ensuring PostgreSQL database is ready..."
& pwsh -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot "dev-db.ps1")

Write-Host "[dev] Ensuring OpenTofu binary and Delivery 2 env keys are ready..."
& pwsh -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot "dev-infra.ps1")

$LocalBin = Join-Path $RepoRoot ".dev\bin"
if (Test-Path $LocalBin) {
    $env:PATH = "$LocalBin;$env:PATH"
}

Write-Host "[dev] Stopping any previous nightly-api / nightly-worker instances..."
Get-Process nightly-api, nightly-worker -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
Start-Sleep -Milliseconds 300

Write-Host "[dev] Building Nightly API and Worker..."
& cargo build --bins
if ($LASTEXITCODE -ne 0) {
    throw "cargo build --bins failed with exit code $LASTEXITCODE"
}

Write-Host "[dev] Starting Nightly API (127.0.0.1:3001), Worker, and Web (127.0.0.1:3000)..."
$api = Start-Process -FilePath (Join-Path $RepoRoot "target\debug\nightly-api.exe") -PassThru -NoNewWindow
$worker = Start-Process -FilePath (Join-Path $RepoRoot "target\debug\nightly-worker.exe") -PassThru -NoNewWindow

$web = $null
$webListening = Test-NetConnection -ComputerName 127.0.0.1 -Port 3000 -InformationLevel Quiet -WarningAction SilentlyContinue
if ($webListening) {
    Write-Host "[dev] Frontend already listening on http://127.0.0.1:3000 (skipping duplicate spawn)."
} else {
    $web = Start-Process -FilePath "pnpm" -ArgumentList "--dir apps/web dev" -PassThru -NoNewWindow
}

Write-Host "[dev] Press Ctrl+C to stop services started by this script."
try {
    $procs = @($api, $worker) + $(if ($web) { @($web) } else { @() })
    Wait-Process -Id ($procs | ForEach-Object { $_.Id })
} finally {
    foreach ($p in @($api, $worker, $web)) {
        if ($p -and -not $p.HasExited) {
            Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue
        }
    }
}
