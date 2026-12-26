# ADR-0031: Removing old images

- Status: proposed
- Date: 2026-12-26
- Decision maker: Kevin

## Context

Every deploy leaves an image behind, and since ADR-0015 each can be run again
as a rollback. Nothing ever removed one, so the disk of a server with
frequent deploys fills up with images nobody will use.

The panel knows which versions it offers for a rollback. Docker knows what
containers use. Neither knows both, and the server may hold images that
Keelhost did not make.

## Options

1. **`docker image prune -a` on a timer.** One call, but it removes every
   image without a container: also those kept for rollbacks, and those the
   owner pulled for other uses.
2. **By age.** Simple, but an app that is deployed once a year loses its
   only way back, and one deployed hourly keeps hundreds.
3. **Keep a number of versions per app** and remove the rest after a deploy.

## Recommendation

Option 3.

- **What stays:** the image of the running version and those of the last 5
  different versions before it, for each app. The number is a setting, 1 to
  50. Versions with the same image count once.
- **What goes** (`docker.clean_images`, protocol v15):
  - images that Keelhost built and the panel does not list as needed;
  - images that a deploy pulled and that no version needs any more, each
    named by the panel with its digest;
  - images without a name, as `docker image prune` removes them: what a
    failed build left, or an earlier version of a tag that moved on.
- **What always stays**, whatever the panel asks: images that any container
  uses, running or not; images with a name that is not Keelhost's or not of
  the repository the panel named; everything else on the server. The helper
  never tells Docker to force a removal, so Docker's own refusal is a second
  check.
- **When.** After a deploy, a rollback or the deletion of an app, if that
  left something behind, and when the owner presses the button. It runs as
  part of the job, so never next to a deploy, whose new image belongs to
  nothing yet; the helper also holds the lock for builds. A cleanup that
  fails does not fail the deploy.
- **Rollback.** A version whose built image is gone is no longer offered. A
  pulled one still is, because it can be pulled again by its digest.

## Decision

(Filled in when the status becomes `accepted`.)

## Consequences

- After the update, the first deploy of any app removes the images of all
  versions beyond the last 5 of every app. The owner can raise the number
  before that.
- An image that the owner pulled by hand and that lost its name goes too. An
  owner who wants to keep one gives it a tag.
- The space an image takes is not known before it is gone, because Docker
  counts the steps of a build as images that share it. The panel shows the
  total and, where Docker can tell, a lower bound.
- The build cache of Docker's classic builder consists of those steps, so
  removing an old image also removes the steps only it used. The next build
  may take longer.
- A registry that deletes an old image also takes away that rollback.
