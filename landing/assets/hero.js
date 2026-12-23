// Hero animation: a small server panel rides on the waves. Its apps report their
// load, and one app at a time deploys: the bar fills, the health check passes,
// traffic switches. Canvas 2D only, paused by app.js when off screen.
const PALETTE = {
  light: { panel: "#FFFFFF", edge: "#D3E4CC", row: "#F1F7EC", bar: "#C9DDBF", ok: "#4E8A0E", line: "#178A72", deploy: "#D97A00", wave: ["rgba(23,138,114,.10)", "rgba(23,138,114,.16)", "rgba(15,59,52,.20)"], sail: "#4E8A0E", jib: "#178A72", hull: "#0F3B34", keel: "#D97A00" },
  dark: { panel: "#12352F", edge: "#24524A", row: "#163F38", bar: "#2C5C53", ok: "#C4F889", line: "#7FE0C4", deploy: "#FFB547", wave: ["rgba(127,224,196,.08)", "rgba(127,224,196,.13)", "rgba(196,248,137,.16)"], sail: "#C4F889", jib: "#7FE0C4", hull: "#C4F889", keel: "#FFB547" },
};
const ROWS = 4;
const DEPLOY = 3200; // ms for one deploy, then the next app
const POINTS = 24; // points in each load line

export default function hero(canvas, theme) {
  const ctx = canvas.getContext("2d");
  let w = 0, h = 0, u = 0, raf = 0, last = 0, frozen = 0;
  const t0 = performance.now();
  // Deterministic "load" per app: a sum of sines, so no random numbers are needed.
  const load = (row, x) => 0.5 + 0.22 * Math.sin(x * 0.9 + row * 1.7) + 0.16 * Math.sin(x * 2.3 + row * 0.6) + 0.08 * Math.sin(x * 5.1 + row);

  function size() {
    const dpr = Math.min(devicePixelRatio || 1, 2);
    const r = canvas.getBoundingClientRect();
    w = canvas.width = Math.round(r.width * dpr);
    h = canvas.height = Math.round(r.height * dpr);
    u = w / 100; // one hundredth of the width
  }
  function round(x, y, rw, rh, r) {
    ctx.beginPath();
    ctx.roundRect ? ctx.roundRect(x, y, rw, rh, r) : ctx.rect(x, y, rw, rh);
  }
  const waveY = (x, t, k) => h * (0.78 + k * 0.05) + Math.sin(x / (w * (0.16 + k * 0.05)) + t / (900 + k * 400)) * u * (2.2 - k * 0.4);

  function draw(now) {
    const c = PALETTE[theme()] || PALETTE.light;
    const t = now - t0;
    ctx.clearRect(0, 0, w, h);

    // The panel bobs with the first wave.
    const bob = Math.sin(t / 900) * u * 1.2;
    const tilt = Math.sin(t / 1300) * 0.015;
    const px = 16 * u, py = 14 * u + bob, pw = 68 * u, ph = 58 * u;
    ctx.save();
    ctx.translate(w / 2, py + ph / 2);
    ctx.rotate(tilt);
    ctx.translate(-w / 2, -(py + ph / 2));

    ctx.shadowColor = "rgba(0,0,0,.18)";
    ctx.shadowBlur = 6 * u;
    ctx.shadowOffsetY = 2 * u;
    round(px, py, pw, ph, 4 * u);
    ctx.fillStyle = c.panel;
    ctx.fill();
    ctx.shadowColor = "transparent";
    ctx.strokeStyle = c.edge;
    ctx.lineWidth = Math.max(1, u * 0.3);
    ctx.stroke();

    // Title bar: three dots and the Keelhost mark at a small size.
    for (let i = 0; i < 3; i++) {
      ctx.fillStyle = [c.deploy, c.ok, c.line][i];
      ctx.beginPath();
      ctx.arc(px + 5 * u + i * 3.4 * u, py + 5 * u, 1 * u, 0, Math.PI * 2);
      ctx.fill();
    }
    boat(px + pw - 10 * u, py + 1.6 * u, u * 0.13, c);

    const active = Math.floor(t / DEPLOY) % ROWS;
    const phase = (t % DEPLOY) / DEPLOY;
    for (let r = 0; r < ROWS; r++) {
      const ry = py + 11 * u + r * 11.5 * u;
      round(px + 4 * u, ry, pw - 8 * u, 9 * u, 2.2 * u);
      ctx.fillStyle = c.row;
      ctx.fill();
      // Name.
      round(px + 11 * u, ry + 2.6 * u, 14 * u, 1.6 * u, u);
      ctx.fillStyle = c.bar;
      ctx.fill();
      round(px + 11 * u, ry + 5.3 * u, 9 * u, 1.2 * u, u);
      ctx.fill();
      // Status: deploying (amber, the bar fills), then healthy (green).
      const deploying = r === active && phase < 0.62;
      ctx.fillStyle = deploying ? c.deploy : c.ok;
      ctx.beginPath();
      ctx.arc(px + 7.6 * u, ry + 4.5 * u, (deploying ? 1.2 + Math.sin(t / 120) * 0.25 : 1.2) * u, 0, Math.PI * 2);
      ctx.fill();
      const gx = px + 29 * u, gw = pw - 37 * u;
      if (deploying) {
        round(gx, ry + 3.6 * u, gw, 1.8 * u, u);
        ctx.fillStyle = c.bar;
        ctx.fill();
        round(gx, ry + 3.6 * u, gw * Math.min(1, phase / 0.62), 1.8 * u, u);
        ctx.fillStyle = c.deploy;
        ctx.fill();
      } else {
        // Load line, scrolling to the left.
        ctx.beginPath();
        for (let i = 0; i < POINTS; i++) {
          const x = gx + (gw * i) / (POINTS - 1);
          const y = ry + 7.4 * u - load(r, i * 0.45 + t / 700) * 5.6 * u;
          i ? ctx.lineTo(x, y) : ctx.moveTo(x, y);
        }
        ctx.strokeStyle = c.line;
        ctx.lineWidth = Math.max(1, u * 0.45);
        ctx.lineJoin = "round";
        ctx.stroke();
      }
    }
    ctx.restore();

    // Waves in front of the panel's foot.
    for (let k = 0; k < 3; k++) {
      ctx.beginPath();
      ctx.moveTo(0, h);
      for (let x = 0; x <= w; x += w / 48) ctx.lineTo(x, waveY(x, t, k));
      ctx.lineTo(w, h);
      ctx.closePath();
      ctx.fillStyle = c.wave[k];
      ctx.fill();
    }
  }

  // The logo, drawn from the same numbers as brand/gen-logo.mjs (grid of 64).
  function boat(x, y, k, c) {
    const poly = (pts, fill) => {
      ctx.beginPath();
      pts.forEach(([a, b], i) => (i ? ctx.lineTo(x + a * k * u, y + b * k * u) : ctx.moveTo(x + a * k * u, y + b * k * u)));
      ctx.closePath();
      ctx.fillStyle = fill;
      ctx.fill();
    };
    poly([[30, 7], [30, 37], [7.5, 37]], c.sail);
    poly([[34, 13], [34, 37], [52, 37]], c.jib);
    poly([[26, 49], [38, 49], [32, 57]], c.keel);
    poly([[6, 41], [58, 41], [50, 49], [14, 49]], c.hull);
  }

  function loop(now) {
    raf = requestAnimationFrame(loop);
    if (now - last < 1000 / 50) return;
    last = now;
    draw(now);
  }
  new ResizeObserver(() => { size(); draw(frozen || last || performance.now()); }).observe(canvas);
  size();
  return {
    play() { if (!raf) raf = requestAnimationFrame(loop); },
    pause() { cancelAnimationFrame(raf); raf = 0; },
    still() { frozen = t0 + DEPLOY * 0.8; draw(frozen); },
    redraw() { draw(frozen || last || performance.now()); },
  };
}
