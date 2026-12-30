# littlecore-littlefs-core

BSD-3-Clause, dependency-free, `no_std` LittleFS v2 for fixed-memory devices
with zero heap usage. Use
`streaming::StreamingFs` with a `ReadDevice` for read-only media. Enable
`bounded-rw` and supply a `VirtualNor` or `AsyncNor` and a caller-owned
`Workspace` for writes. RW requires 4096-byte erase blocks and 256-byte
program pages. The core supports four simultaneously open files.
Enable `format` for explicit device provisioning or `legacy-migration`
to copy a supported unlinked v2.1 volume into a separate RW volume.

See the [repository](https://github.com/siska-tech/littlecore-littlefs) for
the full geometry, adapter, compatibility and recovery contracts.
