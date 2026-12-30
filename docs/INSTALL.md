# Install

You need

- a ClockworkPi **PicoCalc** with a **Raspberry Pi Pico 2** (RP2350, 4 MiB
  Flash). The original Pico (RP2040) does not work with this package.
- a microSD card or an SD card in the slot, formatted as FAT32 or FAT16
- a USB cable and a computer
- the **Runtime Package**

Installing replaces the firmware on the Pico 2. Your firmware of today is gone
afterwards. If you want it back later, keep its UF2 file at hand.

## 1. Check the download

```sh
sha256sum -c SHA256SUMS
```

On Windows: `Get-FileHash FILE` in PowerShell, and compare.

## 2. Copy the firmware

1. Switch the PicoCalc off.
2. Hold the **BOOTSEL** button of the Pico 2 and connect the USB cable of the
   Pico 2 to your computer. (The button is on the Pico 2 itself.)
3. A drive with the name `RP2350` appears.
4. Copy `littledors-0.1.0-picocalc-rp2350.uf2` to it. The drive disappears when
   the copy is done, and the device starts.

The file holds everything for the internal Flash: the Core, the services, the
fonts and the standard applications. You need it again only for a new version
of LittleDOʳS, not for new programs.

## 3. Prepare the card

Copy the **content** of the folder `sd` to the top of the card:

```
/bin/        programs (.XAP) and their entries for the home screen (.xai)
/data/       your documents and settings
/assets/     music and voices of LittleVanguard
/scenarios/  adventures of LittleSorcery
/lang/       languages of LittleSorcery
/ime.clp     the large Japanese dictionary (optional)
```

Use a card without important files, or make a copy first. The device can also
start without a card; then only the internal applications are there, and
nothing can be saved.

## 4. Start

Put the card in and switch the PicoCalc on. The home screen appears. Press `F4`,
then Preferences: language, colours, order.

> While a file is being saved, do not switch the device off and do not take the
> card out.

## More programs

Copy a `.XAP` file (and its `.xai`) to `/bin` on the card. That is all.

## Older versions

A new version of LittleDOʳS is installed the same way. Files on the card stay.
