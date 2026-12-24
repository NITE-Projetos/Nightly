$ErrorActionPreference = "Stop"

$RepoRoot = Split-Path -Parent $PSScriptRoot
$EnvFile = Join-Path $RepoRoot ".env"

if (Test-Path $EnvFile) {
    Get-Content $EnvFile | ForEach-Object {
        $line = $_.Trim()
        if (-not $line -or $line.StartsWith("#")) { return }
        $idx = $line.IndexOf("=")
        if ($idx -lt 1) { return }
        $key = $line.Substring(0, $idx).Trim()
        $val = $line.Substring($idx + 1).Trim().Trim('"').Trim("'")
        if (-not (Test-Path "Env:$key")) {
            Set-Item -Path "Env:$key" -Value $val
        }
    }
}

$DbUrl = $env:DATABASE_URL
if (-not $DbUrl) {
    $DbUrl = "postgres://nightly@127.0.0.1:5433/nightly"
}

$PgBin = "C:\Program Files\PostgreSQL\18\bin"
$Psql = Join-Path $PgBin "psql.exe"
$InitDb = Join-Path $PgBin "initdb.exe"
$PgCtl = Join-Path $PgBin "pg_ctl.exe"

if (-not (Test-Path $Psql)) {
    throw "PostgreSQL 18 binaries not found at $PgBin"
}

function Test-DbConnection([string]$url) {
    $env:PGCONNECT_TIMEOUT = "3"
    & $Psql $url -w -c "SELECT 1;" 1>$null 2>$null
    return ($LASTEXITCODE -eq 0)
}

# 1. If configured DATABASE_URL already connects (e.g. Windows service on 5432 or already-started 5433), use it directly.
if (Test-DbConnection $DbUrl) {
    Write-Host "[dev-db] PostgreSQL reachable via configured DATABASE_URL."
    exit 0
}

# 2. Fall back to initializing/starting user-space PostgreSQL 18 on port 5433 ONLY if DATABASE_URL points to port 5433.
if ($DbUrl -notmatch ":5433/") {
    throw "[dev-db] Could not connect to configured DATABASE_URL ($DbUrl). Check credentials or set DATABASE_URL=postgres://nightly@127.0.0.1:5433/nightly."
}

$DevDir = Join-Path $RepoRoot ".dev"
$PgData = Join-Path $DevDir "pgdata"
$PgLog = Join-Path $DevDir "postgres-5433.log"
New-Item -ItemType Directory -Force -Path $DevDir | Out-Null

if (-not (Test-Path (Join-Path $PgData "PG_VERSION"))) {
    Write-Host "[dev-db] Initializing user-space PostgreSQL 18 cluster in .dev/pgdata (port 5433)..."
    & $InitDb -D $PgData -U nightly -A trust --encoding=UTF8 --no-locale
    if ($LASTEXITCODE -ne 0) {
        throw "initdb failed with exit code $LASTEXITCODE"
    }
}

$PortListener = Get-NetTCPConnection -LocalPort 5433 -State Listen -ErrorAction SilentlyContinue |
    Select-Object -First 1
if ($PortListener) {
    & (Join-Path $PgBin "pg_isready.exe") -h 127.0.0.1 -p 5433 -t 2 1>$null 2>$null
    if ($LASTEXITCODE -ne 0) {
        throw "[dev-db] Port 5433 is held by PID $($PortListener.OwningProcess), but PostgreSQL is not responding. No process was stopped. Inspect that process or restart the stale local PostgreSQL instance, then retry."
    }
}

$PgStatus = & $PgCtl -D $PgData status 2>&1
if ($LASTEXITCODE -ne 0) {
    Write-Host "[dev-db] Starting user-space PostgreSQL 18 on 127.0.0.1:5433..."
    & $PgCtl -D $PgData -l $PgLog -o "-p 5433 -h 127.0.0.1" -w -t 30 start
    $PgCtlExitCode = $LASTEXITCODE
    if ($PgCtlExitCode -ne 0) {
        $listener = Get-NetTCPConnection -LocalPort 5433 -State Listen -ErrorAction SilentlyContinue |
            Select-Object -First 1
        if ($listener) {
            & (Join-Path $PgBin "pg_isready.exe") -h 127.0.0.1 -p 5433 -t 2 1>$null 2>$null
            if ($LASTEXITCODE -ne 0) {
                throw "[dev-db] Port 5433 is held by PID $($listener.OwningProcess), but PostgreSQL is not responding. No process was stopped. Inspect that process or restart the stale local PostgreSQL instance, then retry. See $PgLog"
            }
        }
        throw "pg_ctl start failed with exit code $PgCtlExitCode. See $PgLog"
    }
}

$DbReady = $false
# Wait for readiness instead of allowing API/worker to start against a dead database.
for ($i = 0; $i -lt 15; $i++) {
    & $Psql "postgres://nightly@127.0.0.1:5433/postgres" -w -c "SELECT 1;" 1>$null 2>$null
    if ($LASTEXITCODE -eq 0) {
        $DbReady = $true
        break
    }
    Start-Sleep -Seconds 1
}
if (-not $DbReady) {
    throw "[dev-db] PostgreSQL did not become ready on 127.0.0.1:5433. See $PgLog"
}

foreach ($db in @("nightly", "nightly_test")) {
    $exists = & $Psql "postgres://nightly@127.0.0.1:5433/postgres" -tAc "SELECT 1 FROM pg_database WHERE datname='$db';"
    if (("$exists").Trim() -ne "1") {
        Write-Host "[dev-db] Creating database '$db'..."
        & $Psql "postgres://nightly@127.0.0.1:5433/postgres" -c "CREATE DATABASE $db OWNER nightly;"
        if ($LASTEXITCODE -ne 0) {
            throw "Failed creating database $db"
        }
    }
}

Write-Host "[dev-db] Ready: postgres://nightly@127.0.0.1:5433/nightly (and nightly_test)."
