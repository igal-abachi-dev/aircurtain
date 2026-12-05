// The official MCP TypeScript SDK v2 client (@modelcontextprotocol/client, 2026-07-28)
// driving the orders gateway, as an MCP host would, through aircurtain's proxy.
//
// Usage: node client.mjs <url> <user-token> [aircurtain-token] [scenario]
//   user-token        the caller's own bearer token; `proxy --forward-auth` passes it to
//                     the gateway, which authenticates the user with it
//   aircurtain-token  the proxy's client token (X-Aircurtain-Token under --forward-auth);
//                     empty when calling the gateway directly
//   scenario          full (default): list, look up, a lookup that fails, a confirmed
//                     expedite (the elicitation is answered "Operator-1"), and a call to
//                     cancel_orders whether or not it is listed
//                     expedite: only the confirmed expedite
// Prints one JSON line with what each step returned; a call that throws is recorded
// as {"thrown": message}.
import { Client, StreamableHTTPClientTransport } from '@modelcontextprotocol/client';

const MODERN = '2026-07-28';
const [url, userToken, proxyToken = '', scenario = 'full'] = process.argv.slice(2);
if (!url || !userToken || !['full', 'expedite'].includes(scenario)) {
  console.error('usage: node client.mjs <url> <user-token> [aircurtain-token] [full|expedite]');
  process.exit(2);
}

const headers = { Authorization: `Bearer ${userToken}` };
if (proxyToken) headers['X-Aircurtain-Token'] = proxyToken;
const transport = new StreamableHTTPClientTransport(new URL(url), {
  requestInit: { headers },
});
const client = new Client(
  { name: 'orders-ops-console', version: '1.0.0' },
  {
    capabilities: { elicitation: { form: {} } },
    versionNegotiation: { mode: { pin: MODERN } },
  },
);

const elicitations = [];
client.setRequestHandler('elicitation/create', async (request) => {
  elicitations.push(request.params.message);
  return { action: 'accept', content: { name: 'Operator-1' } };
});

async function call(name, args) {
  try {
    return await client.callTool({ name, arguments: args });
  } catch (error) {
    return { thrown: String(error?.message ?? error) };
  }
}

try {
  await client.connect(transport);
  const out = {
    protocolVersion: client.getNegotiatedProtocolVersion() ?? null,
  };
  out.server = client.getServerVersion() ?? null;
  const { tools } = await client.listTools();
  out.tools = tools.map((t) => t.name);
  out.toolDefs = tools;
  if (scenario === 'full') {
    out.customer = await call('find_customer', { email: 'ada@example.com' });
    out.wrongRegion = await call('find_customer', {
      email: 'ada@example.com',
      region: 'us',
    });
    out.missingCustomer = await call('find_customer', {
      email: 'unknown@example.com',
    });
  }
  out.expedite = await call('expedite_orders', { email: 'ada@example.com' });
  out.elicitations = elicitations;
  if (scenario === 'full') {
    out.cancel = await call('cancel_orders', { email: 'ada@example.com' });
  }
  console.log(JSON.stringify(out));
  await client.close();
} catch (error) {
  console.error(`orders client failed: ${error?.stack ?? error}`);
  process.exit(1);
}
