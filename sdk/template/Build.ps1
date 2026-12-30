param(
    [ValidateSet('app', 'service')][string]$Kind = 'app',
    [string]$Base,
    [switch]$Xip,
    [switch]$XipFont,
    [ValidateSet('raw', 'lz4', 'auto')][string]$Hybrid,
    [switch]$IpcExample,
    [switch]$Relocatable,
    [switch]$ImjpExtended,
    [switch]$Stage4cSdIme,
    [switch]$Stage4dAudioLoad,
    [ValidateSet('native-shell', 'alternate-shell', 'vfs-probe', 'vfs-service', 'vfs-stop', 'vfs-init-fail', 'io-probe', 'edit', 'filemgr', 'hexdump', 'crc', 'pkg', 'storage', 'storage-card', 'storage-fat', 'storage-probe', 'storage-control', 'terminal-probe', 'device-probe', 'device-sensor', 'device-stop-failure','display-fixture','display-backend','display-mono','display-rgb','display-stop-fault','gfxdemo','text-font-fixture','input-fixture','input-init-fail','megademo','psramdemo','picocalc-lcd','picocalc-keyboard','imejp','imejp-demo','fep-demo','imevi','vi-fep-demo','i18n-demo','shell-editor','ime-arena')][string]$Fixture
)
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
$isService = $Kind -eq 'service'
if ($IpcExample -and $isService) { throw 'Use -IpcExample when building the app.' }
if ($ImjpExtended -and $Fixture -notin @('shell-editor', 'i18n-demo')) {
    throw 'ImjpExtended requires the Editor or i18n-demo.'
}
if ($ImjpExtended -and $Fixture -eq 'shell-editor' -and !$Relocatable) {
    throw 'The extended Shell Editor requires the GENERAL arena.'
}
if ($XipFont -and $Fixture -ne 'shell-editor') { throw 'XIP fonts require the shell-editor fixture.' }
if ($Stage4cSdIme -and ($Fixture -ne 'shell-editor' -or !$Relocatable)) {
    throw 'Stage4cSdIme requires the GENERAL Shell Editor.'
}
if ($Stage4dAudioLoad -and !$Stage4cSdIme) {
    throw 'Stage4dAudioLoad requires the SD IME Shell Editor.'
}
$isShell = $Fixture -in @('native-shell','alternate-shell')
if ($Xip -and $Hybrid) { throw "Choose XIP or Hybrid." }
$relocatableDemo = $Relocatable -and $Fixture -in @('gfxdemo', 'megademo') -and !$isService
$relocatableEditor = $Relocatable -and $Fixture -eq 'shell-editor' -and !$isService
$relocatableExternal = $Relocatable -and !$Fixture
if ($Relocatable -and ($Xip -or $Hybrid -or (!$relocatableExternal -and !$relocatableDemo -and !$relocatableEditor -and (!$isService -or $Fixture -notin @('imejp','imevi','storage'))))) {
    throw 'Relocatable RAM packaging is available for the external sample, gfxdemo, megademo, shell-editor, storage, imejp and imevi.'
}
if (($Xip -or $Hybrid) -and $isShell) { throw "The boot shell requires a RAM capsule." }
$serviceFixture = $Fixture -in @('vfs-service','vfs-stop','vfs-init-fail','storage','storage-card','storage-fat','storage-probe','device-sensor','device-stop-failure','display-backend','display-mono','display-rgb','display-stop-fault','picocalc-lcd','picocalc-keyboard','imejp','imevi')
if (($serviceFixture -and !$isService) -or ($isService -and $Fixture -and !$serviceFixture)) {
    throw 'Fixture does not match the module kind.'
}
if (!$Base) { $Base = if ($isService) { '0x2002c000' } elseif ($isShell) { '0x20038000' } else { '0x20030000' } }
if ($Base -notmatch '^0x[0-9a-fA-F]{8}$') { throw 'Specify a hexadecimal 32-bit module base.' }
$slot = [Convert]::ToUInt32($Base.Substring(2), 16)
if (($isService -and $slot -notin @(0x20020000, 0x20024000, 0x20028000, 0x2002c000)) -or
    (!$isService -and !$isShell -and $slot -ne 0x20030000) -or
    ($isShell -and $slot -notin @(0x20038000, 0x2007a000))) { throw 'The base is outside the selected module slot.' }

