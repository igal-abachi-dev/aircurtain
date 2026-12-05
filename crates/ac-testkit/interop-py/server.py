"""Interop server: the official MCP Python SDK v2 (`mcp` 2.3.0, `MCPServer`), as a test
target for `aircurtain proxy` (crates/ac-cli/tests/e2e_proxy.rs).

It is written the way the SDK intends a real server to be written (typed tools, Pydantic
models, a resolver that asks the user), so the wire output is the SDK's own, including the
ways Python differs from the TypeScript SDK:

- `str | None` parameters become `anyOf: [{type: string}, {type: null}]`;
- a return annotation produces an `outputSchema` and `structuredContent`;
- an exception becomes an `isError` result whose text the SDK words itself;
- the asked-for name comes from `Resolve(...)` + `Elicit`, which the SDK turns into an
  `input_required` result on 2026-07-28 and a mid-call `elicitation/create` on 2025-11-25.

Usage: python server.py [stdio | http <port>]
"""

import sys
from typing import Annotated

from pydantic import BaseModel, Field

from mcp.server.mcpserver import Elicit, MCPServer, Resolve

mcp = MCPServer(
    "aircurtain-interop-py",
    instructions="Customer lookups for the aircurtain interop tests.",
)


class Customer(BaseModel):
    """A customer and their open orders."""

    id: str
    name: str
    email: str
    phone: str | None = None
    open_orders: int = Field(ge=0)


CUSTOMERS = {
    "ada@example.com": Customer(id="c-1", name="Ada", email="ada@example.com", open_orders=2),
    "lin@example.com": Customer(
        id="c-2", name="Lin", email="lin@example.com", phone="+1-555-0100", open_orders=0
    ),
}


@mcp.tool()
def find_customer(email: str, region: str | None = None) -> Customer:
    """Find a customer by email address, with their open order count."""
    customer = CUSTOMERS.get(email.lower())
    if customer is None:
        raise ValueError(f"no customer with email {email}")
    return customer


class Name(BaseModel):
    """What the greeting needs from the user."""

    name: str


def ask_name() -> Elicit[Name]:
    return Elicit("Your name?", Name)


@mcp.tool()
def greet(name: Annotated[Name, Resolve(ask_name)]) -> str:
    """Greet the user, asking for their name first."""
    return f"hello {name.name}"


@mcp.tool()
def fail() -> str:
    """Always fails, to show how errors reach the client."""
    raise RuntimeError("database unavailable")


if __name__ == "__main__":
    mode = sys.argv[1] if len(sys.argv) > 1 else "stdio"
    if mode == "stdio":
        mcp.run("stdio")
    elif mode == "http" and len(sys.argv) > 2:
        mcp.run("streamable-http", host="127.0.0.1", port=int(sys.argv[2]))
    else:
        print("usage: python server.py [stdio | http <port>]", file=sys.stderr)
        sys.exit(2)
