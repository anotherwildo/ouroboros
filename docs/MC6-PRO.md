# Programming the MC6 Pro by hand

Ouroboros can write this bank for you (**MC6 Pro & MIDI → Write the looper bank
to the MC6 Pro**). If you'd rather build it yourself in the Morningstar Editor,
or you use a different controller, here is everything it contains.

All messages are **CC, value 127, MIDI channel 16**, sent over USB. If you use
another channel, set the same channel under *MC6 Pro & MIDI*. For each preset,
add the **Press** message. Where a hold action is listed, add a **Long Press**
message too.

## Page 1: tracks (switches A–F)

| Switch | Name | Press | Long Press |
|---|---|---|---|
| A | TRK 1 | CC 20 (rec/dub/play 1) | CC 40 (undo/redo 1) |
| B | TRK 2 | CC 21 | CC 41 |
| C | TRK 3 | CC 22 | CC 42 |
| D | TRK 4 | CC 23 | CC 43 |
| E | TRK 5 | CC 24 | CC 44 |
| F | TRK 6 | CC 25 | CC 45 |

## Page 2: stop and clear (G–L)

| Switch | Name | Press | Long Press |
|---|---|---|---|
| G | STOP 1 | CC 80 (stop 1) | CC 86 (clear 1) |
| H | STOP 2 | CC 81 | CC 87 |
| I | STOP 3 | CC 82 | CC 88 |
| J | STOP 4 | CC 83 | CC 89 |
| K | STOP 5 | CC 84 | CC 90 |
| L | STOP 6 | CC 85 | CC 91 |

## Page 3: control (M–R)

| Switch | Name | Press |
|---|---|---|
| M | ALL | CC 60 (all start/stop) |
| N | UNDO | CC 61 (undo/redo the last track) |
| O | RHYTHM | CC 63 (rhythm start/stop) |
| P | TAP | CC 65 (tap tempo) |
| Q | MEM - | CC 66 (previous memory) |
| R | MEM + | CC 67 (next memory) |

## Page 4: track FX (S–X)

| Switch | Name | Press |
|---|---|---|
| S–X | FX 1–6 | CC 50–55 (track FX on/off) |

## Other actions you can map

| Action | CC |
|---|---|
| Stop, or clear if already stopped (one switch per track) | 30–35 |
| Reverse track 1–6 | 72–77 |
| Multi / Single mode | 62 |
| Count-in on/off | 64 |
| Write memory | 68 |
| Rec→Dub / Rec→Play | 69 |
| Input FX on/off | 70 |
| Stop all | 71 |

You can also press **Learn** next to any action in Ouroboros and then press a
switch, so any controller works, including ones that send notes.

## Why press and hold

The MC6 Pro sends a switch's Press message as soon as your foot goes down, which
keeps recording tight. A Long Press message comes after that. The bank pairs
them so the first action never gets in the way of the second: rec/dub/play is
followed by undo, and stop is followed by clear.
