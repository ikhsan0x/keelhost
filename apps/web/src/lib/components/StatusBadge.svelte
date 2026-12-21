<script lang="ts">
	let { label, ok }: { label: string; ok: boolean | null } = $props();
</script>

<span class="badge" class:ok={ok === true} class:bad={ok === false}>{label}</span>

<style>
	.badge {
		display: inline-flex;
		align-items: center;
		gap: 6px;
		background: #edf2ef;
		color: #52635e;
		border-radius: 2rem;
		padding: 4px 10px;
		font-size: 12px;
		font-weight: 550;
		white-space: nowrap;
	}
	.badge::before {
		content: '';
		background: currentColor;
		width: 6px;
		height: 6px;
		border-radius: 50%;
	}
	.ok {
		background: #e7f8ed;
		color: #087450;
	}
	.bad {
		background: #fee2e2;
		color: #b91c1c;
	}
</style>
