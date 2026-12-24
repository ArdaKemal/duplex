# Voice rooms

A room is a folder with a `room.toml` and the PNGs it names. It is only data: nothing in a
room can run. The built-in ones in [`rooms/`](rooms) are made the same way, so copying one is
a good start: between them they use everything described here.

```sh
# See it, with bots on the seats and behind the furniture, or `empty`, or with all `talking`:
cargo run -p duplex-rooms --example room -- preview my-room out.png
cargo run -p duplex-rooms --example room -- preview my-room out.png talking
# Check it and pack it into one file (a plain zip, with the files at its top):
cargo run -p duplex-rooms --example room -- pack my-room my-room.duplexroom
```

## The picture

Every room is 272×180 pixels: 64 of wall or sky, a floor of 17×6 tiles of 16 pixels, and 20
in front with the doormat under the middle tile. The back picture should be larger than
that, since windows show more than the room; the built-in ones are 768×512. All positions
are pixels of the back picture.

```toml
format = 1
name = "Campfire"
back = "back.png"          # up to 2048×2048, nothing see-through
room = [248, 192]          # where the room's top-left corner is in it
beyond = "mirror"          # past the picture's edges: "mirror", or a color like "#0a1020"
thumbnail = [304, 222]     # top-left of the 160×100 picture in the picker; optional
shadow = "#050a0864"       # under every bot; optional

floor = [                  # back row first: . is free, # is taken, the rest are seats
  ".###...sss.#.###.",
  ".####...#..#.###.",
  "....>...#...<....",
  "#...>.......<...#",
  "#....s.sss.s....#",
  "#...............#",
]

[seats]                    # lift: how many pixels it holds you up, 1 to 12
s = { lift = 4 }
">" = { lift = 4, facing = "right" }
"<" = { lift = 4, facing = "left" }
```

Rows and tiles count from 0: `[0, 0]` is the back left tile, and people come in over `[8, 5]`.

## What stands and what moves

```toml
[[prop]]                   # furniture: hides whoever stands behind it
image = "lantern.png"
at = [430, 256]
# row = 1                  # the floor row it stands on, if not the one its feet are in

[[sprite]]                 # furniture that changes: frames side by side in one image
image = "pond.png"
at = [457, 258]
frames = 4                 # up to 16; 1 if left out
fps = 6                    # up to 12

[[effect]]                 # a one-color shape: light, sparks, fireflies
mask = "spark.png"         # whatever is drawn is the shape; its colors do not matter
at = [381, 282]
color = "#ffd25a"
motion = { kind = "rise", period_ms = 1300, dx = -4, dy = -34, from = 1.0, to = 0.0 }
# row = 2                  # over whoever is behind this row; over everyone if left out
```

Sprites render the app again whenever their picture changes and effects never do, so prefer
effects for whatever they can show, and a low `fps`. Repeating a frame to hold it is free.

### Motions

Each repeats every `period_ms`, 300 or more, and fades between the opacities `from` and `to`.

| `kind` | What it does | Also takes |
| --- | --- | --- |
| `pulse` | Fades there and back | |
| `rise` | Moves, then starts over | `dx`, `dy` in pixels |
| `wander` | Moves there and back | `dx`, `dy` in pixels |
| `swing` | Turns to one side and the other | `degrees` |
| `grow` | Goes from one size to another and back | `size_from`, `size_to`: `[width, height]`, 1 is as drawn, up to 2 |

`swing` and `grow` need no `from` and `to`, and go around the effect's `pivot`, or its middle:

```toml
[[effect]]                 # a lantern hanging from a branch
mask = "hanging-lantern.png"
at = [410, 212]
pivot = [414, 212]
color = "#ffd080"
motion = { kind = "swing", period_ms = 2600, degrees = 12 }
```

### What reacts to people

Sprites and effects can show only `when` something is so: `"talking"`, `"quiet"`, `"occupied"`
or `"empty"`. That looks at the whole room, or only at some `tiles`:

```toml
[[effect]]                 # the fire flares up while anyone talks
mask = "big-flame.png"
at = [378, 272]
pivot = [384, 290]
color = "#ff8c2a"
motion = { kind = "grow", period_ms = 700, size_from = [1.0, 0.8], size_to = [1.0, 1.1] }
when = "talking"

[[sprite]]                 # a lamp that is on while someone sits next to it
image = "lamp-on.png"
at = [345, 322]
when = "occupied"
tiles = [[5, 4]]
```

## What is refused

The tile in front of the door must be free, there must be at least 24 places, and furniture
may not hide someone on a free tile, whether or not it is there all the time. A packed room is at most 4 MB, props and sprites have at
most 262,144 pixels together, and there are at most 128 props, 32 sprites and 128 effects.
