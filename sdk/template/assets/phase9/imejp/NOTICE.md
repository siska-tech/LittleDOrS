# LDJ1 dictionary assets

- `koto.skk` is an original KotoOS dictionary, copied byte-for-byte from
  `sdcard_mock/dict/skk_koto.skk` at commit
  `a4bf729d19d7aa15c607a362f95e1df0615b7922`. The source header and KotoOS
  README dedicate it under [CC0 1.0 Universal](https://creativecommons.org/publicdomain/zero/1.0/).
- `extra.skk` is the LittleDOrS Phase 9 coverage fixture, dedicated under
  CC0 1.0 Universal. Its entries are supplied first so the fixture's candidate
  order is deterministic.
- `imejp.ldj` is the derivative of those two CC0 sources. The manifest records
  their hashes, the generated hash, coverage and filtering counts.

Source reference [KotoOS bundled assets](https://github.com/siska-tech/KotoOS/blob/a4bf729d19d7aa15c607a362f95e1df0615b7922/README.md#bundled-assets).
Run `python scripts/convert-ldj1.py sdk/template/assets/phase9/imejp --check` from the repository root to verify the checked-in asset without network access.
