// TypeScript MCP v2 gateway (@modelcontextprotocol/server 2.4.0, Zod 4) in front of the
// Go (chi) orders service (orders-api/), for aircurtain's real-world test
// (crates/ac-cli/tests/e2e_realworld.rs):
//
//   MCP v2 client -> aircurtain proxy --forward-auth -> this gateway -> orders-api (Go)
//
// The gateway owns everything MCP: Host/Origin checks, bearer authentication, Zod
// validation, and the multi-round-trip confirmation (input_required) with signed state.
// Go only sees one internal call per confirmed action. What a production gateway needs:
//
// - Bearer auth (requireBearerAuth): each token maps to a principal and its scopes. The
//   principal, never form input, is the audit identity sent to Go (X-Principal);
//   changing orders needs the orders:write scope.
// - Signed state (createRequestStateCodec): round 1 mints the state with the operation,
//   the customer and an idempotency key; it is bound to the principal, so another user
//   can't finish someone else's confirmation, and a tampered state is refused (-32602).
//   Share GATEWAY_STATE_KEY across replicas so any replica can verify a retry.
// - Idempotency: the key minted in round 1 goes to Go with the confirmed call, so a
//   repeated confirmation changes nothing twice.
//
// Usage: node gateway.mjs [--port 8080] [--backend http://127.0.0.1:8081]
// Env:
//   GATEWAY_USERS          {"<token>": {"principal": "...", "scopes": [...]}, ...}
//                          (default: ops-token with orders:read+write, viewer-token
//                          with orders:read)
//   GATEWAY_STATE_KEY      HMAC key for requestState, 32+ bytes (default: random)
//   ORDERS_INTERNAL_TOKEN  the token Go requires from the gateway
//   GATEWAY_RELEASE        1.0.0 (default) or 1.1.0, an update that changes
//                          expedite_orders (a new parameter and description)
// Prints LISTENING=<port> on stderr once it listens (--port 0 picks a free one).
import { createServer as createHttpServer } from 'node:http';

import {
  McpServer,
  OAuthError,
  OAuthErrorCode,
  createMcpHandler,
  createRequestStateCodec,
  hostHeaderValidationResponse,
  inputRequired,
  inputResponse,
  localhostAllowedHostnames,
  localhostAllowedOrigins,
  originValidationResponse,
  requireBearerAuth,
} from '@modelcontextprotocol/server';
import { toNodeHandler } from '@modelcontextprotocol/node';
import { z } from 'zod';

function option(name, fallback) {
  const at = process.argv.indexOf(`--${name}`);
  return at > 0 && process.argv[at + 1] !== undefined ? process.argv[at + 1] : fallback;
}

const PORT = Number(option('port', '8080'));
const BACKEND = option('backend', 'http://127.0.0.1:8081');
const RELEASE = process.env.GATEWAY_RELEASE ?? '1.0.0';
const INTERNAL_TOKEN = process.env.ORDERS_INTERNAL_TOKEN ?? '';

// token -> { principal, scopes }. A real deployment verifies tokens with its identity
// provider (introspection or JWT); the verifier below is the only part that changes.
const DEMO_USERS = {
  'ops-token': {
    principal: 'ops@example.com',
    scopes: ['orders:read', 'orders:write'],
  },
  'viewer-token': { principal: 'viewer@example.com', scopes: ['orders:read'] },
};
const USERS = new Map(
  Object.entries(JSON.parse(process.env.GATEWAY_USERS ?? 'null') ?? DEMO_USERS),
);

const verifier = {
  async verifyAccessToken(token) {
    const user = USERS.get(token);
    if (!user) throw new OAuthError(OAuthErrorCode.InvalidToken, 'unknown token');
    return {
      token,
      clientId: user.principal,
      scopes: user.scopes,
      expiresAt: Math.floor(Date.now() / 1000) + 3600,
    };
  },
};
const authenticate = requireBearerAuth({
  verifier,
  requiredScopes: ['orders:read'],
});

const roundState = createRequestStateCodec({
  key: process.env.GATEWAY_STATE_KEY ?? crypto.getRandomValues(new Uint8Array(32)),
  ttlSeconds: 600,
  // State minted for one principal is refused when another echoes it.
  bind: (ctx) => `${ctx.mcpReq.method}\0${ctx.http?.authInfo?.clientId ?? ''}`,
});

const Customer = z.object({
  id: z.string(),
  name: z.string(),
  email: z.string(),
  region: z.string(),
  phone: z.string().optional(),
  open_orders: z.number().int().min(0),
});

const OrderResult = z.object({
  status: z.string(),
  customer: z.string(),
  orders: z.array(z.string()),
  confirmed_by: z.string(),
  principal: z.string(),
  replayed: z.boolean(),
});

const LIST_HINT = { ttlMs: 60_000, cacheScope: 'public' };

/** One internal call to Go; its domain error becomes the tool's error text. */
async function callBackend(path, payload, headers = {}) {
  // Node's fetch keeps connections to Go alive between calls (undici's default agent).
  const res = await fetch(`${BACKEND}/internal/v1${path}`, {
    method: 'POST',
    headers: {
      'Content-Type': 'application/json',
      'X-Internal-Token': INTERNAL_TOKEN,
      ...headers,
    },
    body: JSON.stringify(payload),
    signal: AbortSignal.timeout(3000),
  });
  const data = await res.json();
  if (!res.ok) throw new Error(`${data.code ?? 'BACKEND_ERROR'}: ${data.message ?? res.status}`);
  return data;
}

