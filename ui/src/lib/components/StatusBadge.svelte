<script lang="ts">
  import { statusClass } from '../timeline';

  let { status }: { status: string } = $props();
</script>

<span
  class="status-badge rounded px-1.5 text-[11px] font-medium {statusClass(status)}"
  data-status={status}
>
  {status}
</span>
