<script>
  let requests = $state(0);
</script>

<main>
  <h1>RPC Optics</h1>
  <button onclick={() => requests += 1}>Record fixture request</button>
  <p>{requests} fixture requests</p>
</main>
