// Interop server: the official MCP TypeScript SDK v2 (@modelcontextprotocol/server 2.4.0,
// Zod 4), as a test target for `aircurtain proxy` (crates/ac-cli/tests/e2e_proxy.rs).
// The same three tools as ../interop-py/server.py, written the way the SDK intends a real
// server to be written, so the two SDKs can be compared on the wire through the proxy:
//
// - find_customer: explicit Zod input and output schemas; returns structuredContent plus
//   a text copy. `region` is optional, so the schema just leaves it out of `required`
//   (Python's SDK writes anyOf: [string, null]).
// - greet: asks the user's name with inputRequired.elicit; the SDK sends an
//   input_required result on 2026-07-28 and a mid-call elicitation/create on 2025-11-25.
//   The round state is signed (createRequestStateCodec), as the SDK recommends.
// - fail: throws; the SDK turns it into an isError result with the message as written.
//
// One factory serves both eras, over stdio (serveStdio) or Streamable HTTP
// (createMcpHandler behind node:http, with the SDK's Host/Origin checks in front).
// Usage: node server-ts.mjs [stdio | http <port>]
import { createServer as createHttpServer } from 'node:http';

import {
  McpServer,
  createMcpHandler,
  createRequestStateCodec,
  hostHeaderValidationResponse,
  inputRequired,
  inputResponse,
  localhostAllowedHostnames,
  localhostAllowedOrigins,
  originValidationResponse,
} from '@modelcontextprotocol/server';
import { StdioServerTransport, serveStdio } from '@modelcontextprotocol/server/stdio';
import { toNodeHandler } from '@modelcontextprotocol/node';
import { z } from 'zod';

const CUSTOMERS = new Map([
  ['ada@example.com', { id: 'c-1', name: 'Ada', email: 'ada@example.com', open_orders: 2 }],
  [
    'lin@example.com',
    { id: 'c-2', name: 'Lin', email: 'lin@example.com', phone: '+1-555-0100', open_orders: 0 },
  ],
]);

const Customer = z.object({
  id: z.string(),
  name: z.string(),
  email: z.string(),
  phone: z.string().optional(),
  open_orders: z.number().int().min(0),
});

const roundState = createRequestStateCodec({
  key: crypto.getRandomValues(new Uint8Array(32)),
  ttlSeconds: 600,
});

const LIST_HINT = { ttlMs: 60_000, cacheScope: 'public' };

function createServer() {
  const server = new McpServer(
    { name: 'aircurtain-interop-ts', version: '0.0.0' },
    {
      instructions: 'Customer lookups for the aircurtain interop tests.',
      cacheHints: { 'server/discover': LIST_HINT, 'tools/list': LIST_HINT },
      requestState: { verify: roundState.verify },
    },
  );

  server.registerTool(
    'find_customer',
    {
      description: 'Find a customer by email address, with their open order count.',
      inputSchema: z.object({
        email: z.string().describe('The email address'),
        region: z.string().optional().describe('Limit the search to this region'),
      }),
      outputSchema: Customer,
      annotations: { readOnlyHint: true, openWorldHint: false },
    },
    async ({ email }) => {
      const customer = CUSTOMERS.get(email.toLowerCase());
      if (!customer) throw new Error(`no customer with email ${email}`);
      return {
        content: [{ type: 'text', text: JSON.stringify(customer) }],
        structuredContent: customer,
      };
    },
  );

  server.registerTool(
    'greet',
    {
      description: 'Greet the user, asking for their name first.',
      inputSchema: z.object({}),
    },
    async (_args, ctx) => {
      const answer = inputResponse(ctx.mcpReq.inputResponses, 'name');
      if (answer.kind !== 'elicit') {
        return inputRequired({
          inputRequests: {
            name: inputRequired.elicit({
              message: 'Your name?',
              requestedSchema: {
                type: 'object',
                properties: { name: { type: 'string' } },
                required: ['name'],
              },
            }),
          },
        });
      }
      if (answer.action !== 'accept' || typeof answer.content?.name !== 'string') {
        return { content: [{ type: 'text', text: 'no name given' }], isError: true };
      }
      return { content: [{ type: 'text', text: `hello ${answer.content.name}` }] };
    },
  );

  server.registerTool(
    'fail',
    { description: 'Always fails, to show how errors reach the client.', inputSchema: z.object({}) },
    async () => {
      throw new Error('database unavailable');
    },
  );

  return server;
}

const [mode = 'stdio', port] = process.argv.slice(2);
if (mode === 'stdio') {
  serveStdio(() => createServer(), {
    transport: new StdioServerTransport(process.stdin, process.stdout),
    onerror: (error) => console.error('transport error:', error),
  });
} else if (mode === 'http' && port) {
  const handler = createMcpHandler(() => createServer());
  const guarded = {
    fetch: (request) =>
      hostHeaderValidationResponse(request, localhostAllowedHostnames()) ??
      originValidationResponse(request, localhostAllowedOrigins()) ??
      handler.fetch(request),
  };
  const node = toNodeHandler(guarded);
  createHttpServer((req, res) => {
    if (new URL(req.url, 'http://localhost').pathname !== '/mcp') {
      res.writeHead(404).end();
      return;
    }
    node(req, res);
  }).listen(Number(port), '127.0.0.1', () => console.error(`LISTENING=${port}`));
} else {
  console.error('usage: node server-ts.mjs [stdio | http <port>]');
  process.exit(2);
}
