<script>
  export let title;
  function pick() { return clean(title); }
  function clean(t) { return t; }
</script>
<h1 on:click={pick}>{clean(title)}</h1>
