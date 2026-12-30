# Run from an x64 Visual Studio Developer PowerShell with cl.exe on PATH.
param(
    [string]$LegacySource = (Join-Path $PSScriptRoot '../../../../LittleDOS')
)

$ErrorActionPreference = 'Stop'
$legacy = (Resolve-Path -LiteralPath $LegacySource).Path
$cSource = Join-Path $legacy 'work-packets/WP-36-paired-sim/snapshot/littlefs'
$wp42 = Join-Path $legacy 'work-packets/WP-42-recovery/equal-read.VoD1U3ty/post/fixture.img'
$backup = Join-Path $legacy 'development/0.90/physical-kab/restored-readback.k65bk1'
$workspace = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '../../..')).Path
$output = Join-Path $workspace 'target/littledors-c-oracle'
New-Item -ItemType Directory -Path $output -Force | Out-Null

Push-Location $output
try {
    & cl.exe /nologo /std:c11 /O2 /W3 /wd4146 /D_CRT_SECURE_NO_WARNINGS `
        /DLFS_NO_DEBUG /DLFS_NO_WARN /DLFS_NO_ERROR "/I$cSource" /Fe:oracle.exe `
        (Join-Path $PSScriptRoot 'c-oracle.c') (Join-Path $cSource 'lfs.c') (Join-Path $cSource 'lfs_util.c')
    if ($LASTEXITCODE -ne 0) { throw "C oracle failed to build: $LASTEXITCODE" }
} finally {
    Pop-Location
}

$savedSource = $env:LITTLEDOS_SOURCE
$savedOracle = $env:LITTLEDOS_C_ORACLE
$savedImage = $env:LITTLEDOS_C_IMAGE
Push-Location $workspace
try {
    $env:LITTLEDOS_SOURCE = $legacy
    $env:LITTLEDOS_C_ORACLE = Join-Path $output 'oracle.exe'
    $env:LITTLEDOS_C_IMAGE = $backup
    cargo test --locked -p littledors-storage --test fixture -- --ignored --nocapture
    if ($LASTEXITCODE -ne 0) { throw "Physical-backup or WP-42 asset test failed: $LASTEXITCODE" }

    $env:LITTLEDOS_C_IMAGE = $wp42
    cargo test --locked -p littledors-storage --test fixture -- --ignored --nocapture
    if ($LASTEXITCODE -ne 0) { throw "WP-42 C read/write comparison failed: $LASTEXITCODE" }
} finally {
    $env:LITTLEDOS_SOURCE = $savedSource
    $env:LITTLEDOS_C_ORACLE = $savedOracle
    $env:LITTLEDOS_C_IMAGE = $savedImage
    Pop-Location
}
