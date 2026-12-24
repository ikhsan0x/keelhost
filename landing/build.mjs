// Builds the landing page: one static HTML file per language, from content.mjs.
// No dependencies. Run `node landing/build.mjs`; the site is written to landing/dist/.
// Set SITE_URL to the address the site is served from, for canonical links and the sitemap.
import { cpSync, existsSync, mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createHash } from "node:crypto";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import content from "./content.mjs";
import { icon } from "./icons.mjs";

const here = dirname(fileURLToPath(import.meta.url));
const out = join(here, "dist");
const site = (process.env.SITE_URL || content.url).replace(/\/$/, "");
const read = (p) => readFileSync(join(here, p), "utf8");
const esc = (s) =>
  String(s).replace(/[&<>"]/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" })[c]);
// Text fields in content.mjs are written by hand and may hold inline HTML (<em>, <code>, <a>).
const rich = (s) => String(s);
const hash = (s) => createHash("sha256").update(s).digest("hex").slice(0, 10);

rmSync(out, { recursive: true, force: true });
mkdirSync(join(out, "assets"), { recursive: true });
cpSync(join(here, "assets"), join(out, "assets"), { recursive: true, filter: (p) => !p.endsWith(".css") });
for (const f of content.copy ?? []) cpSync(join(here, f.from), join(out, f.to), { recursive: true });

