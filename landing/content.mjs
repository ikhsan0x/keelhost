// Everything the landing page says, in English and Indonesian. build.mjs turns it into HTML.
// Facts come from README.md and docs/; keep them in step when those change.
const repo = "https://github.com/ikhsan0x/keelhost";
const doc = (p) => `${repo}/blob/main/${p}`;
const demo = "https://ikhsan0x.github.io/keelhost/dashboard";

const version = "0.1.0";
const download = `# on the server
v=${version}
base=${repo}/releases/download/v$v
curl -fLO "$base/keelhost-$v-linux-amd64.tar.gz" \\
  -fLO "$base/SHA256SUMS" -fLO "$base/SHA256SUMS.sig"
curl -fLO https://raw.githubusercontent.com/ikhsan0x/keelhost/main/packaging/release/release-keys
ssh-keygen -Y verify -f release-keys -I keelhost-release \\
  -n keelhost-release -s SHA256SUMS.sig < SHA256SUMS
sha256sum --check --ignore-missing SHA256SUMS
tar -xzf "keelhost-$v-linux-amd64.tar.gz"`;
const install = `# preview every change, then install
cd "keelhost-$v"
sudo packaging/installer/install.sh --dry-run
sudo packaging/installer/install.sh`;
const keel = `sudo keel update                  # install the newest release
sudo keel ssh status              # who can log in with a key
sudo keel ssh harden --dry-run    # what would change
keel snapshots                    # backups in the bucket
keel restore latest               # download and check only`;

