# The Keelhost logo

A sailing boat that stays upright because of its keel: two sails, a hull and
a keel, all drawn from one shape, the 3-4-5 right triangle.

`gen-logo.mjs` holds the numbers and writes every SVG in this folder. Do not
edit the SVG files by hand: change a number there and run

```sh
node brand/gen-logo.mjs
```

## Construction

The logo sits on a square of 64 by 64 units, on a grid of U = 4 units.

- **One angle.** Every slanted edge of a sail and of the keel belongs to a
  3-4-5 right triangle, so they all lean at the same angle,
  atan(3/4) ≈ 36.87° from the vertical. The ends of the hull are at 45°.
- **Mast.** The gap between the sails is one unit wide, from x = 30 to x = 34.
- **Main sail.** Right angle at the foot of the mast: from (30, 7) up to
  (30, 37) and out to (7.5, 37). Legs 22.5 and 30, so 3 : 4, hypotenuse 37.5.
- **Jib.** The main sail scaled by 4/5 and mirrored: (34, 13), (34, 37),
  (52, 37). Legs 18 and 24, hypotenuse 30.
- **Hull.** One unit below the sails: a deck from (6, 41) to (58, 41), 52 wide,
  and 45° ends two units deep, down to (14, 49) and (50, 49).
- **Keel.** Under the middle of the hull, the 3-4-5 triangle once more: half
  width 6 and depth 8, from (26, 49) and (38, 49) down to (32, 57).
- **Balance.** The drawing spans y = 7 to 57, centred on the square, and
  x = 6 to 58.

## Colours

| | background | main sail | jib | hull | keel |
|---|---|---|---|---|---|
| Light | `#F3FAE8` | `#4E8A0E` | `#178A72` | `#0F3B34` | `#D97A00` |
| Dark | `#102E29` | `#C4F889` | `#7FE0C4` | `#C4F889` | `#FFB547` |

The dark tile keeps the colours of the current panel (`#102E29` and
`#C4F889`), so the new mark sits next to the web UI without a change there.

## Motion

`logo-animated*.svg` and `logo-mark-animated*.svg` animate with CSS inside the
SVG, so they also move in an `<img>` tag:

1. The hull rises out of the water (0.7 s).
2. The keel drops under it (0.5 s, from 0.45 s).
3. The main sail and then the jib are hoisted from the deck (0.7 s each, from
   0.7 s and 0.9 s).
4. Then the boat rocks on its keel, 3° each way, every 5 s.

With `prefers-reduced-motion: reduce` the logo is still.

## Files

| File | For |
|---|---|
| `logo-light.svg`, `logo-dark.svg` | The logo on its light or dark tile: app icons, avatars, the favicon |
| `logo-animated.svg`, `logo-animated-light.svg` | The same tiles, animated |
| `logo-mark.svg`, `logo-mark-dark.svg` | The boat alone, for light or dark backgrounds |
| `logo-mark-animated.svg`, `logo-mark-animated-dark.svg` | The boat alone, animated |

Keep at least one unit (4 units of the grid) of empty space around the mark,
and do not use it smaller than 16 pixels.
