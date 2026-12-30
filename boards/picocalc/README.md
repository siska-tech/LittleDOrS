# Media of the PicoCalc

| Folder or file | |
| --- | --- |
| `PRODUCT.IO.SYS` | the hardware description of the product |
| `base/system.lfs` | the basic internal file system: services, shell, demos, Littwren, the built-in dictionary and the font |
| `base/usbfile.extent` | the USB file service, placed at 0x10300000 |
| `ime-il5b` | the Japanese service, placed at 0x10340000 |

These are finished files. `scripts/app16/build-product.sh` puts them together
with the Core, the display service, the editor and the standard applications,
which it compiles.

The files come from earlier builds of the same project; the parts by others are
listed in `THIRD-PARTY-NOTICES.md`. What can be made again from the sources in this
repository, byte for byte: `v-display.xsv`, `picocalc-keyboard.xsv`,
`storage.xsv`, `imejp.xsv`, `imevi.xsv`, `gfxdemo.xap` and `megademo.xap`. What cannot:

- `shell.xap`: the source is `sdk/template/src/shell.rs`, but a build of today is a
  few bytes different
- `littwren.xap` and its samples: from the separate Littwren project (MIT)
- the Japanese service: LittleIME, a separate project, with a small service around it
- `usbfile.extent`, `hello.xap`, `mem.xap`: not tried again
