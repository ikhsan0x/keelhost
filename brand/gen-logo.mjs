// Draws the Keelhost logo from the numbers below and writes every file in brand/.
// brand/README.md explains the construction. Do not edit the SVG files by hand:
// change a number here and run `node brand/gen-logo.mjs`.
import { writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));

// Grid: a 64 x 64 square, unit U = 4. Every triangle is a 3-4-5 right triangle,
// so every slanted edge has the same angle: atan(3/4) from the vertical.
const U = 4;
const MAST = 32 - U / 2; // left edge of the gap between the sails, x = 30
// Main sail: legs 3k and 4k with k = 7.5 (22.5 wide, 30 tall), right angle at the foot of the mast.
const main = [[MAST, 1.5 * U + 1], [MAST, 9 * U + 1], [MAST - 22.5, 9 * U + 1]];
// Jib: the main sail scaled by 4/5 (18 wide, 24 tall), one unit to the right of the mast.
const jib = [[MAST + U, 3 * U + 1], [MAST + U, 9 * U + 1], [MAST + U + 18, 9 * U + 1]];
// Hull: one unit below the sails, 52 wide on deck, 45 degree ends two units deep.
const deck = 10 * U + 1;
const hull = [[6, deck], [58, deck], [58 - 2 * U, deck + 2 * U], [6 + 2 * U, deck + 2 * U]];
// Keel: a 3-4-5 triangle again (half width 6, depth 8) under the middle of the hull.
const keelTop = deck + 2 * U;
const keel = [[32 - 6, keelTop], [32 + 6, keelTop], [32, keelTop + 8]];

const r = (n) => Math.round(n * 1000) / 1000;
const poly = (pts) => `M${pts.map((p) => p.map(r).join(" ")).join("L")}Z`;

export const PALETTE = {
  light: { bg: "#F3FAE8", main: "#4E8A0E", jib: "#178A72", hull: "#0F3B34", keel: "#D97A00" },
  dark: { bg: "#102E29", main: "#C4F889", jib: "#7FE0C4", hull: "#C4F889", keel: "#FFB547" },
};

function mark(c, animated) {
  const a = (name) => (animated ? ` class="${name}"` : "");
  const parts = [
    `<path${a("sail main")} fill="${c.main}" d="${poly(main)}"/>`,
    `<path${a("sail jib")} fill="${c.jib}" d="${poly(jib)}"/>`,
    `<path${a("keel")} fill="${c.keel}" d="${poly(keel)}"/>`,
    `<path${a("hull")} fill="${c.hull}" d="${poly(hull)}"/>`,
  ].join("");
  return animated ? `<g class="boat">${parts}</g>` : parts;
}

// The hull rises, the keel drops, the sails are hoisted, then the boat rocks on its keel.
const motion = `<style>
.boat{transform-origin:32px ${keelTop}px;animation:rock 5s ease-in-out 1.6s infinite}
.hull{animation:rise .7s cubic-bezier(.2,.8,.2,1) both}
.keel{transform-box:fill-box;transform-origin:50% 0;animation:drop .5s cubic-bezier(.2,.8,.2,1.3) .45s both}
.sail{transform-box:fill-box;transform-origin:50% 100%;animation:hoist .7s cubic-bezier(.2,.8,.2,1.2) both}
.main{animation-delay:.7s}.jib{animation-delay:.9s}
@keyframes rise{from{opacity:0;transform:translateY(10px)}to{opacity:1;transform:none}}
@keyframes drop{from{transform:scaleY(0)}to{transform:none}}
@keyframes hoist{from{opacity:0;transform:scaleY(0)}to{opacity:1;transform:none}}
@keyframes rock{0%,100%{transform:rotate(0)}25%{transform:rotate(-3deg)}75%{transform:rotate(3deg)}}
@media (prefers-reduced-motion:reduce){.boat,.hull,.keel,.sail{animation:none}}
</style>`;

const svg = (body) =>
  `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64" role="img" aria-label="Keelhost"><title>Keelhost</title>${body}</svg>\n`;
const tile = (c) => `<rect width="64" height="64" rx="14" fill="${c.bg}"/>`;

export const files = {
  "logo-mark.svg": svg(mark(PALETTE.light, false)),
  "logo-mark-dark.svg": svg(mark(PALETTE.dark, false)),
  "logo-light.svg": svg(tile(PALETTE.light) + mark(PALETTE.light, false)),
  "logo-dark.svg": svg(tile(PALETTE.dark) + mark(PALETTE.dark, false)),
  "logo-animated.svg": svg(motion + tile(PALETTE.dark) + mark(PALETTE.dark, true)),
  "logo-animated-light.svg": svg(motion + tile(PALETTE.light) + mark(PALETTE.light, true)),
  "logo-mark-animated.svg": svg(motion + mark(PALETTE.light, true)),
  "logo-mark-animated-dark.svg": svg(motion + mark(PALETTE.dark, true)),
};

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  for (const [name, text] of Object.entries(files)) writeFileSync(join(here, name), text);
  console.log(`wrote ${Object.keys(files).length} files to brand/`);
}
