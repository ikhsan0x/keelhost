// Demo answers for volumes and images: growing, deleting, cleaning up.
import type { Schemas } from '#lib/panel.svelte.ts';
import { MIB, now } from '#lib/demo/data.ts';
import {
	detail, done, enqueue, fail, findApp, notFound, ok, record, state, stepUp, withApp,
	type App, type Handler
} from '#lib/demo/state.ts';

const MAX_MIB = 1048576;
const IMAGE_BYTES = 180 * MIB;

/** What a queued job is about, where its kind and app do not say it. */
const wanted = new Map<number, { database: boolean; size_mib: number }>();

const waits = (app: string) =>
	state.jobs.some((j) => j.app === app && (j.state === 'queued' || j.state === 'running'));

function volumes(): Schemas['VolumeList'] {
	const item = (app: string, database: boolean, size_bytes: number, used_bytes: number | null | undefined, attached: boolean) => ({
		app,
		database,
		size_bytes,
		used_bytes,
		mounted: true,
		attached,
		has_app: attached || (!database && !!findApp(app)),
		busy: waits(app),
		backed_up_at: database ? null : attached ? state.backups.last_success_at : now() - 41 * 86400
	});
	const used = state.apps.flatMap(({ slug, volume, database }) => [
		...(volume?.mounted ? [item(slug, false, volume.size_mib * MIB, volume.used_bytes, true)] : []),
		...(database?.started_at ? [item(slug, true, database.size_mib * MIB, database.used_bytes, true)] : [])
	]);
	const kept = state.leftovers.map((v) => item(v.app, v.database, v.size_bytes, v.used_bytes, false));
	return { checked_at: now() - 20, volumes: [...used, ...kept] };
}

const grow = (database: boolean): Handler =>
	stepUp(
		withApp((app, { body }) => {
			const { size_mib } = body as Schemas['GrowBody'];
			const have = database ? app.database : app.volume;
			if (!have) return fail(409, 'conflict', `the app has no ${database ? 'database' : 'volume'}`);
			if (size_mib <= have.size_mib || size_mib > MAX_MIB) {
				return fail(400, 'bad_request', `the volume has ${have.size_mib} MiB and can only get larger, up to ${MAX_MIB} MiB`);
			}
			const job = enqueue('grow_volume', app.slug);
			wanted.set(job.id, { database, size_mib });
			return ok(job, 202);
		})
	);

/** Keeps the data of a volume that its app no longer has. */
export function keepVolume(app: App): void {
	if (!app.volume?.mounted) return;
	const { size_mib, used_bytes } = app.volume;
	state.leftovers.push({ app: app.slug, database: false, size_bytes: size_mib * MIB, used_bytes: used_bytes ?? 0 });
}

function detach(app: App): Response {
	if (!app.volume) return fail(409, 'conflict', 'the app has no volume');
	if (app.source.kind === 'template') return fail(409, 'conflict', 'WordPress keeps its files in this volume');
	keepVolume(app);
	app.volume = null;
	record('app.volume.detach', app.slug);
	return ok(detail(app));
}

/** The images of an app, newest first: what runs, then what it can roll back to. */
function images(app: App): string[] {
	const usable = app.deployments.filter((d) => d.state === 'live' || d.can_roll_back);
	const digests = new Set(usable.flatMap((d) => d.image_digest ?? []));
	return [...digests].filter((d) => !state.images.gone.includes(d));
}

const tooOld = (app: App) => images(app).slice(state.images.keep_versions + 1);

function imagesView(): Schemas['ImagesView'] {
	const { keep_versions, unused } = state.images;
	const count = state.apps.flatMap(images).length + unused;
	const removable = state.apps.flatMap(tooOld).length + unused;
	return {
		count,
		total_bytes: count * IMAGE_BYTES,
		removable,
		removable_bytes: removable * IMAGE_BYTES,
		keep_versions
	};
}

function cleanImages(): void {
	for (const app of state.apps) {
		const old = tooOld(app);
		state.images.gone.push(...old);
		// An image from a registry can be downloaded again.
		if (app.source.kind === 'oci_image') continue;
		for (const d of app.deployments) if (d.image_digest && old.includes(d.image_digest)) d.can_roll_back = false;
	}
	state.images.unused = 0;
}

/** What a finished job did to the disk. */
export function finishDiskJob(job: Schemas['JobView']): void {
	if (job.kind === 'clean_images') cleanImages();
	const what = wanted.get(job.id);
	if (!what) return;
	wanted.delete(job.id);
	const app = findApp(job.app ?? '');
	if (job.kind === 'destroy_volume') {
		state.leftovers = state.leftovers.filter((v) => v.app !== job.app || v.database !== what.database);
	} else if (app && what.database) {
		if (app.database) app.database.size_mib = what.size_mib;
	} else if (app?.volume) {
		app.volume = { ...app.volume, size_mib: what.size_mib };
		// The alert says how full it is, so more room settles it.
		for (const a of state.alerts) if (a.subject === app.slug && a.kind === 'volume_full') a.resolved_at ??= now();
	}
}

export const diskRoutes: Record<string, Handler> = {
	'GET /api/volumes': () => ok(volumes()),
	'POST /api/apps/{slug}/volume/grow': grow(false),
	'POST /api/apps/{slug}/database/grow': grow(true),
	'DELETE /api/apps/{slug}/volume': stepUp(withApp(detach)),
	'DELETE /api/volumes/{app}/{of}': stepUp(({ params }) => {
		const database = params.of === 'database';
		const volume = volumes().volumes.find((v) => v.app === params.app && v.database === database);
		if (!volume) return notFound();
		if (volume.attached) return fail(409, 'conflict', `${volume.app} uses this volume`);
		const job = enqueue('destroy_volume', volume.app);
		wanted.set(job.id, { database, size_mib: 0 });
		return ok(job, 202);
	}),
	'GET /api/images': () => ok(imagesView()),
	'PUT /api/images/settings': stepUp(({ body }) => {
		const { keep_versions } = body as Schemas['ImageSettings'];
		if (!(keep_versions >= 1 && keep_versions <= 50)) return fail(400, 'bad_request', 'keep 1 to 50 versions');
		state.images.keep_versions = keep_versions;
		record('images.settings', '', String(keep_versions));
		return done();
	}),
	'POST /api/images/clean': stepUp(() => ok(enqueue('clean_images', null), 202))
};
