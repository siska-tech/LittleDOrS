param(
    [Parameter(Mandatory)][ValidateSet('C', 'Rust')][string]$Language,
    [Parameter(Mandatory)][ValidateSet('app', 'service')][string]$Kind,
    [Parameter(Mandatory)][ValidateRange(8192, 1048576)][int]$RamBytes,
    [ValidateRange(0, 4)][int]$Fault,
    [switch]$Realtime,
    [switch]$Pcm,
    [ValidateSet('init-fail', 'timeout', 'delay')][string]$RealtimeFault,
    [string]$Compiler = 'arm-none-eabi-gcc',
    [string]$WslDistribution
)

$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
if ($Fault -and $Language -ne 'C') { throw 'Fault injection uses the C fixture.' }
if ($Realtime -and ($Language -ne 'Rust' -or $Kind -ne 'service')) {
    throw 'The realtime fixture is a Rust service.'
}
if ($RealtimeFault -and !$Realtime) { throw 'Realtime fault mode requires -Realtime.' }
if ($RealtimeFault -eq 'delay' -and !$Pcm) { throw 'The delay fixture requires -Pcm.' }
if ($Pcm -and (!$Realtime -or $RealtimeFault -eq 'init-fail')) {
    throw 'The PCM fixture requires -Realtime and supports timeout and delay.'
}
if ($RamBytes % 8) { throw 'RAM bytes must be aligned to 8.' }
Push-Location (Split-Path $PSScriptRoot -Parent)
try {
    $suffix = if ($Realtime) { '-rt' } else { '' }
    if ($Pcm) { $suffix += '-pcm' }
    if ($RealtimeFault) { $suffix += "-$RealtimeFault" }
    $folder = "target/arena-$Language-$Kind-$RamBytes-$Fault$suffix"
    New-Item -ItemType Directory -Force $folder | Out-Null
    $links = foreach ($base in '0x20030000', '0x20050000') {
        $elf = "$folder/$base.elf"
        if ($Language -eq 'C') {
            $flags = @(
                '-mcpu=cortex-m0plus', '-mthumb', '-Os', '-std=c11', '-Wall', '-Wextra',
                '-Werror', '-ffreestanding', '-ffunction-sections', '-fdata-sections', '-fno-jump-tables',
                '-nostdlib', '-Wl,--gc-sections', "-Wl,--defsym=MODULE_BASE=$base",
                "-Wl,--defsym=MODULE_RAM=$RamBytes", '-Wl,-T,module.x',
                '-Wl,-T,arena-example/heap.x', "-DARENA_FAULT=$Fault",
                '-o', $elf, 'arena-example/entry.S', 'arena-example/arena.c'
            )
            if ($WslDistribution) {
                & wsl.exe -d $WslDistribution -- $Compiler @flags | Out-Host
            } else {
                & $Compiler @flags | Out-Host
            }
        } else {
            $link = @('-C', "link-arg=--defsym=MODULE_BASE=$base", '-C', "link-arg=--defsym=MODULE_RAM=$RamBytes",
                '-C', 'link-arg=-Tarena-example/heap.x')
            $feature = if ($Realtime) { 'realtime-fixture' } else { 'arena-fixture' }
            if ($RealtimeFault) { $feature = "realtime-$RealtimeFault" }
            if ($Pcm) {
                $feature = if ($RealtimeFault) { "realtime-pcm-$RealtimeFault" } else { 'realtime-pcm' }
            }
            cargo rustc --locked --offline --release --target-dir target --bin arena-fixture --features $feature -- @link | Out-Host
            Copy-Item target/thumbv6m-none-eabi/release/arena-fixture $elf
        }
        $elf
    }
    $packer = if ($IsWindows) { './tools/littledors-pack.exe' } else { './tools/littledors-pack' }
    $extension = if ($Kind -eq 'app') { 'XAP' } else { 'XSV' }
    $module = "$folder/ARENA.$extension"
    & $packer pack-relocatable $Kind $links[0] $links[1] $module 2048 $RamBytes
    & $packer inspect $module | Out-Host
    (Resolve-Path $module).Path
} finally {
    Pop-Location
}
