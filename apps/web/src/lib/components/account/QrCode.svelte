<script lang="ts">
	import { encode } from 'uqr';

	// Drawn here and not by a service: the text holds a secret.
	let { text, label }: { text: string; label: string } = $props();

	const code = $derived.by(() => {
		// Scanners need a light border of four modules.
		const { data, size } = encode(text, { ecc: 'M', border: 4 });
		const dark = data.flatMap((row, y) => row.flatMap((on, x) => (on ? `M${x} ${y}h1v1h-1z` : [])));
		return { size, dark: dark.join('') };
	});
</script>

<svg
	class="size-52 rounded-xl border border-line"
	viewBox={`0 0 ${code.size} ${code.size}`}
	shape-rendering="crispEdges"
	role="img"
	aria-label={label}
>
	<rect width={code.size} height={code.size} fill="#fff" />
	<path d={code.dark} fill="#000" />
</svg>
