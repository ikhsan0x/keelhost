<script lang="ts">
	import { when } from '#lib/panel.svelte.ts';
	let {
		values,
		label,
		max,
		times,
		format = (n) => n.toFixed(1),
		second,
		height = 48
	}: {
		values: (number | null)[];
		label: string;
		max?: number;
		times: number[];
		format?: (n: number) => string;
		second?: (number | null)[];
		height?: number;
	} = $props();
	const width = 500;
	const scale = $derived(max ?? Math.max(...values.map((v) => v ?? 0), 1));
	const x = (i: number) => (width * (times[i]! - times[0]!)) / Math.max(1, times.at(-1)! - times[0]!);
	const y = (v: number) => height - 3 - (height - 6) * Math.min(1, v / scale);
	function line(data: (number | null)[]) {
		return data
			.map((v, i) => (v == null ? '' : (data[i - 1] == null ? 'M' : 'L') + x(i) + ',' + y(v)))
			.join(' ');
	}
</script>

<svg
	role="img"
	aria-label={label}
	viewBox={'0 0 ' + width + ' ' + height}
	preserveAspectRatio="none"
	class="w-full"
	{height}
>
	{#if second}
		{#each [0, 25, 50, 75, 100] as v}
			<path d={'M0 ' + y(v) + 'h500'} stroke="#dee7e2" stroke-dasharray="4 4" />
		{/each}
		<path d={line(second)} stroke="#8666dc" fill="none" stroke-width="2" vector-effect="non-scaling-stroke" />
	{/if}
	<path
		d={line(values)}
		fill="none"
		stroke="currentColor"
		stroke-width="2"
		vector-effect="non-scaling-stroke"
	/>
	{#each values as v, i}
		{#if v != null}
			{#if values[i - 1] == null && values[i + 1] == null}<circle
					cx={x(i)}
					cy={y(v)}
					r="3"
					fill="currentColor"
				/>{/if}
			<rect
				x={x(i) - width / values.length / 2}
				width={width / values.length}
				{height}
				fill="currentColor"
				class="opacity-0 hover:opacity-20"
			>
				<title>
					{when(times[i])} · {label}
					{format(v)}{second?.[i] != null ? ' · Memory ' + format(second[i]) : ''}
				</title>
			</rect>
		{/if}
	{/each}
</svg>
