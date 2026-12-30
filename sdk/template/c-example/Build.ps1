param(
    [string]$Compiler = 'arm-none-eabi-gcc',
    [ValidateSet('app', 'service')][string]$Kind = 'app',
    [ValidateSet("raw", "lz4", "auto")][string]$Hybrid,
    [switch]$Xip,
    [switch]$Terminal,
    [switch]$Device,
    [switch]$Display
)

$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
if ($Xip -and $Hybrid) { throw "Choose XIP or Hybrid." }
Push-Location $PSScriptRoot
try {
    New-Item -ItemType Directory -Force ../target | Out-Null
    $isService = $Kind -eq 'service'
    $base = if ($isService) { '0x2002c000' } else { '0x20030000' }
    if (($Device -or $Terminal -or $Display) -and $isService) { throw 'The fixture requires a C app.' }
    if (@($Device, $Terminal, $Display).Where({ $_ }).Count -gt 1) { throw 'Choose one C fixture.' }
    $source = if ($Terminal) { 'terminal.c' } elseif ($Device) { 'device.c' } elseif ($Display) { 'display.c' } else { 'hello.c' }
    $stem = if ($Terminal) { 'TERMC.XAP' } elseif ($Device) { 'DEVICEC.XAP' } elseif ($Display) { 'DISPLAYC.XAP' } elseif ($isService) { 'EXTERNALC.XSV' } else { 'HELLOC.XAP' }
    $flags = @(
        '-mcpu=cortex-m0plus', '-mthumb', '-Os', '-std=c11', '-Wall', '-Wextra',
        '-Werror', '-ffreestanding', '-ffunction-sections', '-fdata-sections',
        '-nostdlib', '-Wl,--gc-sections', "-Wl,--defsym=MODULE_BASE=$base"
    )
    if ($Terminal -or $Display) { $flags += '-fno-jump-tables' }
    if ($isService) { $flags += '-DEXTERNAL_SERVICE' }
    if ($Hybrid) { $flags += "-DHYBRID_RUNTIME" }
    if ($Xip -or $Hybrid) {
        $code = if ($isService) { '0x10340040' } else { '0x10200040' }
        $flags += "-Wl,--defsym=XIP_CODE=$code"
    }
    & $Compiler @flags "-Wl,-T,../module.x" -o ../target/hello-c.elf $source
    $packer = if ($IsWindows) { '../tools/littledors-pack.exe' } else { '../tools/littledors-pack' }
    if ($Hybrid) {
        & $packer pack-hybrid $Hybrid $Kind ../target/hello-c.elf "../target/$stem.extent" 1024 $base 0
    } elseif ($Xip) {
        & $packer pack-xip $Kind ../target/hello-c.elf "../target/$stem.extent" 1024 $base 0
    } else {
        & $packer pack $Kind ../target/hello-c.elf "../target/$stem" 1024
        & $packer inspect "../target/$stem"
    }
} finally {
    Pop-Location
}
