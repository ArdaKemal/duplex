# Voice rooms

A room is a folder with a `room.toml` and the PNGs it names. It is only data: nothing in a
room can run. The built-in ones in [`rooms/`](rooms) are made the same way, so copying one is
a good start.

```sh
# See it, with bots on the seats and behind the furniture:
cargo run -p duplex-rooms --example room -- preview my-room out.png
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

## What stands and what moves

```toml
[[prop]]                   # furniture: hides whoever stands behind it
image = "lantern.png"
at = [430, 256]
# row = 1                  # the floor row it stands on, if not the one its feet are in

[[sprite]]                 # a picture that changes: frames side by side in one image
image = "pond.png"
at = [457, 258]
frames = 4                 # up to 16
fps = 6                    # up to 12

[[effect]]                 # a one-color shape over everything: light, sparks, fireflies
mask = "spark.png"         # whatever is drawn is the shape; its colors do not matter
at = [381, 282]
color = "#ffd25a"
motion = { kind = "rise", period_ms = 1300, dx = -4, dy = -34, from = 1.0, to = 0.0 }
```

Motions fade between the opacities `from` and `to`, once per `period_ms` (300 or more):

- `pulse` fades there and back.
- `rise` moves by `dx`, `dy` and starts over.
- `wander` moves by `dx`, `dy` and back.

**The app does not draw sprites yet**; the preview does.

## What is refused

The tile in front of the door must be free, there must be at least 24 places, and furniture
may not hide someone on a free tile. A packed room is at most 4 MB, props and sprites have at
most 262,144 pixels together, and there are at most 128 props, 32 sprites and 128 effects.
