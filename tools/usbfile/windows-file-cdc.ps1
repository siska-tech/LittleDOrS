# SPDX-License-Identifier: Apache-2.0
param(
    [Parameter(Mandatory)][ValidatePattern('^COM[0-9]+$')][string]$PortName,
    [Parameter(Mandatory)][string]$LocationPath
)
$ErrorActionPreference = 'Stop'
$runtime = @(Get-PnpDevice -PresentOnly | Where-Object { $_.InstanceId -match '^USB\\VID_C0DE&PID_CAFF(?:&MI_02)?\\' })
$parent = @($runtime | Where-Object {
    $_.Status -eq 'OK' -and $_.InstanceId -match '^USB\\VID_C0DE&PID_CAFF\\' -and
    (Get-PnpDeviceProperty -InstanceId $_.InstanceId -KeyName DEVPKEY_Device_LocationPaths).Data -contains $LocationPath
})
if ($parent.Count -ne 1) { throw 'Expected one Stage 1 runtime at the supplied USB location.' }
$file = @($runtime | Where-Object {
    $_.Status -eq 'OK' -and $_.Class -eq 'Ports' -and $_.InstanceId -match '&MI_02\\' -and
    (Get-PnpDeviceProperty -InstanceId $_.InstanceId -KeyName DEVPKEY_Device_Parent).Data -eq $parent[0].InstanceId
})
if ($file.Count -ne 1) { throw 'Expected one healthy File CDC on interface MI_02.' }
$key = "HKLM:\SYSTEM\CurrentControlSet\Enum\$($file[0].InstanceId)\Device Parameters"
if ((Get-ItemProperty -LiteralPath $key -Name PortName).PortName -ne $PortName) { throw 'The indicated COM port is not this File CDC.' }

function Read-Port([byte[]]$Buffer, [int]$Offset, [int]$Count) {
    while ($Count -gt 0) {
        $read = $serial.Read($Buffer, $Offset, $Count)
        if (!$read) { throw 'File CDC disconnected.' }
        $Offset += $read
        $Count -= $read
    }
}

$serial = [IO.Ports.SerialPort]::new($PortName, 115200, [IO.Ports.Parity]::None, 8, [IO.Ports.StopBits]::One)
$serial.DtrEnable = $true
$serial.ReadTimeout = 120000
$serial.WriteTimeout = 2000
$request = [IO.BinaryReader]::new([Console]::OpenStandardInput())
$reply = [Console]::OpenStandardOutput()
try {
    $serial.Open()
    while ($true) {
        try { $length = $request.ReadUInt32() }
        catch [IO.EndOfStreamException] { break }
        if ($length -lt 24 -or $length -gt 548) { throw 'Request frame out of bounds.' }
        $bytes = $request.ReadBytes([int]$length)
        if ($bytes.Length -ne $length) { throw 'Truncated CLI request.' }
        $serial.Write($bytes, 0, $bytes.Length)
        $response = [byte[]]::new(548)
        Read-Port $response 0 20
        if ([Text.Encoding]::ASCII.GetString($response, 0, 4) -cne 'LDUF') { throw 'Unexpected File CDC framing.' }
        $payload = [BitConverter]::ToUInt16($response, 16)
        if ($payload -gt 524) { throw 'Response frame out of bounds.' }
        Read-Port $response 20 ($payload + 4)
        $reply.Write($response, 0, (24 + $payload))
        $reply.Flush()
    }
} finally {
    if ($serial.IsOpen) { $serial.DtrEnable = $false }
    $serial.Dispose()
    $request.Dispose()
    $reply.Dispose()
}