export default {
  name: "Keelhost",
  url: "https://ikhsan0x.github.io/keelhost",
  repo,
  version,
  license: "https://www.gnu.org/licenses/gpl-3.0.html",
  category: "DeveloperApplication",
  os: "Ubuntu 24.04, Debian 12",
  logo: { header: "logo-mark-animated.svg", footer: "logo-mark.svg", animated: "logo-animated.svg" },
  copy: [
    { from: "../brand/logo-animated.svg", to: "logo-animated.svg" },
    { from: "../brand/logo-mark-animated.svg", to: "logo-mark-animated.svg" },
    { from: "../brand/logo-mark.svg", to: "logo-mark.svg" },
    { from: "../brand/logo-dark.svg", to: "favicon.svg" },
    { from: "static", to: "." },
  ],
  theme: {
    light: {
      bg: "#F7FBF2", surface: "#FFFFFF", "surface-2": "#EEF6E6", text: "#0F2A25", muted: "#4C615B", border: "#D7E6CF",
      brand: "#0F3B34", "brand-strong": "#2F6B0A", "on-brand": "#E9FBD3", accent: "#3F7A0A", "accent-strong": "#9A5600", "on-accent": "#FFFFFF",
      link: "#1A6B57", warn: "#B45309", "code-bg": "#0F2A25", "code-text": "#E6F4EE", "code-comment": "#7FA79B", "code-key": "#C4F889",
      "cta-from": "#0F3B34", "cta-to": "#1C5A4D", "cta-text": "#EFFCE0",
    },
    dark: {
      bg: "#0A201C", surface: "#102E29", "surface-2": "#0C2622", text: "#E6F4EE", muted: "#9DB8AE", border: "#24473F",
      brand: "#C4F889", "brand-strong": "#C4F889", "on-brand": "#0F2A25", accent: "#7FE0C4", "accent-strong": "#FFB547", "on-accent": "#0F2A25",
      link: "#7FE0C4", warn: "#FBBF24", "code-bg": "#061512", "code-text": "#E6F4EE", "code-comment": "#6E9488", "code-key": "#C4F889",
      "cta-from": "#16443B", "cta-to": "#0F3B34", "cta-text": "#EFFCE0",
    },
  },

  en: {
    path: "/",
    locale: "en_US",
    title: "Keelhost: a lightweight, security-first hosting panel for small VPSes",
    description:
      "Self-hosted hosting panel for a 1 GB Linux VPS. Deploy container images, Dockerfiles from Git and static sites behind automatic HTTPS, with backups, monitoring and an audit log.",
    ogAlt: "The Keelhost logo: a sailing boat with two sails and a keel, drawn from 3-4-5 triangles.",
    ui: {
      skip: "Skip to content", navLabel: "Main", footerLabel: "Links", switchLang: "Baca dalam Bahasa Indonesia",
      theme: "Switch light or dark theme", menu: "Menu", toTop: "Back to top", copy: "Copy", copied: "Copied",
    },
    nav: [
      { id: "features", label: "Features" },
      { id: "panel", label: "Panel" },
      { id: "how", label: "How it works" },
      { id: "install", label: "Install" },
      { id: "faq", label: "FAQ" },
    ],
    hero: {
      tag: "Alpha",
      badge: "Open source, GPL-3.0 · built to stay small",
      title: "Host your apps on a <em>1 GB VPS</em>, safely",
      lead:
        "Keelhost is a self-hosted panel for small Linux servers. Deploy container images, Dockerfiles from Git and static sites behind automatic HTTPS, with backups, monitoring and an audit log.",
      primary: { label: "Try the live demo", href: demo, icon: "play" },
      secondary: { label: "View on GitHub", href: repo, icon: "github" },
      visual: "Animation: a server panel floats on waves while its apps report their load and one app at a time deploys and passes its health check.",
    },
    stats: [
      { value: 1, suffix: " GB", label: "of RAM is enough for the panel and your apps" },
      { value: 3, label: "open ports: SSH, HTTP and HTTPS" },
      { value: 14, label: "pages in the web panel, on desktop and mobile" },
      { value: 0, label: "panel ports open to the internet" },
    ],
    sections: [
      {
        type: "features", id: "features", kicker: "What it does",
        title: "A whole hosting stack, without a big server",
        lead: "Everything below works today in the alpha, with unit and integration tests, and several parts were run against the real tools.",
        items: [
          { icon: "rocket", title: "Deploy apps", text: "WordPress in one form, a public container image, a Git repository with a Dockerfile, or a static site from Git, public or private. A health check runs before traffic switches." },
          { icon: "box", title: "Isolated containers", text: "Each app gets its own Docker network, memory and CPU limits, runtime logs, and stop, start and restart buttons." },
          { icon: "lock", title: "Automatic HTTPS", text: "Caddy serves every app. With a Cloudflare API token, deploys also create the DNS records for each domain." },
          { icon: "database", title: "Databases and volumes", text: "A PostgreSQL or MariaDB server per app with dumps, a Redis for caching, and one persistent directory per app with a fixed size limit and a file manager." },
          { icon: "archive", title: "Backups that restore", text: "Daily restic backups to Cloudflare R2, AWS S3, Backblaze B2, Wasabi or MinIO, and <code>keel restore</code> onto a new server." },
          { icon: "chart", title: "Monitoring and alerts", text: "Host and container charts, alerts for a full disk, high memory, an app that is down or a failed backup, and a webhook for Slack or Discord. An assistant finds known causes and proposes fixes you approve." },
          { icon: "clock", title: "Scheduled tasks", text: "Run an app's command on a cron schedule, in its own container with a time limit, with history and an alert on failure." },
          { icon: "shield", title: "Security first", text: "Authenticator-app login, a fresh second factor for risky actions, a hash-chained audit log and secrets sealed with <code>systemd-creds</code>." },
          { icon: "key", title: "Key-only SSH, safely", text: "Switch to SSH keys only with an automatic rollback if you lock yourself out, plus automatic security updates." },
        ],
      },
      {
        type: "shot", id: "panel", alt: true, kicker: "The panel",
        title: "See the whole server at a glance",
        lead: "Server usage, recent activity and the health of every app on one page. The live demo runs in your browser with sample data.",
        points: ["Charts for CPU, memory and disk over 1 hour to 7 days", "Every app with its health, restarts and response time", "An audit log of who did what, and when"],
        action: { label: "Open the live demo", href: demo, icon: "arrow" },
        image: { src: "dashboard.webp", w: 1200, h: 750, alt: "The Keelhost dashboard with CPU, memory and disk usage, a resource chart, recent activity and the list of applications." },
      },
      {
        type: "steps", id: "how", kicker: "How it works",
        title: "Two processes, one narrow door",
        lead: "The panel never touches Docker or Caddy itself, and it is never exposed to the internet: you reach it through an SSH tunnel.",
        items: [
          { title: "You, over SSH", text: "Your browser reaches the panel through an SSH tunnel to <code>127.0.0.1:8470</code>." },
          { title: "The panel", text: "<code>keelhost</code> runs as a non-root user: API, web UI and job engine." },
          { title: "The helper", text: "A small root helper takes only typed operations from an allowlist, over a Unix socket checked with <code>SO_PEERCRED</code>." },
          { title: "Your apps", text: "Docker, Caddy, the firewall and volumes. Apps listen on <code>127.0.0.1</code>; Caddy serves them on 80 and 443." },
        ],
      },
      {
        type: "code", id: "install", alt: true, kicker: "Install",
        title: "From a fresh VPS to your first app",
        lead: "Download the signed release on your server, check it, then install.",
        points: [
          "Ubuntu 24.04 or Debian 12 with systemd 250 or newer",
          "At least 1 GB RAM and 5 GB free on <code>/var</code>",
          "A public IPv4 address and a domain you can point at it",
          "Ports 22, 80 and 443 open, nothing else",
        ],
        tabs: [
          { label: "1. Download", code: download, note: `Go on only when ssh-keygen prints <code>Good "keelhost-release" signature</code> and sha256sum prints <code>OK</code>. You can also <a href="${doc("README.md#1-get-keelhost")}">build it yourself</a>.` },
          { label: "2. Install", code: install, note: `The installer prints a setup token valid for 30 minutes. Every step: <a href="${doc("packaging/installer/README.md")}">installer README</a>.` },
          { label: "keel", code: keel, note: "The admin command you run on the server over SSH. <code>keel help</code> lists them all." },
        ],
      },
      {
        type: "notice", id: "alpha",
        title: "Alpha: use a fresh, disposable VPS",
        text: "The installer has passed on real Ubuntu 24.04 servers, but Debian 12 and the newest features have not been tried on one yet. Please don't use it on a server you care about yet, and tell us what happened if you try it.",
      },
      {
        type: "faq", id: "faq", kicker: "FAQ",
        title: "Questions people ask first",
        items: [
          { q: "What server do I need?", a: "A fresh Ubuntu 24.04 or Debian 12 VPS with systemd 250 or newer, at least 1 GB RAM, 5 GB free on /var, a public IPv4 address and SSH login with a key." },
          { q: "Do I need Cloudflare?", a: "No. With a Cloudflare zone and an API token, deploys create the DNS records for you. Without it, you create the A and AAAA records yourself." },
          { q: "Why can't I open the panel from the internet?", a: "On purpose. The panel listens on 127.0.0.1 only and you reach it through an SSH tunnel, so there is one less door to attack." },
          { q: "Where do backups go?", a: "To an S3-compatible bucket: Cloudflare R2, AWS S3, Backblaze B2, Wasabi or MinIO, with restic, on a daily schedule." },
          { q: "Is it ready for production?", a: "Not yet. It is alpha software: try it on a fresh, disposable VPS." },
        ],
      },
      {
        type: "cta", id: "cta",
        title: "Take it for a sail",
        lead: "Click through the live demo in your browser, or read the tutorial and try it on a spare VPS.",
        primary: { label: "Try the live demo", href: demo, icon: "play" },
        secondary: { label: "Read the tutorial", href: `${repo}#tutorial-from-a-fresh-vps-to-your-first-app`, icon: "arrow" },
      },
    ],
    footer: {
      tagline: "A lightweight, security-first hosting panel for small Linux VPSes.",
      legal: "Open source under GPL-3.0.",
      links: [
        { label: "GitHub", href: repo },
        { label: "Live demo", href: demo },
        { label: "Architecture decisions", href: doc("docs/adr/README.md") },
        { label: "Security", href: doc("SECURITY.md") },
      ],
    },
  },

  id: {
    path: "/id/",
    locale: "id_ID",
    title: "Keelhost: panel hosting yang ringan dan mengutamakan keamanan untuk VPS kecil",
    description:
      "Panel hosting self-hosted untuk VPS Linux 1 GB. Deploy container image, Dockerfile dari Git dan situs statis di balik HTTPS otomatis, lengkap dengan backup, monitoring dan audit log.",
    ogAlt: "Logo Keelhost: perahu layar dengan dua layar dan lunas, digambar dari segitiga 3-4-5.",
    ui: {
      skip: "Langsung ke isi", navLabel: "Utama", footerLabel: "Tautan", switchLang: "Read in English",
      theme: "Ganti tema terang atau gelap", menu: "Menu", toTop: "Kembali ke atas", copy: "Salin", copied: "Tersalin",
    },
    nav: [
      { id: "features", label: "Fitur" },
      { id: "panel", label: "Panel" },
      { id: "how", label: "Cara kerja" },
      { id: "install", label: "Instalasi" },
      { id: "faq", label: "FAQ" },
    ],
    hero: {
      tag: "Alpha",
      badge: "Open source, GPL-3.0 · dibuat agar tetap kecil",
      title: "Host aplikasimu di <em>VPS 1 GB</em> dengan aman",
      lead:
        "Keelhost adalah panel self-hosted untuk server Linux kecil. Deploy container image, Dockerfile dari Git dan situs statis di balik HTTPS otomatis, lengkap dengan backup, monitoring dan audit log.",
      primary: { label: "Coba demo langsung", href: demo, icon: "play" },
      secondary: { label: "Lihat di GitHub", href: repo, icon: "github" },
      visual: "Animasi: panel server mengapung di atas ombak sementara aplikasinya melaporkan beban, dan satu per satu aplikasi di-deploy lalu lolos health check.",
    },
    stats: [
      { value: 1, suffix: " GB", label: "RAM cukup untuk panel dan aplikasimu" },
      { value: 3, label: "port terbuka: SSH, HTTP dan HTTPS" },
      { value: 14, label: "halaman di panel web, untuk desktop dan ponsel" },
      { value: 0, label: "port panel yang terbuka ke internet" },
    ],
    sections: [
      {
        type: "features", id: "features", kicker: "Fiturnya",
        title: "Satu tumpukan hosting utuh, tanpa server besar",
        lead: "Semua fitur di bawah sudah berjalan di versi alpha, dengan unit test dan integration test, dan beberapa bagian sudah dicoba dengan tool aslinya.",
        items: [
          { icon: "rocket", title: "Deploy aplikasi", text: "WordPress lewat satu formulir, container image publik, repositori Git dengan Dockerfile, atau situs statis dari Git, publik maupun privat. Health check dijalankan sebelum trafik dipindahkan." },
          { icon: "box", title: "Container yang terisolasi", text: "Setiap aplikasi punya jaringan Docker sendiri, batas memori dan CPU, log runtime, serta tombol stop, start dan restart." },
          { icon: "lock", title: "HTTPS otomatis", text: "Caddy menyajikan setiap aplikasi. Dengan API token Cloudflare, deploy juga membuat record DNS untuk setiap domain." },
          { icon: "database", title: "Database dan volume", text: "Server PostgreSQL atau MariaDB per aplikasi dengan dump, Redis untuk cache, dan satu direktori persisten per aplikasi dengan batas ukuran tetap dan file manager." },
          { icon: "archive", title: "Backup yang bisa di-restore", text: "Backup restic harian ke Cloudflare R2, AWS S3, Backblaze B2, Wasabi atau MinIO, dan <code>keel restore</code> ke server baru." },
          { icon: "chart", title: "Monitoring dan alert", text: "Grafik host dan container, alert untuk disk penuh, memori tinggi, aplikasi yang mati atau backup yang gagal, dan webhook untuk Slack atau Discord. Asisten mencari penyebab yang dikenal dan mengusulkan perbaikan yang kamu setujui dulu." },
          { icon: "clock", title: "Tugas terjadwal", text: "Jalankan perintah aplikasi dengan jadwal cron, di container sendiri dengan batas waktu, lengkap dengan riwayat dan alert saat gagal." },
          { icon: "shield", title: "Keamanan nomor satu", text: "Login dengan aplikasi authenticator, faktor kedua yang baru untuk aksi berisiko, audit log berantai hash dan secret yang disegel dengan <code>systemd-creds</code>." },
          { icon: "key", title: "SSH hanya kunci, dengan aman", text: "Beralih ke login SSH hanya dengan kunci, dengan rollback otomatis kalau kamu terkunci, plus update keamanan otomatis." },
        ],
      },
      {
        type: "shot", id: "panel", alt: true, kicker: "Panelnya",
        title: "Lihat seluruh server dalam sekali pandang",
        lead: "Pemakaian server, aktivitas terbaru dan kesehatan setiap aplikasi dalam satu halaman. Demo langsung berjalan di browsermu dengan data contoh.",
        points: ["Grafik CPU, memori dan disk dari 1 jam sampai 7 hari", "Setiap aplikasi dengan status kesehatan, restart dan waktu respons", "Audit log tentang siapa melakukan apa, dan kapan"],
        action: { label: "Buka demo langsung", href: demo, icon: "arrow" },
        image: { src: "dashboard.webp", w: 1200, h: 750, alt: "Dashboard Keelhost dengan pemakaian CPU, memori dan disk, grafik resource, aktivitas terbaru dan daftar aplikasi." },
      },
      {
        type: "steps", id: "how", kicker: "Cara kerja",
        title: "Dua proses, satu pintu yang sempit",
        lead: "Panel tidak pernah menyentuh Docker atau Caddy secara langsung, dan tidak pernah terbuka ke internet: kamu mengaksesnya lewat tunnel SSH.",
        items: [
          { title: "Kamu, lewat SSH", text: "Browsermu terhubung ke panel lewat tunnel SSH ke <code>127.0.0.1:8470</code>." },
          { title: "Panel", text: "<code>keelhost</code> berjalan sebagai user non-root: API, web UI dan job engine." },
          { title: "Helper", text: "Helper root yang kecil hanya menerima operasi bertipe dari allowlist, lewat Unix socket yang dicek dengan <code>SO_PEERCRED</code>." },
          { title: "Aplikasimu", text: "Docker, Caddy, firewall dan volume. Aplikasi listen di <code>127.0.0.1</code>; Caddy menyajikannya di port 80 dan 443." },
        ],
      },
      {
        type: "code", id: "install", alt: true, kicker: "Instalasi",
        title: "Dari VPS baru sampai aplikasi pertamamu",
        lead: "Unduh rilis yang sudah ditandatangani di servermu, periksa, lalu install.",
        points: [
          "Ubuntu 24.04 atau Debian 12 dengan systemd 250 atau lebih baru",
          "RAM minimal 1 GB dan ruang kosong 5 GB di <code>/var</code>",
          "Alamat IPv4 publik dan domain yang bisa diarahkan ke server",
          "Port 22, 80 dan 443 terbuka, selain itu tidak perlu",
        ],
        tabs: [
          { label: "1. Unduh", code: download, note: `Lanjutkan hanya kalau ssh-keygen menampilkan <code>Good "keelhost-release" signature</code> dan sha256sum menampilkan <code>OK</code>. Kamu juga bisa <a href="${doc("README.md#1-get-keelhost")}">build sendiri</a>.` },
          { label: "2. Install", code: install, note: `Installer mencetak setup token yang berlaku 30 menit. Semua langkahnya: <a href="${doc("packaging/installer/README.md")}">README installer</a>.` },
          { label: "keel", code: keel, note: "Perintah admin yang dijalankan di server lewat SSH. <code>keel help</code> menampilkan semuanya." },
        ],
      },
      {
        type: "notice", id: "alpha",
        title: "Alpha: pakai VPS baru yang siap dibuang",
        text: "Installer sudah lulus di server Ubuntu 24.04 sungguhan, tetapi Debian 12 dan fitur-fitur terbaru belum pernah dicoba di server sungguhan. Jangan dulu dipakai di server yang penting, dan kabari hasilnya kalau kamu mencobanya.",
      },
      {
        type: "faq", id: "faq", kicker: "FAQ",
        title: "Pertanyaan yang paling sering muncul",
        items: [
          { q: "Server seperti apa yang dibutuhkan?", a: "VPS Ubuntu 24.04 atau Debian 12 yang baru dengan systemd 250 atau lebih baru, RAM minimal 1 GB, ruang kosong 5 GB di /var, alamat IPv4 publik dan login SSH dengan kunci." },
          { q: "Apakah harus pakai Cloudflare?", a: "Tidak. Dengan zone dan API token Cloudflare, deploy membuat record DNS untukmu. Tanpanya, kamu membuat record A dan AAAA sendiri." },
          { q: "Kenapa panel tidak bisa dibuka dari internet?", a: "Memang disengaja. Panel hanya listen di 127.0.0.1 dan kamu mengaksesnya lewat tunnel SSH, jadi ada satu pintu serangan yang tertutup." },
          { q: "Backup disimpan di mana?", a: "Di bucket yang kompatibel dengan S3: Cloudflare R2, AWS S3, Backblaze B2, Wasabi atau MinIO, dengan restic, setiap hari." },
          { q: "Apakah sudah siap untuk production?", a: "Belum. Ini software alpha: coba di VPS baru yang siap dibuang." },
        ],
      },
      {
        type: "cta", id: "cta",
        title: "Ayo berlayar",
        lead: "Coba demo langsung di browsermu, atau baca tutorialnya lalu coba di VPS cadangan.",
        primary: { label: "Coba demo langsung", href: demo, icon: "play" },
        secondary: { label: "Baca tutorialnya", href: `${repo}#tutorial-from-a-fresh-vps-to-your-first-app`, icon: "arrow" },
      },
    ],
    footer: {
      tagline: "Panel hosting yang ringan dan mengutamakan keamanan untuk VPS Linux kecil.",
      legal: "Open source dengan lisensi GPL-3.0.",
      links: [
        { label: "GitHub", href: repo },
        { label: "Demo langsung", href: demo },
        { label: "Keputusan arsitektur", href: doc("docs/adr/README.md") },
        { label: "Keamanan", href: doc("SECURITY.md") },
      ],
    },
  },
};
