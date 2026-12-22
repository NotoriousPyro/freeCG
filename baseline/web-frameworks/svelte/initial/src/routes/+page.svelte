<script lang="ts">
  import Card from '$lib/Card.svelte';
  import { cart } from '$lib/stores';
  import { goto } from '$app/navigation';
  import { total } from '$lib/math';
  let open = $state(false);
  function go() { goto('/blog'); return total([1]); }
</script>
<Card title="x" />
<button onclick={go}>{total($cart)}</button>
