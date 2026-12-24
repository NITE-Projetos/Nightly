$ErrorActionPreference = "Stop"

$RepoRoot = Split-Path -Parent $PSScriptRoot
Set-Location $RepoRoot

Write-Host "[dev] Ensuring PostgreSQL database is ready..."
& pwsh -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot "dev-db.ps1")

$LocalBin = Join-Path $RepoRoot ".dev\bin"
if (Test-Path $LocalBin) {
    $env:PATH = "$LocalBin;$env:PATH"
}

Write-Host "[dev] Starting Nightly API (127.0.0.1:3001), Worker, and Web (127.0.0.1:3000)..."
$api = Start-Process -FilePath "cargo" -ArgumentList "run -p nightly-api" -PassThru -NoNewWindow
$worker = Start-Process -FilePath "cargo" -ArgumentList "run -p nightly-worker" -PassThru -NoNewWindow
$web = Start-Process -FilePath "pnpm" -ArgumentList "--dir apps/web dev" -PassThru -NoNewWindow

Write-Host "[dev] Press Ctrl+C to stop all services."
try {
    Wait-Process -Id $api.Id, $worker.Id, $web.Id
} finally {
    foreach ($p in @($api, $worker, $web)) {
        if ($p -and -not $p.HasExited) {
            Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue
        }
    }
}
