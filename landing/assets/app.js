// Theme toggle, language memory, menu, back-to-top, code tabs, counters,
// reveal-on-scroll (Motion) and the hero animation. No dependencies at load time.
const root = document.documentElement;
const reduce = matchMedia("(prefers-reduced-motion: reduce)");
const $ = (s, el = document) => el.querySelector(s);
const $$ = (s, el = document) => [...el.querySelectorAll(s)];
// Storage can be missing or blocked (private mode, sandboxed frames): never let that break the page.
const store = {
  get: (k) => { try { return localStorage.getItem(k); } catch { return null; } },
  set: (k, v) => { try { localStorage.setItem(k, v); } catch { /* not saved */ } },
};

// Theme: the inline script in <head> already set data-theme before the first paint.
const themeBtn = $(".theme");
const listeners = new Set();
export const onTheme = (fn) => listeners.add(fn);
function setTheme(theme, save) {
  root.dataset.theme = theme;
  themeBtn?.setAttribute("aria-pressed", String(theme === "dark"));
  for (const meta of $$('meta[name="theme-color"]')) meta.content = meta.dataset[theme];
  if (save) store.set("theme", theme);
  for (const fn of listeners) fn(theme);
}
setTheme(root.dataset.theme, false);
themeBtn?.addEventListener("click", () => setTheme(root.dataset.theme === "dark" ? "light" : "dark", true));
matchMedia("(prefers-color-scheme: dark)").addEventListener("change", (e) => {
  if (!store.get("theme")) setTheme(e.matches ? "dark" : "light", false);
});

// Language: remember the choice, so the switch link can be honoured on the next visit.
for (const a of $$(".lang")) a.addEventListener("click", () => store.set("lang", a.hreflang));

// Mobile menu.
const menu = $(".menu");
const nav = $(".nav");
menu?.addEventListener("click", () => {
  const open = nav.classList.toggle("open");
  menu.setAttribute("aria-expanded", String(open));
});
for (const a of $$(".nav a")) a.addEventListener("click", () => {
  nav.classList.remove("open");
  menu?.setAttribute("aria-expanded", "false");
});

// Header border and back-to-top button with a scroll progress ring.
const top = $(".top");
const toTop = $(".to-top");
let ticking = false;
function onScroll() {
  ticking = false;
  const y = scrollY;
  const max = root.scrollHeight - innerHeight;
  top?.classList.toggle("scrolled", y > 8);
  toTop?.classList.toggle("show", y > innerHeight * 0.6);
  toTop?.style.setProperty("--p", max > 0 ? (y / max).toFixed(3) : "0");
}
addEventListener("scroll", () => {
  if (!ticking) {
    ticking = true;
    requestAnimationFrame(onScroll);
  }
}, { passive: true });
onScroll();
toTop?.addEventListener("click", () => {
  scrollTo({ top: 0, behavior: reduce.matches ? "auto" : "smooth" });
  $("#main")?.focus({ preventScroll: true });
});

// Code tabs and copy buttons.
for (const box of $$(".code")) {
  const tabs = $$('[role="tab"]', box);
  const select = (tab) => {
    for (const t of tabs) {
      const on = t === tab;
      t.setAttribute("aria-selected", String(on));
      t.tabIndex = on ? 0 : -1;
      $(`#${t.getAttribute("aria-controls")}`).hidden = !on;
    }
  };
  tabs.forEach((tab, i) => {
    tab.addEventListener("click", () => select(tab));
    tab.addEventListener("keydown", (e) => {
      const step = { ArrowRight: 1, ArrowLeft: -1 }[e.key];
      if (!step) return;
      const next = tabs[(i + step + tabs.length) % tabs.length];
      select(next);
      next.focus();
    });
  });
}
for (const btn of $$(".copy")) btn.addEventListener("click", async () => {
  const text = $("code", btn.parentElement).innerText;
  try {
    await navigator.clipboard.writeText(text);
    const label = btn.textContent;
    btn.textContent = btn.dataset.done;
    setTimeout(() => (btn.textContent = label), 1600);
  } catch {
    // Clipboard blocked: leave the text selectable.
  }
});

// Counters: count up once, when they scroll into view.
function count(el) {
  const to = Number(el.dataset.to);
  const dec = Number(el.dataset.dec || 0);
  const fmt = new Intl.NumberFormat(root.lang, { minimumFractionDigits: dec, maximumFractionDigits: dec });
  if (reduce.matches) return void (el.textContent = fmt.format(to));
  const t0 = performance.now();
  const step = (t) => {
    const k = Math.min(1, (t - t0) / 1400);
    el.textContent = fmt.format(to * (1 - (1 - k) ** 3));
    if (k < 1) requestAnimationFrame(step);
  };
  requestAnimationFrame(step);
}

// Reveal on scroll with Motion (loaded after the first paint), with a plain fallback.
const show = (el) => el.classList.add("shown");
async function reveal() {
  const items = $$("[data-reveal]");
  if (reduce.matches || !("IntersectionObserver" in window)) {
    root.classList.add("no-motion");
    $$("[data-to]").forEach(count);
    return;
  }
  let motion = null;
  try {
    motion = await import("./motion.js");
  } catch {
    // Motion failed to load: the CSS transition below still shows everything.
  }
  const io = new IntersectionObserver((entries) => {
    for (const e of entries) {
      if (!e.isIntersecting) continue;
      io.unobserve(e.target);
      const el = e.target;
      const delay = Number(el.dataset.delay || 0);
      if (motion) {
        motion
          .animate(el, { opacity: [0, 1], transform: ["translateY(26px)", "none"] }, { duration: 0.7, delay, ease: [0.2, 0.8, 0.2, 1] })
          .finished.then(() => show(el), () => show(el));
      } else {
        el.style.transition = `opacity .7s ${delay}s, transform .7s ${delay}s`;
        show(el);
      }
      $$("[data-to]", el).forEach(count);
      if (el.matches(".steps")) el.classList.add("in");
    }
  }, { rootMargin: "0px 0px -8% 0px", threshold: 0.12 });
  for (const el of items) io.observe(el);
}
reveal();

// Hero animation: started when the browser is idle, paused when off screen or hidden.
const canvas = $(".visual canvas");
if (canvas) {
  const start = () =>
    import("./hero.js").then(({ default: hero }) => {
      const scene = hero(canvas, () => root.dataset.theme);
      onTheme(() => scene.redraw());
      if (reduce.matches) return scene.still();
      let visible = true;
      new IntersectionObserver(([e]) => {
        visible = e.isIntersecting;
        visible && !document.hidden ? scene.play() : scene.pause();
      }).observe(canvas);
      document.addEventListener("visibilitychange", () => (document.hidden || !visible ? scene.pause() : scene.play()));
    });
  "requestIdleCallback" in window ? requestIdleCallback(start, { timeout: 1500 }) : setTimeout(start, 400);
}
