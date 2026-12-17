<script lang="ts">
	let { label, ok }: { label: string; ok: boolean | null } = $props();
</script>

<span class="badge" class:ok={ok === true} class:bad={ok === false}>{label}</span>

<style>
	.badge {
		display: inline-block;
		padding: 0.15rem 0.6rem;
		border-radius: 999px;
		background: #e5e7eb;
		font-size: 0.85rem;
	}
	.ok {
		background: #d1fae5;
	}
	.bad {
		background: #fee2e2;
	}
</style>