Push-Location $PSScriptRoot
try {
    $packer = if ($IsWindows) { './tools/littledors-pack.exe' } else { './tools/littledors-pack' }
    $features = if ($isService) { @('--features', 'service') } elseif ($IpcExample) { @('--features', 'ipc-example') } else { @() }
    if ($Fixture) { $features = @('--features', $Fixture) }
    if ($ImjpExtended) { $features += @('--features', 'imjp-extended') }
    if ($Stage4cSdIme) { $features += @('--features', 'stage4b-ime-editor') }
    if ($Stage4dAudioLoad) { $features += @('--features', 'stage4d-audio-load') }
    if ($XipFont) { $features += @('--features', 'xip-font') }
    $link = @('-C', "link-arg=--defsym=MODULE_BASE=$Base")
    if ($relocatableDemo -or $Fixture -in @('terminal-probe', 'megademo', 'psramdemo', 'text-font-fixture', 'input-fixture', 'input-init-fail', 'imejp', 'imejp-demo', 'fep-demo', 'imevi', 'vi-fep-demo', 'i18n-demo', 'shell-editor', 'ime-arena')) { $link += @('-C', 'jump-tables=no') }
    $compact = $Fixture -in @('imejp', 'fep-demo', 'imevi', 'vi-fep-demo', 'i18n-demo', 'shell-editor')
    if ($compact) { $link += @('-C', 'opt-level=z') }
    if ($Hybrid) { $link += @("--cfg", "hybrid_runtime") }
    if ($Xip -or $Hybrid) {
        $index = if ($isService) { 2 + (($slot - 0x20020000) / 0x4000) } else { 0 }
        $xipCode = 0x10200040 + $index * 0x40000
        $link += @('-C', "link-arg=--defsym=XIP_CODE=$xipCode")
    }
    $bin = switch -Wildcard ($Fixture) {
        'display-*' { 'display-fixture' }
        'gfxdemo' { 'gfxdemo' }
        'text-font-fixture' { 'text-font-fixture' }
        'input-*' { 'input-fixture' }
        'megademo' { 'megademo' }
        'psramdemo' { 'psramdemo' }
        'imejp' { 'imejp' }
        'imevi' { 'imevi' }
        'imejp-demo' { 'imejp-demo' }
        '*fep-demo' { 'imejp-demo' }
        'i18n-demo' { 'i18n-demo' }
        'shell-editor' { 'i18n-demo' }
        'ime-arena' { 'ime-arena' }
        'picocalc-*' { 'picocalc' }
        default { 'littledors-external' }
    }
    if ($relocatableDemo -or $Fixture -in @('text-font-fixture', 'input-fixture', 'imejp-demo', 'fep-demo', 'vi-fep-demo', 'i18n-demo', 'shell-editor', 'ime-arena')) {
        if ($Xip -or $Hybrid) { throw 'The fixture is a RAM XAP.' }
        $elf = "target/thumbv6m-none-eabi/release/$bin"
        $primary = "target/$Fixture.elf"
        $sdkSize = @()
        if ($Fixture -in @('fep-demo', 'vi-fep-demo')) {
            $sdkSize = @('--config', 'profile.release.package.littledors-sdk.opt-level="z"')
        }
        if ($ImjpExtended -or $Fixture -eq 'shell-editor') {
            $sdkSize = @('--config', 'profile.release.opt-level="z"', '--config', 'profile.release.lto="fat"', '--config', 'profile.release.codegen-units=1')
        }
        cargo rustc --locked --offline --release --target-dir target --bin $bin @features @sdkSize -- @link -C relocation-model=pic
        Copy-Item $elf $primary
        if ($Fixture -eq 'shell-editor' -and !$XipFont -and !$relocatableEditor) {
            & $packer pack app $primary 'target/EDITOR.XAP' 3584
            & $packer inspect 'target/EDITOR.XAP'
            return
        }
        $size = if ($compact) { @('-C', 'opt-level=z') } else { @() }
        cargo rustc --locked --offline --release --target-dir target --bin $bin @features @sdkSize -- @size -C jump-tables=no -C relocation-model=pic -C "link-arg=--defsym=MODULE_BASE=0x20040000"
        $name = switch ($Fixture) { 'gfxdemo' { 'GFXDEMO' } 'megademo' { 'MEGADEMO' } 'input-fixture' { 'INPUT' } 'imejp-demo' { 'IMEDEMO' } 'fep-demo' { 'IMEFEP' } 'vi-fep-demo' { 'VIFEP' } 'i18n-demo' { 'I18NDEMO' } 'shell-editor' { 'EDITOR' } 'ime-arena' { 'IMEARENA' } default { 'TEXTFONT' } }
        $ram = if ($Fixture -in @('gfxdemo', 'megademo', 'imejp-demo', 'fep-demo', 'vi-fep-demo', 'i18n-demo', 'shell-editor')) { 32768 } else { 24576 }
        if (($ImjpExtended -or $Stage4cSdIme) -and $Fixture -eq 'shell-editor') { $ram = 36864 }
        $stack = if ($Fixture -eq 'shell-editor') {
            if ($XipFont) { 4096 } else { 3584 }
        } else { 3072 }
        & $packer pack-relocatable app $primary $elf "target/$name.XAP" $stack $ram
        & $packer inspect "target/$name.XAP"
        return
    }
    if ($relocatableExternal) {
        $elf = "target/thumbv6m-none-eabi/release/$bin"
        $primary = "target/external-$Kind-pic.elf"
        cargo rustc --locked --offline --release --target-dir target --bin $bin @features -- @link -C jump-tables=no -C relocation-model=pic
        Copy-Item -LiteralPath $elf -Destination $primary
        cargo rustc --locked --offline --release --target-dir target --bin $bin @features -- -C jump-tables=no -C relocation-model=pic -C 'link-arg=--defsym=MODULE_BASE=0x20040000'
        $module = if ($isService) { 'target/EXTERNAL.XSV' } else { 'target/EXTERNAL.XAP' }
        & $packer pack-relocatable $Kind $primary $elf $module 1024 16384
        & $packer inspect $module
        return
    }
    if ($Relocatable) {
        $elf = "target/thumbv6m-none-eabi/release/$bin"
        $primary = "target/$Fixture-pic.elf"
        $firstFlags = @(if ($Fixture -eq 'storage') { '-C', 'opt-level=z', '-C', 'jump-tables=no' })
        cargo rustc --locked --offline --release --target-dir target --bin $bin @features -- @link @firstFlags -C relocation-model=pic
        Copy-Item $elf $primary
        cargo rustc --locked --offline --release --target-dir target --bin $bin @features -- -C opt-level=z -C jump-tables=no -C relocation-model=pic -C 'link-arg=--defsym=MODULE_BASE=0x20040000'
        $module = "target/$($Fixture.ToUpperInvariant()).XSV"
        if ($Fixture -eq 'storage') {
            & $packer pack-relocatable service $primary $elf $module 3072 4096
        } else {
            & $packer pack-relocatable service $primary $elf $module 2048 16384
        }
        & $packer inspect $module
        return
    }
    cargo rustc --locked --offline --release --target-dir target --bin $bin @features -- @link
    $elf = "target/thumbv6m-none-eabi/release/$bin"
    $module = if ($isService) { 'target/EXTERNAL.XSV' } else { 'target/EXTERNAL.XAP' }
    if ($Fixture) {
        $suffix = if ($isService) { 'XSV' } else { 'XAP' }
        $name = if ($Fixture -in @('edit','filemgr','hexdump','crc','pkg','gfxdemo','megademo','psramdemo','imejp','imevi')) { $Fixture.ToUpperInvariant() } else { $Fixture }
        $module = "target/$name.$suffix"
    }
    $stack = if ($Fixture -eq 'picocalc-lcd') { 1536 } elseif ($Fixture -in @('imejp','imevi')) { 2048 } elseif ($Fixture) { 3072 } else { 1024 }
    if ($Hybrid) {
        & $packer pack-hybrid $Hybrid $Kind $elf "$module.extent" $stack $Base 0
        Write-Output "Verified LDH1 ARMv6-M ABI 1.0 $Kind extent: $module.extent"
        return
    }
    if ($Xip) {
        & $packer pack-xip $Kind $elf "$module.extent" $stack $Base 0
        Write-Output "Verified LDX1 ARMv6-M ABI 1.0 $Kind extent: $module.extent"
        return
    }
    & $packer pack $Kind $elf $module $stack
    & $packer inspect $module
    $bytes = [IO.File]::ReadAllBytes((Resolve-Path $module).Path)
    $expectedKind = if ($isService) { 2 } else { 1 }
    if ($bytes.Length -lt 64 -or $bytes[8] -ne 1 -or $bytes[9] -ne $expectedKind -or
        $bytes[10] -ne 1 -or $bytes[11] -ne 0) { throw 'Unexpected ISA, kind, or ABI version.' }
    Write-Output "Verified LDM1 ARMv6-M ABI 1.0 $Kind module: $module"
} finally {
    Pop-Location
}
