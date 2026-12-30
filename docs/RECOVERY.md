# Recovery

LittleDOʳS cannot damage the boot loader of the Pico 2: it is in read-only
memory. The BOOTSEL way below always works, whatever is in the Flash.

| Problem | What to do |
| --- | --- |
| A program hangs | Wait a few seconds: the watchdog restarts the device. Otherwise switch it off and on |
| Hangs with the card, starts without it | Look at the card on a computer; remove the program you added last |
| Does not start any more | Install the UF2 file again: [Install](INSTALL.md), step 2 |
| "The card is locked" when saving | See below |
| You want the old firmware back | Copy its UF2 file the same way |

## Safe Mode

Safe Mode starts the Core without the internal file system, services and home
screen. It is for a device that starts but fails later.

1. Connect USB and open the serial port of the device with a terminal program
   (115200 baud). There are two ports; the one that answers is the console.
   Opening the port ends a running program.
2. Type `REBOOT SAFE`, then within 15 seconds `REBOOT SAFE CONFIRM`.
3. The computer sees a new serial port, often with another number. Open it: the
   console answers with `recovery=safe; storage=skipped`.
4. `REBOOT`, `REBOOT CONFIRM` starts normally again.

From the same console `BOOTSEL`, `BOOTSEL CONFIRM` opens the `RP2350` drive
without the button.

You can type these commands on the device too: on the home screen press `Ctrl+N`
for the Native Shell.

## The card

If the power was cut or the card was pulled out during a save, the file system
on the card carries a mark "not finished". LittleDOʳS still reads such a card
but does not write to it, so that nothing gets worse. Repair it on a computer:

- Windows: `chkdsk E: /f` (use the letter of the card)
- macOS: Disk Utility, First Aid
- Linux: `fsck.fat -a`

Then look for your document. The folder `/data/BAK` has the version before the
last one of each document, and `/data/TMP` may have an unfinished new one.
