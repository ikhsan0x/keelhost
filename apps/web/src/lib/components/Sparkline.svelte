<script lang="ts">
	// A small line chart drawn with SVG attributes only, so it works under
	// the panel's strict CSP (no inline style attributes).
	let {
		values,
		label,
		max = null,
		height = 48
	}: { values: (number | null)[]; label: string; max?: number | null; height?: number } = $props();

	const width = 240;
	const points = $derived.by(() => {
		const nums = values.filter((v): v is number => v !== null && Number.isFinite(v));
		if (nums.length < 2) return '';
		const top = max ?? Math.max(...nums, 1e-9);
		const step = width / Math.max(values.length - 1, 1);
		return values
			.map((v, i) =>
				v === null ? null : `${(i * step).toFixed(1)},${(height - (Math.min(v, top) / top) * (height - 2) - 1).toFixed(1)}`
			)
			.filter(Boolean)
			.join(' ');
	});
</script>

<svg viewBox={`0 0 ${width} ${height}`} preserveAspectRatio="none" role="img" aria-label={label} class="spark">
	{#if points}
		<polyline points={points} fill="none" stroke="currentColor" stroke-width="1.5" vector-effect="non-scaling-stroke" />
	{:else}
		<text x="4" y={height / 2} font-size="11" fill="currentColor" opacity="0.6">Not enough data yet</text>
	{/if}
</svg>

<style>
	.spark {
		width: 100%;
		height: 3rem;
		color: #2563eb;
	}
</style>
