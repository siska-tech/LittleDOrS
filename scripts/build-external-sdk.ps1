param(
    [Parameter(Mandatory)][string]$Destination,
    [Parameter(Mandatory)][string]$Packer
)
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot -Parent
$packerPath = (Resolve-Path -LiteralPath $Packer).Path
if (Test-Path -LiteralPath $Destination) { throw 'Destination already exists.' }
$project = New-Item -ItemType Directory -Path $Destination
$template = Join-Path $root 'sdk/template'
foreach ($item in Get-ChildItem -Force -LiteralPath $template) {
    Copy-Item -Recurse -LiteralPath $item.FullName -Destination $project.FullName
}
$abi = New-Item -ItemType Directory -Path (Join-Path $project.FullName 'abi')
$binary = New-Item -ItemType Directory -Path (Join-Path $project.FullName 'tools')
Copy-Item -LiteralPath (Join-Path $root 'crates/littledors-sdk/Cargo.toml') -Destination $abi.FullName
Copy-Item -LiteralPath (Join-Path $root 'crates/littledors-sdk/UNICODE-LICENSE.txt') -Destination $abi.FullName
Copy-Item -Recurse -LiteralPath (Join-Path $root 'crates/littledors-sdk/src') -Destination $abi.FullName
Copy-Item -LiteralPath (Join-Path $root 'rust-toolchain.toml') -Destination $project.FullName
foreach ($reference in 'docs/API.md', 'docs/XAP-XSV.md') {
    Copy-Item -LiteralPath (Join-Path $root $reference) -Destination $project.FullName
}
$name = if ($IsWindows) { 'littledors-pack.exe' } else { 'littledors-pack' }
Copy-Item -LiteralPath $packerPath -Destination (Join-Path $binary.FullName $name)
if (!$IsWindows) {
    chmod +x (Join-Path $binary.FullName $name)
    if ($LASTEXITCODE -ne 0) { throw 'Could not set executable mode on the packer.' }
}
Write-Output $project.FullName