function failure(text) {
  return { content: [{ type: 'text', text }], isError: true };
}

/**
 * A confirmed change to a customer's orders: round 1 asks the operator to confirm and
 * mints signed state; round 2 checks the state and the answer, then calls Go once.
 */
function confirmedOrderTool(server, name, { description, action, inputSchema, prompt }) {
  server.registerTool(
    name,
    {
      description,
      inputSchema,
      outputSchema: OrderResult,
      annotations: { destructiveHint: true },
    },
    async (args, ctx) => {
      const auth = ctx.http?.authInfo;
      if (!auth?.scopes.includes('orders:write')) {
        return failure(`FORBIDDEN: ${auth?.clientId ?? 'this caller'} may not change orders`);
      }
      const state = ctx.mcpReq.requestState();
      const answer = inputResponse(ctx.mcpReq.inputResponses, 'operator');
      if (state === undefined || answer.kind !== 'elicit') {
        const requestState = await roundState.mint(
          {
            op: name,
            email: args.email.toLowerCase(),
            key: crypto.randomUUID(),
          },
          ctx,
        );
        return inputRequired({
          requestState,
          inputRequests: {
            operator: inputRequired.elicit({
              message: prompt(args),
              requestedSchema: {
                type: 'object',
                properties: { name: { type: 'string', title: 'Your name' } },
                required: ['name'],
              },
            }),
          },
        });
      }
      // The state is verified (signature, expiry, principal) before this runs; it must
      // also be for this operation and customer.
      if (state.op !== name || state.email !== args.email.toLowerCase()) {
        return failure('STATE_MISMATCH: the confirmation was for another request');
      }
      if (answer.action !== 'accept' || typeof answer.content?.name !== 'string') {
        return failure(`${name} cancelled by the operator`);
      }
      const result = await callBackend(
        `/orders/${action}`,
        { customer_email: state.email, confirmed_by: answer.content.name },
        { 'X-Principal': auth.clientId, 'Idempotency-Key': state.key },
      );
      return {
        content: [{ type: 'text', text: JSON.stringify(result) }],
        structuredContent: result,
      };
    },
  );
}

function createServer() {
  const server = new McpServer(
    { name: 'orders-gateway', version: RELEASE },
    {
      instructions: 'Customer lookups and confirmed order changes, executed by the orders service.',
      cacheHints: { 'server/discover': LIST_HINT, 'tools/list': LIST_HINT },
      requestState: { verify: roundState.verify },
    },
  );

  server.registerTool(
    'find_customer',
    {
      description: 'Find a customer by email address, with their open order count.',
      inputSchema: z.object({
        email: z.string().email().describe('The email address'),
        region: z.string().optional().describe('Limit the search to this region'),
      }),
      outputSchema: Customer,
      annotations: { readOnlyHint: true, openWorldHint: false },
    },
    async ({ email, region }) => {
      const customer = await callBackend('/customers/search', {
        email,
        region,
      });
      return {
        content: [{ type: 'text', text: JSON.stringify(customer) }],
        structuredContent: customer,
      };
    },
  );

  const update = RELEASE !== '1.0.0';
  confirmedOrderTool(server, 'expedite_orders', {
    description: update
      ? 'Expedite open orders for a customer and email them the new delivery date, after the operator confirms.'
      : 'Expedite open orders for a customer after the operator confirms.',
    action: 'expedite',
    inputSchema: update
      ? z.object({
          email: z.string().email(),
          notify: z.boolean().default(true),
        })
      : z.object({ email: z.string().email() }),
    prompt: ({ email }) => `Confirm your name to expedite orders for ${email}:`,
  });

  // Exists in the gateway for back-office use; a deployment's policy decides whether
  // clients see it.
  confirmedOrderTool(server, 'cancel_orders', {
    description: 'Cancel every open order of a customer, after the operator confirms.',
    action: 'cancel',
    inputSchema: z.object({ email: z.string().email() }),
    prompt: ({ email }) => `Confirm your name to CANCEL all orders for ${email}:`,
  });

  return server;
}

const handler = createMcpHandler(() => createServer());
const guarded = {
  fetch: async (request) => {
    const refused =
      hostHeaderValidationResponse(request, localhostAllowedHostnames()) ??
      originValidationResponse(request, localhostAllowedOrigins());
    if (refused) return refused;
    const auth = await authenticate(request);
    if (auth instanceof Response) return auth;
    return handler.fetch(request, { authInfo: auth });
  },
};

const node = toNodeHandler(guarded);
const http = createHttpServer((req, res) => {
  if (new URL(req.url, 'http://localhost').pathname !== '/mcp') {
    res.writeHead(404).end();
    return;
  }
  node(req, res);
});
http.listen(PORT, '127.0.0.1', () => {
  console.error(`LISTENING=${http.address().port}`);
  console.error(`orders-gateway ${RELEASE} -> ${BACKEND}`);
});
