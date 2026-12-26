# ADR-0026: App templates, WordPress first

- Status: proposed
- Date: 2026-12-26
- Decision maker: Kevin

## Context

Many sites Keelhost's users look after run on WordPress (ADR-0005). It can be
deployed today as an image, but the official one does not run in a Keelhost
container: it wants root, port 80 and to change the mode of its volume. The
owner would also have to wire up the database by hand, and whoever opens the
new site first becomes its administrator.

## Options

1. **A template the panel knows.** Its files are part of the program, the
   server builds a small image on top of the official one.
2. **Our own image in a registry.** Faster to start, but needs a pipeline,
   signing and a new release for every WordPress and PHP update.
3. **A catalogue of templates from the internet** (Compose files). Large
   choice, but every entry would bring its own ports, mounts and privileges,
   which is what the helper refuses.

## Recommendation

Option 1, and only for software that needs more than an image. MariaDB and
Redis are services of an app instead (ADR-0027), so that any app can pick
them.

- **Source.** `template` is a fourth kind of source next to image, Dockerfile
  and static site. Its build context is compiled into the panel and goes
  through the same `docker.build_image` as a Git build. The helper gets no new
  operation, and loosens nothing: no capabilities, read-only root, `noexec`
  volume, uid 33.
- **Everything at once.** `POST /api/templates/wordpress` makes the app, its
  volume at `/var/www/html`, a MariaDB database, and queues both the database
  and the first deploy. A deploy waits, by the usual retries, until the
  database has started.
- **No open installer.** The owner types the title and administrator in the
  panel. The container sets the site up before its web server starts, and the
  installer pages always answer 403. The values are sealed like other
  variables and are deleted once the first version is live.
- **The site updates itself.** All of WordPress lives in the volume, as its
  own updater and plugins expect. A deploy builds with the newest PHP 8.4 and
  Apache; it never replaces the site's files.
- **No calls to itself through the internet.** The firewall stops containers
  from reaching their own server, which WordPress does for scheduled work and
  to check a plugin update. A loop in the container runs the schedule every
  minute, and requests to the site's own address go to the Apache next to it.
- **Uploads are not code.** PHP files in the uploads folder answer 403, as do
  hidden files, `wp-config.php` and copies that editors leave behind.
- **The kind is fixed.** An app cannot change to or from a template, and its
  volume path and database engine stay as the template needs them.

## Decision

(Filled in when the status becomes `accepted`.)

## Consequences

- WordPress needs about 125 MiB of memory for a small site and MariaDB about
  100 MiB, so a 1 GB server holds one or two sites.
- The first deploy downloads the official image, which takes about 820 MB on
  disk, and can take some minutes.
- An attacker who gets in through a plugin can change the site's files, as on
  any WordPress that updates itself. The container keeps it to that site.
- Rolling back brings back the PHP and Apache of a version, not the files.
- Email needs an SMTP plugin: the container has no mail server.
- A new template is a pull request with its files, a way to create it and
  tests, not a file an owner adds.
