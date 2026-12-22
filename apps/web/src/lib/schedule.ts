// Display helpers for schedules. The panel itself checks and computes them.

/** Common schedules, in UTC. */
export const PRESETS = [
	{ cron: '*/5 * * * *', name: 'Every 5 minutes' },
	{ cron: '0 * * * *', name: 'Every hour' },
	{ cron: '0 3 * * *', name: 'Every day at 03:00 UTC' },
	{ cron: '0 3 * * 1', name: 'Every Monday at 03:00 UTC' },
	{ cron: '0 3 1 * *', name: 'On the 1st of each month at 03:00 UTC' }
];

export const presetName = (cron: string) => PRESETS.find((p) => p.cron === cron)?.name;

/** One argument per line; line breaks at the end do not count. */
export const splitCommand = (text: string): string[] => text.replace(/[\r\n]+$/, '').split(/\r?\n/);

/** For display only: arguments with spaces are quoted so they can be told apart. */
export const showCommand = (command: string[]): string =>
	command.map((a) => (/^[^\s"]+$/.test(a) ? a : JSON.stringify(a))).join(' ');
