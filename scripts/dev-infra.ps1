$ErrorActionPreference = "Stop"

$RepoRoot = Split-Path -Parent $PSScriptRoot
$DevDir = Join-Path $RepoRoot ".dev"
$BinDir = Join-Path $DevDir "bin"
$EnvFile = Join-Path $RepoRoot ".env"

New-Item -ItemType Directory -Force -Path $BinDir | Out-Null

# 1. Download OpenTofu (tofu.exe) into .dev/bin (no Admin required)
$TofuExe = Join-Path $BinDir "tofu.exe"
if (-not (Test-Path $TofuExe)) {
    Write-Host "[dev-infra] Downloading OpenTofu Windows binary..."
    $releaseUrl = "https://github.com/opentofu/opentofu/releases/download/v1.9.1/tofu_1.9.1_windows_amd64.zip"
    try {
        $latest = Invoke-RestMethod -Uri "https://api.github.com/repos/opentofu/opentofu/releases/latest" -Headers @{ "User-Agent" = "Nightly-Dev-Setup" } -TimeoutSec 15
        $asset = $latest.assets | Where-Object { $_.name -match "windows_amd64\.zip$" -and $_.name -notmatch "sha256" } | Select-Object -First 1
        if ($asset -and $asset.browser_download_url) {
            $releaseUrl = $asset.browser_download_url
        }
    } catch {
        Write-Host "[dev-infra] GitHub latest lookup failed; using fallback v1.9.1."
    }

    $zipPath = Join-Path $DevDir "tofu.zip"
    $extractDir = Join-Path $DevDir "tofu-extract"
    Invoke-WebRequest -Uri $releaseUrl -OutFile $zipPath -UseBasicParsing
    if (Test-Path $extractDir) { Remove-Item -Recurse -Force $extractDir }
    Expand-Archive -Path $zipPath -DestinationPath $extractDir -Force
    Copy-Item -Path (Join-Path $extractDir "tofu.exe") -Destination $TofuExe -Force
    Remove-Item -Force $zipPath
    Remove-Item -Recurse -Force $extractDir
    Write-Host "[dev-infra] Installed OpenTofu at $TofuExe"
} else {
    Write-Host "[dev-infra] OpenTofu already installed at $TofuExe"
}

# 2. Ensure Delivery 2 keys exist in .env without overwriting existing values or printing secrets
if (-not (Test-Path $EnvFile)) {
    Copy-Item (Join-Path $RepoRoot ".env.example") $EnvFile
}

$envText = Get-Content $EnvFile -Raw
$defaults = [ordered]@{
    "PROXMOX_PROVISION_TOKEN_ID"     = "nightly-prov@pve!opentofu"
    "PROXMOX_PROVISION_TOKEN_SECRET" = ""
    "TOFU_BIN"                       = ".dev/bin/tofu.exe"
    "TOFU_WORK_DIR"                  = ".dev/tofu-workspaces"
    "TOFU_MODULES_DIR"               = "infra/tofu/modules"
    "TOFU_STATE_BACKEND"             = "pg"
    "TOFU_PG_SCHEMA"                 = "nightly_tofu_state"
    "S3_ENDPOINT"                    = ""
    "S3_BUCKET"                      = "nite-platform-state"
    "S3_REGION"                      = "us-east-1"
    "S3_ACCESS_KEY"                  = ""
    "S3_SECRET_KEY"                  = ""
}

$modified = $false
foreach ($kv in $defaults.GetEnumerator()) {
    $pattern = "(?m)^" + [regex]::Escape($kv.Key) + "="
    if (-not [regex]::IsMatch($envText, $pattern)) {
        $envText = $envText.TrimEnd() + "`n$($kv.Key)=$($kv.Value)`n"
        $modified = $true
    }
}

if ($modified) {
    [System.IO.File]::WriteAllText($EnvFile, $envText, [System.Text.UTF8Encoding]::new($false))
    Write-Host "[dev-infra] Added missing Delivery 2 / OpenTofu keys to .env (existing values preserved)."
}

& $TofuExe version
