// Interop client: the official MCP TypeScript SDK v2 (@modelcontextprotocol/client, the
// 2026-07-28 spec line) over Streamable HTTP.
// Usage: node client-v2.mjs <url> <bearer-token> <pin|auto> [plan-json]
//   pin:  versionNegotiation { pin: '2026-07-28' }: modern era or fail (no fallback).
//   auto: probe with server/discover, fall back to the legacy initialize handshake.
//   plan: which tools to call, default (ac-fixture)
//         {"echo":{"name":"echo","arguments":{"text":"interop"}},"ask":"ask"}
//         for server-everything:
//         {"echo":{"name":"echo","arguments":{"message":"interop"}},"ask":"trigger-elicitation-request"}
//         optional "fail": a tool expected to fail, called with no arguments.
// Prints one JSON line: {protocolVersion, server, tools, toolDefs, echo, ask, fail}. `ask` names a
// multi-round-trip tool: in the modern era the SDK answers its input_required result (a
// form elicitation, answered with {name: "interop"}) and retries; in the legacy era, or
// when the server doesn't list it, `ask` is null.
import { Client, StreamableHTTPClientTransport } from '@modelcontextprotocol/client';

const MODERN = '2026-07-28';
const [url, token, mode = 'pin', planJson] = process.argv.slice(2);
const plan = planJson
  ? JSON.parse(planJson)
  : { echo: { name: 'echo', arguments: { text: 'interop' } }, ask: 'ask' };
if (!url || !['pin', 'auto'].includes(mode)) {
  console.error('usage: node client-v2.mjs <url> <bearer-token> <pin|auto>');
  process.exit(2);
}
const headers = token ? { Authorization: `Bearer ${token}` } : {};
const transport = new StreamableHTTPClientTransport(new URL(url), { requestInit: { headers } });
const client = new Client(
  { name: 'aircurtain-interop-v2', version: '0.0.0' },
  {
    capabilities: { elicitation: { form: {} } },
    versionNegotiation: { mode: mode === 'pin' ? { pin: MODERN } : 'auto' },
  },
);
const elicitations = [];
client.setRequestHandler('elicitation/create', async (request) => {
  elicitations.push(request.params.message);
  return { action: 'accept', content: { name: 'interop' } };
});
try {
  await client.connect(transport);
  const protocolVersion = client.getNegotiatedProtocolVersion() ?? null;
  const tools = await client.listTools();
  const names = tools.tools.map((t) => t.name);
  const echo = await client.callTool(plan.echo);
  const fail = plan.fail ? await client.callTool({ name: plan.fail, arguments: {} }) : null;
  let ask = null;
  if (protocolVersion === MODERN && plan.ask && names.includes(plan.ask)) {
    const result = await client.callTool({ name: plan.ask, arguments: {} });
    ask = { result, elicitations };
  }
  console.log(
    JSON.stringify({
      protocolVersion,
      server: client.getServerVersion() ?? null,
      tools: names,
      toolDefs: tools.tools,
      echo,
      ask,
      fail,
    }),
  );
  await client.close();
} catch (error) {
  console.error(`interop client v2 failed: ${error?.stack ?? error}`);
  process.exit(1);
}
