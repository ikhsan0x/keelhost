# ADR-0015: Changing an app and rolling back

- Status: proposed
- Date: 2026-12-21
- Decision maker: Kevin

## Context

An app's source, port, limits and domains were fixed when it was created.
Changing one meant deleting the app. `JobKind::Rollback` existed but the
worker refused it, although the helper never removes an earlier image. Both
are basic features of every comparable panel, and neither needs new root
power: running a pinned image and applying a route already exist.

## Options

For what a rollback restores:

1. **Image only, everything else current.** Breaks when the port changed
   along with the image.
2. **Image and port, the rest current.** The port belongs to the image.
   Environment, limits, volume and domains belong to the app.
3. **A full snapshot, including environment values.** Closest to "as it was",
   but keeps every old secret, including ones rotated because they leaked,
   and can bring them back unnoticed.

For when an edit takes effect: at once with a hidden deploy, or on the next
deploy, as environment variables and volumes already do.

## Recommendation

Option 2, and edits that wait for the next deploy, except domains.

- **Settings.** `PUT /api/apps/{slug}` replaces source, port and limits with
  the checks used at creation. The running container is not touched. The
  slug and the volume are not part of it.
- **Domains.** `PUT /api/apps/{slug}/domains` replaces the list in one
  transaction (a domain of another app changes nothing and answers 409) and
  always queues `ApplyRoute`. Jobs of one app run one after another, so this
  also covers a deploy that read the old list. With nothing live the job
  does nothing; the first deploy sets the route.
- **Rollback.** `POST /api/apps/{slug}/deployments/{id}/rollback`. A
  deployment now records the image with its digest and the container port
  (migration `0007`), so it can run again after the source has changed. Only
  a version that was live and has been replaced qualifies; one that failed
  its health check does not. The rollback is a new deployment
  (`rollback_of`) on the same path as a deploy: the old image has to answer
  before the route moves, and a failure leaves the live version alone.
- **Images.** A local build is used as it is. A pulled image is pulled again
  by digest in case Docker's copy was cleaned up; if the registry refuses,
  the local copy is used.
- All three need a recent second factor and are written to the audit log.

## Decision

(Filled in when the status becomes `accepted`.)

## Consequences

- A rollback does not undo data: files in the volume and database changes
  made by the newer version stay. The confirmation says so.
- The app's source is not rolled back. The next deploy uses the source in
  Settings, which may be the version that was just rolled back from.
- Images are not pruned yet, so every earlier version can be run again and
  disk use grows with every build. A later cleanup has to keep the images it
  wants to offer for rollback.
- DNS records of a domain that was removed from an app are not deleted.
- An app shows its saved settings, which may be newer than the ones the
  running container started with.
