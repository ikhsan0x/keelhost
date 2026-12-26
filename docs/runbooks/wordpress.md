# Runbook: WordPress

The WordPress template (ADR-0026) makes an app with a volume for the whole
site and a MariaDB database.

## Create a site

1. **Apps**, **New app**, **WordPress**. Fill in the name, the domain, the
   title and the administrator, and press **Create and deploy**.
2. Without a Cloudflare token, point the domain at the server yourself.
3. Wait for the deployment to be live; the first one takes a few minutes.
   Log in at `https://<domain>/wp-admin`.

The panel deletes the administrator's password once the site is live.

## Updates

WordPress, plugins and themes update from the site's own dashboard, and small
WordPress updates install themselves. **Redeploy** builds with the newest
PHP 8.4 and Apache. It does not touch the site's files.

## Faster pages with Redis

1. Add Redis in the app's **Database** tab.
2. **Redeploy** the app when Redis runs.
3. In WordPress, install the plugin *Redis Object Cache* and enable it. It
   finds the address and password by itself.

## Email

The container has no mail server. Install an SMTP plugin and give it the
details of your mail provider.

## Another domain

The address is stored in WordPress. Add the new domain in the app's
**Settings** tab first, keep the old one, and then change both addresses in
WordPress under **Settings**, **General**.

## Backups

Every backup holds both parts of a site: the posts and settings in a dump of
its database, and the files, such as uploads and plugins, from its volume.

To go back, restore the files on the **Backups** page and load the dump of the
same backup (see [backups.md](backups.md) and [databases.md](databases.md)).
The two are saved minutes apart, so a picture uploaded in between can be
missing.

## It does not start

The **Logs** tab shows what the container wrote.

- **"WordPress needs the app's database"**: look at the **Database** tab. The
  deploy tries again by itself a few times; after that press **Deploy**.
- **The site could not be set up**: the log names the reason. Correct the
  `KEELHOST_*` variable in the **Environment** tab and press **Deploy**.
- **"Error establishing a database connection"**: the database was removed or
  is down. Its tab says why.
- **Out of memory**: raise the memory limit in **Settings**. The number of
  PHP processes follows it, about one for each 50 MiB.

## Not possible

- Uploads over 48 MiB in WordPress itself. The app's **Files** tab takes up
  to 100 MiB.
- PHP files in the uploads folder. Plugins that need them do not work.
- Multisite with a subdomain per site needs each one added as a domain.
