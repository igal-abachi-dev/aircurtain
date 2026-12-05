# Real-world stack: TypeScript MCP gateway + Go (chi) orders service

The application behind aircurtain's real-world test (`crates/ac-cli/tests/e2e_realworld.rs`). The main [README](../../../README.md#a-real-world-deployment-mcp-gateway-and-execution-engine) explains the architecture and what the test checks.

```text
client.mjs ──► aircurtain proxy :7400 ──► gateway.mjs :8080 ──► orders-api :8081
 MCP v2 client   --forward-auth             TypeScript MCP v2      Go (chi)
```

| File | What it is |
| --- | --- |
| `orders-api/main.go` | The execution engine: customer lookup, idempotent order changes, an audit log of the authenticated principal. Internal callers only (`X-Internal-Token`). |
| `gateway.mjs` | The MCP server (`@modelcontextprotocol/server` 2.4.0): bearer auth, Zod schemas, the confirmation round trip with signed `requestState`. `GATEWAY_RELEASE=1.1.0` simulates an update that changes `expedite_orders`. |
| `client.mjs` | The official v2 client (`@modelcontextprotocol/client` 2.4.0), pinned to 2026-07-28, answering the confirmation form as `Operator-1`. |
| `mcp-policy.yaml` | The deployment's policy: clients get `find_customer` and `expedite_orders`; `cancel_orders` stays hidden. |

## Run the test

Go 1.23+ and Node 22+, then:

```powershell
cd crates\ac-testkit\realworld
pnpm install
cd ..\..\..
cargo nextest run -p aircurtain --test e2e_realworld
```

Without Go, Node or the packages the test skips (it says why); with `AC_REQUIRE_REALWORLD=1`, as in CI, it fails instead.

## Run it by hand

Four terminals, from this folder. The demo tokens are `ops-token` (may change orders) and `viewer-token` (lookups only).

```powershell
# 1. the orders service
$env:ORDERS_INTERNAL_TOKEN = 'internal-secret'; cd orders-api; go run . -listen 127.0.0.1:8081

# 2. the gateway
$env:ORDERS_INTERNAL_TOKEN = 'internal-secret'; node gateway.mjs --port 8080 --backend http://127.0.0.1:8081

# 3. aircurtain in front of it, with this folder's policy
aircurtain proxy --listen 127.0.0.1:7400 --client-token ac-token --forward-auth --name orders --workspace . --upstream-url http://127.0.0.1:8080/mcp

# 4. a client session, then look at it
node client.mjs http://127.0.0.1:7400/mcp ops-token ac-token
aircurtain inspect
```

In the inspector you see the lookup, the failed lookups, both rounds of `expedite_orders` (the `input_required` answer with its `requestState`, then the retry with the operator's answer), and the refused `cancel_orders`. To pin the gateway, stop the proxy, run `aircurtain lock --server orders --workspace .`, and start it again. Then restart the gateway with `$env:GATEWAY_RELEASE = '1.1.0'`: the changed `expedite_orders` disappears from the tool list and calls to it are refused. To see the protections that are still the application's own, call the gateway directly (`node client.mjs http://127.0.0.1:8080/mcp viewer-token`) and look at Go's audit log:

```powershell
Invoke-RestMethod http://127.0.0.1:8081/internal/v1/audit -Headers @{ 'X-Internal-Token' = 'internal-secret' }
```
