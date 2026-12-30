# littlecore-littlefs-embassy

A BSD-3-Clause, `no_std` LittleFS service built on `embassy-sync` with
zero library heap usage. Use
`server::serve` with a fixed-capacity `exchange::Exchange` and a
caller-owned core `Workspace`. The service mounts read-only and exposes
an explicit write grant. Your board supplies flash arbitration and drives
the future on its executor.

See the [repository](https://github.com/siska-tech/littlecore-littlefs) for
an integration example and the flash and recovery contracts.
