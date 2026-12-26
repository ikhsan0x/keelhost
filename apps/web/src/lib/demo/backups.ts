// The files of apps in the demo's backups (ADR-0023).
import type { Schemas } from '#lib/panel.svelte.ts';
import { GIB, hex, MIB } from '#lib/demo/data.ts';
import { enqueue, fail, ok, state, stepUp, withApp, type Handler } from '#lib/demo/state.ts';

const appOf = (id: string) =>
	state.backups.runs.flatMap((r) => r.volumes).find((v) => v.snapshot_id === id)?.app;

const isRestore = (job: Schemas['JobView']) => job.kind === 'restore_volume';
export const restoring = () =>
	state.jobs.some((j) => isRestore(j) && (j.state === 'queued' || j.state === 'running'));

export const backupVolumeRoutes: Record<string, Handler> = {
	'GET /api/backups/volumes': () =>
		ok(
			state.backups.runs.flatMap((r) =>
				r.volumes
					.filter((v) => v.snapshot_id)
					.map(
						(v) =>
							({
								id: v.snapshot_id!,
								time: new Date(r.started_at * 1000).toISOString(),
								app: v.app,
								restorable: state.apps.some((a) => a.slug === v.app && a.volume)
							}) satisfies Schemas['VolumeSnapshotView']
					)
			)
		),
	'POST /api/apps/{slug}/volume/restore': stepUp(
		withApp((app, { body }) => {
			const { snapshot } = body as Schemas['RestoreBody'];
			if (!app.volume) return fail(409, 'conflict', 'the app has no volume');
			if (state.backups.runs[0]?.state === 'running') return fail(409, 'conflict', 'a backup is already running');
			if (restoring()) return fail(409, 'conflict', 'a volume is being restored');
			const job = enqueue('restore_volume', app.slug);
			if (appOf(snapshot) !== app.slug)
				Object.assign(job, { state: 'failed', last_error: `the bucket has no such backup of ${app.slug}` });
			return ok(job, 202);
		})
	)
};
