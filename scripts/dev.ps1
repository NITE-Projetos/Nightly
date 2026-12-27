$ErrorActionPreference = "Stop"

$RepoRoot = Split-Path -Parent $PSScriptRoot
Set-Location $RepoRoot

Write-Host "[dev] Ensuring PostgreSQL database is ready..."
& pwsh -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot "dev-db.ps1")
if ($LASTEXITCODE -ne 0) {
    throw "dev-db.ps1 failed with exit code $LASTEXITCODE; API, worker, and web were not started."
}

Write-Host "[dev] Ensuring OpenTofu binary and Delivery 2 env keys are ready..."
& pwsh -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot "dev-infra.ps1")
if ($LASTEXITCODE -ne 0) {
    throw "dev-infra.ps1 failed with exit code $LASTEXITCODE."
}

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

Write-Host "[dev] Checking database migrations before starting services..."
& (Join-Path $RepoRoot "target\debug\nightly-api.exe") --migrate-only
if ($LASTEXITCODE -ne 0) {
    throw "[dev] Database migration failed with exit code $LASTEXITCODE. API, worker, and web were not started."
}

Write-Host "[dev] Starting Nightly API (127.0.0.1:3001), Worker, and Web (127.0.0.1:3000)..."
$api = Start-Process -FilePath (Join-Path $RepoRoot "target\debug\nightly-api.exe") -PassThru -NoNewWindow
$worker = Start-Process -FilePath (Join-Path $RepoRoot "target\debug\nightly-worker.exe") -PassThru -NoNewWindow

$web = $null
$webListening = Test-NetConnection -ComputerName 127.0.0.1 -Port 3000 -InformationLevel Quiet -WarningAction SilentlyContinue
if ($webListening) {
    Write-Host "[dev] Frontend already listening on http://localhost:3000 (skipping duplicate spawn)."
} else {
    if (-not (Get-Command "pnpm" -ErrorAction SilentlyContinue)) {
        throw "pnpm was not found on PATH. Install/enable pnpm, then run scripts/dev.ps1 again."
    }
    # On Windows pnpm is commonly a .ps1/.cmd shim. Start-Process cannot launch
    # those shims directly as Win32 applications, so resolve it in a child pwsh.
    $web = Start-Process -FilePath "pwsh" -ArgumentList @(
        "-NoProfile",
        "-Command",
        "pnpm --dir apps/web dev"
    ) -PassThru -NoNewWindow
}

Write-Host "[dev] Open http://localhost:3000/login for Microsoft sign-in."
Write-Host "[dev] Press Ctrl+C to stop services started by this script."
try {
    while ($true) {
        foreach ($entry in @(@{ Name = 'API'; Process = $api }, @{ Name = 'Worker'; Process = $worker }, @{ Name = 'Web'; Process = $web })) {
            $process = $entry.Process
            if (-not $process) { continue }
            $process.Refresh()
            if ($process.HasExited) {
                throw "[dev] $($entry.Name) exited with code $($process.ExitCode). Check the output above."
            }
        }
        Start-Sleep -Seconds 1
    }
} finally {
    foreach ($p in @($api, $worker, $web)) {
        if ($p -and -not $p.HasExited) {
            Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue
        }
    }
}
