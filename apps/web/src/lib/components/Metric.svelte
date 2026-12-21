<script lang="ts">
	import type { Snippet } from 'svelte';
	import type Cpu from '@lucide/svelte/icons/cpu';
	let {
		icon: Icon,
		label,
		value,
		children
	}: { icon: typeof Cpu; label: string; value: string | number; children: Snippet } = $props();
</script>

<div class="card">
	<div class="flex items-center gap-2 text-muted text-xs sm:text-[13px] font-medium">
		<span class="chip max-sm:size-6"><Icon size={16} /></span>{label}
	</div>
	<strong class="block my-2 text-xl sm:text-[27px] tracking-tight font-semibold">{value}</strong>
	<div class="text-xs text-muted">{@render children()}</div>
</div>
