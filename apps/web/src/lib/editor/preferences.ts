export const defaults = {
	theme: 'dark',
	font: 14,
	size: 4,
	tabs: false,
	wrap: false,
	numbers: true,
	active: true,
	spaces: false,
	brackets: true,
	close: true,
	complete: true,
	folds: true,
	format: false
};
export type Preferences = typeof defaults;
export const preferenceKey = 'keelhost.editor.v1';
export function preferences(): Preferences {
	const result = { ...defaults };
	try {
		const data = JSON.parse(localStorage.getItem(preferenceKey) ?? '{}');
		for (const key of Object.keys(defaults) as (keyof Preferences)[]) {
			if (typeof defaults[key] === 'boolean' && typeof data[key] === 'boolean')
				Object.assign(result, { [key]: data[key] });
		}
		if (['light', 'dark', 'system'].includes(data.theme)) result.theme = data.theme;
		if (Number.isInteger(data.font) && data.font >= 12 && data.font <= 24) result.font = data.font;
		if ([2, 4, 8].includes(data.size)) result.size = data.size;
	} catch {
		/* Preferences are optional in private browsing. */
	}
	return result;
}
export const parsers = new Map(
	Object.entries({
		javascript: 'babel',
		jsx: 'babel',
		typescript: 'typescript',
		tsx: 'typescript',
		json: 'json',
		css: 'css',
		html: 'html',
		markdown: 'markdown',
		yaml: 'yaml'
	})
);
export async function pretty(text: string, language: string, prefs: Preferences) {
	const parser = parsers.get(language);
	if (!parser) return text;
	const { format } = await import('prettier/standalone');
	const plugins =
		parser === 'html'
			? [await import('prettier/plugins/html')]
			: parser === 'markdown'
				? [await import('prettier/plugins/markdown')]
				: parser === 'yaml'
					? [await import('prettier/plugins/yaml')]
					: parser === 'css'
						? [await import('prettier/plugins/postcss')]
						: [
								await import('prettier/plugins/estree'),
								parser === 'typescript'
									? await import('prettier/plugins/typescript')
									: await import('prettier/plugins/babel')
							];
	return format(text, {
		parser,
		plugins,
		tabWidth: prefs.size,
		useTabs: prefs.tabs,
		endOfLine: 'lf',
		embeddedLanguageFormatting: 'off'
	});
}
