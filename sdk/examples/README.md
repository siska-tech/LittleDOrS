# Samples

Small programs to read, run on a PC and copy to a card. The guide is
`docs/SDK.md` at the top of the public repository.

```sh
cargo test                                                        # on your PC
cargo run -p littledors-example-sim -- stars 300 space 500 shot   # pictures in target/sim
./build.sh                                                        # files for the device in target/examples
```

| Folder | |
| --- | --- |
| `kit` | a frame loop, drawing, keys, sound and files on the public interface |
| `samples` | the programs; `stars` is a small game, `template` the start for your own |
| `gui` | a form with the controls of the standard applications |
| `sim` | runs a program on a PC with the display, sound and file code of the Core |
| `xap` | makes the files for the device |
| `xai` | the entries for the home screen |

All art and sound here was made for these samples: the pictures are written as
text in the source, and the sound is computed. Apache-2.0.
