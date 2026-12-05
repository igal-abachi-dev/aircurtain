// Interop client: the official MCP TypeScript SDK v1 (@modelcontextprotocol/sdk, the
// 2025-11-25 era) over Streamable HTTP.
// Usage: node client.mjs <url> [bearer-token] [plan-json]
//   plan: which tools to call, the same shape as client-v2.mjs's (without `ask`, which is
//   for the modern era), default (ac-fixture)
//         {"echo":{"name":"echo","arguments":{"text":"interop"}}}
//   with an optional "fail": a tool expected to fail, called with no arguments.
// Prints one JSON line: {protocolVersion, server, tools, toolDefs, echo, fail}.
import { Client } from '@modelcontextprotocol/sdk/client/index.js';
import { StreamableHTTPClientTransport } from '@modelcontextprotocol/sdk/client/streamableHttp.js';

const [url, token, planJson] = process.argv.slice(2);
if (!url) {
  console.error('usage: node client.mjs <url> [bearer-token] [plan-json]');
  process.exit(2);
}
const plan = planJson
  ? JSON.parse(planJson)
  : { echo: { name: 'echo', arguments: { text: 'interop' } } };
const headers = token ? { Authorization: `Bearer ${token}` } : {};
const transport = new StreamableHTTPClientTransport(new URL(url), { requestInit: { headers } });
const client = new Client({ name: 'aircurtain-interop', version: '0.0.0' });
try {
  await client.connect(transport);
  const tools = await client.listTools();
  const echo = await client.callTool(plan.echo);
  const fail = plan.fail ? await client.callTool({ name: plan.fail, arguments: {} }) : null;
  console.log(
    JSON.stringify({
      protocolVersion: transport.protocolVersion ?? null,
      server: client.getServerVersion(),
      tools: tools.tools.map((t) => t.name),
      toolDefs: tools.tools,
      echo,
      fail,
    }),
  );
  await client.close();
} catch (error) {
  console.error(`interop client failed: ${error?.stack ?? error}`);
  process.exit(1);
}