// Inlined into each page, so the first paint needs no extra request.
const css = read("assets/style.css")
  .replace(/\/\*[\s\S]*?\*\//g, "")
  .replace(/\s+/g, " ")
  .replace(/\s*([{};,>])\s*/g, "$1")
  .replace(/:\s+/g, ":")
  .trim();
const version = hash(read("assets/app.js") + read("assets/hero.js") + read("assets/motion.js"));

function vars(t) {
  return Object.entries(t)
    .map(([k, v]) => `--${k}:${v}`)
    .join(";");
}
const theme = `:root,[data-theme="light"]{${vars(content.theme.light)}}[data-theme="dark"]{${vars(content.theme.dark)}}`;

function button(b, cls) {
  const ext = /^https?:/.test(b.href);
  return `<a class="btn ${cls}" href="${esc(b.href)}"${ext ? ' rel="noopener"' : ""}>${b.icon ? icon(b.icon) : ""}${esc(b.label)}</a>`;
}
const head = (s) =>
  `<div class="head" data-reveal>${s.kicker ? `<span class="kicker">${esc(s.kicker)}</span>` : ""}<h2 id="${s.id}-title">${rich(s.title)}</h2>${s.lead ? `<p>${rich(s.lead)}</p>` : ""}</div>`;

function codeBox(s, ui) {
  const tabs = s.tabs
    .map(
      (t, i) =>
        `<button type="button" role="tab" id="${s.id}-tab-${i}" aria-controls="${s.id}-panel-${i}" aria-selected="${i === 0}" tabindex="${i === 0 ? 0 : -1}">${esc(t.label)}</button>`,
    )
    .join("");
  const panels = s.tabs
    .map((t, i) => {
      const code = esc(t.code)
        .split("\n")
        .map((l) => (/^\s*(#|\/\/)/.test(l) ? `<span class="c-c">${l}</span>` : l.replace(/^(\$ |sudo |cargo |curl |node |keel |bun |git )/, '<span class="c-k">$1</span>')))
        .join("\n");
      return `<div class="panel" role="tabpanel" id="${s.id}-panel-${i}" aria-labelledby="${s.id}-tab-${i}"${i ? " hidden" : ""}><button class="copy" type="button" data-done="${esc(ui.copied)}">${esc(ui.copy)}</button><pre><code>${code}</code></pre>${t.note ? `<p class="note">${rich(t.note)}</p>` : ""}</div>`;
    })
    .join("");
  return `<div class="code" data-reveal data-delay="0.1"><div class="tabs" role="tablist" aria-label="${esc(s.title.replace(/<[^>]+>/g, ""))}">${tabs}</div>${panels}</div>`;
}

const blocks = {
  features: (s) =>
    `${head(s)}<div class="grid">${s.items
      .map((it, i) => `<article class="card" data-reveal data-delay="${(i % 3) * 0.08}"><div class="ic">${icon(it.icon)}</div><h3>${rich(it.title)}</h3><p>${rich(it.text)}</p></article>`)
      .join("")}</div>`,
  steps: (s) =>
    `${head(s)}<ol class="steps" style="--n:${s.items.length}" data-reveal>${s.items
      .map((it) => `<li><h3>${rich(it.title)}</h3><p>${rich(it.text)}</p></li>`)
      .join("")}</ol>`,
  code: (s, ui) =>
    `<div class="split"><div>${head(s)}${s.points ? `<ul class="checks" data-reveal>${s.points.map((p) => `<li>${icon("check")}<span>${rich(p)}</span></li>`).join("")}</ul>` : ""}</div>${codeBox(s, ui)}</div>`,
  shot: (s) =>
    `<div class="split"><div>${head(s)}${s.points ? `<ul class="checks" data-reveal>${s.points.map((p) => `<li>${icon("check")}<span>${rich(p)}</span></li>`).join("")}</ul>` : ""}${s.action ? `<p data-reveal>${button(s.action, "ghost")}</p>` : ""}</div><figure class="shot" data-reveal data-delay="0.1" style="margin:0"><img src="${s.image.src}" width="${s.image.w}" height="${s.image.h}" alt="${esc(s.image.alt)}" loading="lazy" decoding="async"></figure></div>`,
  table: (s) =>
    `${head(s)}<div class="table" data-reveal><table><thead><tr>${s.head.map((h) => `<th scope="col">${esc(h)}</th>`).join("")}</tr></thead><tbody>${s.rows
      .map((r) => `<tr>${r.map((c) => `<td>${rich(c)}</td>`).join("")}</tr>`)
      .join("")}</tbody></table></div>${s.after ? `<p data-reveal style="color:var(--muted);margin-top:1.25rem">${rich(s.after)}</p>` : ""}`,
  chips: (s) => `${head(s)}<div class="chips" data-reveal>${s.items.map((c) => `<span class="chip">${esc(c)}</span>`).join("")}</div>`,
  notice: (s) =>
    `<div class="notice" data-reveal role="note">${icon("alert")}<div><h3 id="${s.id}-title">${rich(s.title)}</h3><p>${rich(s.text)}</p></div></div>`,
  faq: (s) =>
    `${head(s)}<div class="faq">${s.items.map((q) => `<details data-reveal><summary>${rich(q.q)}</summary><p>${rich(q.a)}</p></details>`).join("")}</div>`,
  cta: (s) =>
    `<div class="cta" data-reveal><span class="orb a"></span><span class="orb b"></span><h2 id="${s.id}-title">${rich(s.title)}</h2><p>${rich(s.lead)}</p><div class="actions">${button(s.primary, "primary")}${s.secondary ? button(s.secondary, "ghost") : ""}</div></div>`,
};

function page(lang) {
  const t = content[lang];
  const other = lang === "en" ? "id" : "en";
  const depth = t.path === "/" ? "" : "../";
  const url = site + t.path;
  const alt = (l) => site + content[l].path;
  const ui = t.ui;
  const jsonld = [
    {
      "@context": "https://schema.org",
      "@type": "SoftwareApplication",
      name: content.name,
      description: t.description,
      url,
      applicationCategory: content.category,
      operatingSystem: content.os,
      license: content.license,
      codeRepository: content.repo,
      softwareVersion: content.version,
      inLanguage: t.locale.replace("_", "-"),
      offers: { "@type": "Offer", price: "0", priceCurrency: "USD" },
      image: `${site}/og.png`,
    },
  ];
  const faq = t.sections.find((s) => s.type === "faq");
  if (faq)
    jsonld.push({
      "@context": "https://schema.org",
      "@type": "FAQPage",
      inLanguage: t.locale.replace("_", "-"),
      mainEntity: faq.items.map((q) => ({
        "@type": "Question",
        name: q.q.replace(/<[^>]+>/g, ""),
        acceptedAnswer: { "@type": "Answer", text: q.a.replace(/<[^>]+>/g, "") },
      })),
    });

  const sections = t.sections
    .map((s) => {
      const label = s.type === "cta" || s.type === "notice" ? `${s.id}-title` : `${s.id}-title`;
      return `<section id="${s.id}"${s.alt ? ' class="alt"' : ""} aria-labelledby="${label}"><div class="wrap">${blocks[s.type](s, ui)}</div></section>`;
    })
    .join("\n");

  const stats = t.stats
    ? `<div class="stats" role="list">${t.stats
        .map(
          (x, i) =>
            `<div class="stat" role="listitem" data-reveal data-delay="${i * 0.07}"><b>${x.prefix ?? ""}<span data-to="${x.value}" data-dec="${x.dec ?? 0}">${x.start ?? x.value}</span>${x.suffix ?? ""}</b><span>${esc(x.label)}</span></div>`,
        )
        .join("")}</div>`
    : "";

  return `<!DOCTYPE html>
<html lang="${lang}" data-theme="light">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1, viewport-fit=cover">
<title>${esc(t.title)}</title>
<meta name="description" content="${esc(t.description)}">
<link rel="canonical" href="${url}">
<link rel="alternate" hreflang="en" href="${alt("en")}">
<link rel="alternate" hreflang="id" href="${alt("id")}">
<link rel="alternate" hreflang="x-default" href="${alt("en")}">
<meta name="robots" content="index, follow, max-image-preview:large">
<meta name="theme-color" content="${content.theme.light.bg}" data-light="${content.theme.light.bg}" data-dark="${content.theme.dark.bg}">
<meta property="og:type" content="website">
<meta property="og:site_name" content="${esc(content.name)}">
<meta property="og:title" content="${esc(t.title)}">
<meta property="og:description" content="${esc(t.description)}">
<meta property="og:url" content="${url}">
<meta property="og:image" content="${site}/og.png">
<meta property="og:image:width" content="1200">
<meta property="og:image:height" content="630">
<meta property="og:image:alt" content="${esc(t.ogAlt)}">
<meta property="og:locale" content="${t.locale}">
<meta property="og:locale:alternate" content="${content[other].locale}">
<meta name="twitter:card" content="summary_large_image">
<meta name="twitter:title" content="${esc(t.title)}">
<meta name="twitter:description" content="${esc(t.description)}">
<meta name="twitter:image" content="${site}/og.png">
<link rel="icon" href="${depth}favicon.svg" type="image/svg+xml">
<link rel="apple-touch-icon" href="${depth}apple-touch-icon.png">
<link rel="manifest" href="${depth}site.webmanifest">
<link rel="modulepreload" href="${depth}assets/app.js?v=${version}">
<script>(function(){var d=document.documentElement,t=null;try{t=localStorage.getItem("theme")}catch(e){}d.dataset.theme=t||(matchMedia("(prefers-color-scheme: dark)").matches?"dark":"light");d.classList.add("js")})()</script>
<style>${theme}${css}</style>
<script type="application/ld+json">${JSON.stringify(jsonld.length === 1 ? jsonld[0] : jsonld)}</script>
</head>
<body>
<a class="skip" href="#main">${esc(ui.skip)}</a>
<header class="top">
<div class="wrap">
<a class="brand" href="${depth || "./"}"><img src="${depth}${content.logo.header}" width="36" height="36" alt=""><span>${esc(content.name)}</span></a>
<nav class="nav" id="nav" aria-label="${esc(ui.navLabel)}">${t.nav.map((n) => `<a href="#${n.id}">${esc(n.label)}</a>`).join("")}</nav>
<div class="tools">
<a class="lang" href="${depth}${content[other].path.slice(1)}" hreflang="${other}" lang="${other}" aria-label="${esc(ui.switchLang)}">${lang === "en" ? "<b>EN</b><span>/ID</span>" : "<span>EN/</span><b>ID</b>"}</a>
<button class="icon-btn theme" type="button" aria-pressed="false" aria-label="${esc(ui.theme)}" title="${esc(ui.theme)}">${icon("moon", "moon")}${icon("sun", "sun")}</button>
<button class="icon-btn menu" type="button" aria-expanded="false" aria-controls="nav" aria-label="${esc(ui.menu)}">${icon("menu")}</button>
</div>
</div>
</header>
<main id="main" tabindex="-1">
<section class="hero" aria-labelledby="hero-title">
<div class="wrap split-hero">
<div class="intro">
<span class="badge"><i>${esc(t.hero.tag)}</i>${esc(t.hero.badge)}</span>
<h1 id="hero-title">${rich(t.hero.title)}</h1>
<p class="lead">${rich(t.hero.lead)}</p>
<div class="actions">${button(t.hero.primary, "primary")}${button(t.hero.secondary, "ghost")}</div>
</div>
<div class="visual" role="img" aria-label="${esc(t.hero.visual)}"><canvas width="560" height="560"></canvas><img class="mark" src="${depth}${content.logo.animated}" width="72" height="72" alt="" fetchpriority="low"></div>
</div>
<div class="wrap">${stats}</div>
</section>
${sections}
</main>
<footer>
<div class="wrap">
<div><a class="brand" href="${depth || "./"}" style="margin:0"><img src="${depth}${content.logo.footer}" width="36" height="36" alt="" loading="lazy"><span>${esc(content.name)}</span></a><p>${rich(t.footer.tagline)}</p><p>${rich(t.footer.legal)}</p></div>
<nav aria-label="${esc(ui.footerLabel)}">${t.footer.links.map((l) => `<a href="${esc(l.href)}"${/^https?:/.test(l.href) ? ' rel="noopener"' : ""}>${esc(l.label)}</a>`).join("")}</nav>
</div>
</footer>
<button class="to-top" type="button" aria-label="${esc(ui.toTop)}" title="${esc(ui.toTop)}"><svg class="ring" viewBox="0 0 36 36" aria-hidden="true"><circle cx="18" cy="18" r="15.9" pathLength="100"/></svg>${icon("up", "arrow")}</button>
<script type="module" src="${depth}assets/app.js?v=${version}"></script>
</body>
</html>
`;
}

for (const lang of ["en", "id"]) {
  const dir = join(out, content[lang].path);
  mkdirSync(dir, { recursive: true });
  writeFileSync(join(dir, "index.html"), page(lang));
}
writeFileSync(join(out, "robots.txt"), `User-agent: *\nAllow: /\n\nSitemap: ${site}/sitemap.xml\n`);
const links = ["en", "id"].map((l) => `<xhtml:link rel="alternate" hreflang="${l}" href="${site}${content[l].path}"/>`).join("");
writeFileSync(
  join(out, "sitemap.xml"),
  `<?xml version="1.0" encoding="UTF-8"?>\n<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9" xmlns:xhtml="http://www.w3.org/1999/xhtml">\n${["en", "id"]
    .map((l) => `<url><loc>${site}${content[l].path}</loc>${links}</url>`)
    .join("\n")}\n</urlset>\n`,
);
writeFileSync(
  join(out, "site.webmanifest"),
  `${JSON.stringify(
    {
      name: content.name,
      short_name: content.name,
      start_url: "./",
      display: "standalone",
      background_color: content.theme.dark.bg,
      theme_color: content.theme.dark.bg,
      icons: [
        { src: "favicon.svg", sizes: "any", type: "image/svg+xml" },
        { src: "apple-touch-icon.png", sizes: "180x180", type: "image/png" },
      ],
    },
    null,
    2,
  )}\n`,
);
if (!existsSync(join(out, "og.png"))) console.warn("warning: no og.png in the copied files");
console.log(`built ${content.name} landing page in ${out} for ${site}`);
