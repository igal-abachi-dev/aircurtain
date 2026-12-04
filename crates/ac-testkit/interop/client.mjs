// Interop client: the official MCP TypeScript SDK over Streamable HTTP.
// Usage: node client.mjs <url> [bearer-token]
// Prints one JSON line: {protocolVersion, server, tools, echo}.
import { Client } from '@modelcontextprotocol/sdk/client/index.js';
import { StreamableHTTPClientTransport } from '@modelcontextprotocol/sdk/client/streamableHttp.js';

const [url, token] = process.argv.slice(2);
if (!url) {
  console.error('usage: node client.mjs <url> [bearer-token]');
  process.exit(2);
}
const headers = token ? { Authorization: `Bearer ${token}` } : {};
const transport = new StreamableHTTPClientTransport(new URL(url), { requestInit: { headers } });
const client = new Client({ name: 'aircurtain-interop', version: '0.0.0' });
try {
  await client.connect(transport);
  const tools = await client.listTools();
  const echo = await client.callTool({ name: 'echo', arguments: { text: 'interop' } });
  console.log(
    JSON.stringify({
      protocolVersion: transport.protocolVersion ?? null,
      server: client.getServerVersion(),
      tools: tools.tools.map((t) => t.name),
      echo,
    }),
  );
  await client.close();
} catch (error) {
  console.error(`interop client failed: ${error?.stack ?? error}`);
  process.exit(1);
}
