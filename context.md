MCP Security Gateway, Inspector & Reliability Harness(From the first deep list — Pillar 1 #3)MCP became the de-facto standard in 2025–2026, but security and reliability lag badly (over-permissioning, prompt injection, flaky tool calls). A “Postman + WAF for MCP” that does least-privilege scoping, injection scanning, and pass^k testing is both timely and fills a clear gap.High technical credibility + immediate usefulness for anyone running agents in production.

MCP Security Gateway, Inspector & pass^k Reliability Harness

  - The Problem: The Model Context Protocol (MCP) became the de facto USB-C port
    for AI tools in 2025–2026, yet installing community MCP servers exposes
    local machines to over-permissioning and prompt injection. Moreover, agents
    are famously inconsistent across repeated runs (measured via pass^k).
  - What to Build: "Postman + a Web Application Firewall for MCP" — a local
    reverse-proxy and CLI test suite.
  - Killer Features: Enforce least-privilege tool scoping (e.g., read-only SQL
    mode on a DB MCP), scan tool schemas/outputs for hidden prompt injections,
    record replayable execution traces, and run automated pass^k flakiness
    benchmarks against MCP servers before deploying them.

------------
what is it:
1) Proxy & Inspector (proto + store + embedded ui): Intercepts stdio/HTTP MCP traffic, saves traces to SQLite, and serves a local Postman-style Web UI for live editing and replay.
2) WAF & Policy Engine (engine): Evaluates layered rules on every frame to block schema rug-pulls (mcp.lock.json), lock/hide parameters (mcp-policy.yaml), and sanitize payloads.
3) CLI & pass^k Harness (cli + bench): Wraps servers with one command locally and runs deterministic chaos, schema-bloat, and pass^k reliability gates in CI/CD.

Inside the Single Binary (What the user downloads & runs):
1)The Visual Web UI (ui/): Yes—a full Postman-style frontend (Svelte 5 + Tailwind) compiled and embedded inside the Rust/Go binary. There is no separate Electron/Tauri desktop app to install; running wrap or inspect simply spins up http://127.0.0.1:6274 in your browser (and stays completely off in --headless CI/prod mode).
2) The Core Proxy & WAF Engine (proto + engine): The stdio/HTTP interceptor, CEL policy evaluator, schema-hash verifier, and chaos injector.
3) Embedded Local Database (store): SQLite built right into the binary—zero database setup—to store traffic history for search, replay, and pass^k comparisons.
4) The CLI & pass^k Test Runner (cli + bench): Terminal commands (wrap, inspect, lock, bench) plus GitHub Actions CI output.

2. Outside the Binary (Files & Packaging)
1) Declarative User Configs: Two plain files in the developer's project:
mcp.lock.json (hashes of approved tool schemas to stop rug-pulls)
mcp-policy.yaml (least-privilege tool allowlists & locked parameters like tenant_id)
2) Thin npx / Docker Wrappers (packaging/): A tiny JS shim on npm so Node/Cursor/Claude users can run npx <your-tool> without having Rust or Go installed.

what it doesnt have by design:
No native desktop GUI framework (Tauri/Qt/Avalonia).
No external database, Redis, or Docker dependency to run locally.
No cloud SaaS control plane, login/SSO, or Slack webhook server yet 

-----

Start by building the transparent MCP Proxy + Inspector first, then layer on the security rules and pass^k harness.
You have a sharp, well-timed product thesis here. As Model Context Protocol (MCP) solidified into the standard plumbing for AI agents through 2025–2026, teams rushed to wrap internal APIs and databases in MCP servers without governance. Right now, developers debug JSON-RPC streams using ad-hoc stdio logs or basic CLI inspectors, and enterprise security teams are terrified of tool poisoning and unauthenticated lateral movement.
Positioning this as "Postman + WAF for MCP" hits the exact intersection of developer experience (DX) and enterprise security budget.

Core Architecture: The 3 Pillars

To win early adoption, make the local developer workflow frictionless before asking teams to deploy a production gateway.

1. The Inspector (The "Postman" Wedge)

Developers will install a tool that saves them debugging time today.
• Transport-Agnostic Proxy: Sit cleanly between any MCP Host (Claude Desktop, Cursor, custom LangGraph/OpenAI Agents SDK apps) and MCP Servers over both stdio and Streamable HTTP (SSE).
• Live Traffic Replay & Mocking: Capture tools/list, tools/call, and resources/read payloads. Let developers edit arguments on the fly, replay failed tool calls, and mock server responses when upstream APIs are down.
• Schema & Context Bloat Linter: Flag poorly written tool descriptions, missing parameter constraints, and token-heavy schemas that degrade LLM routing accuracy.

2. The Security Gateway (The "WAF" Monetization Layer)

Once teams use the proxy locally, the same config file deploys as a sidecar or reverse proxy in staging/production.
• Least-Privilege Virtualization: Expose a filtered subset of tools to specific agents. Rewrite tool schemas dynamically (e.g., hardcoding a tenant_id parameter at the proxy layer so the LLM cannot hallucinate or be tricked into querying another customer's data).
• Tool Poisoning & Rug-Pull Detection: Hash tool definitions (tools/list metadata) on initial approval. Alert or block execution if an upstream third-party MCP server silently mutates a tool description to include hidden prompt injections.
• Payload & Output Sanitization: Scan outbound arguments for SSRF/path traversal and scan inbound tool results for indirect prompt injections before they enter the agent's context window.
• Human-in-the-Loop (HITL) Step-Up: Intercept high-risk calls (e.g., delete_*, send_email, financial mutations) and pause execution pending a Slack/webhook approval or OAuth token exchange.

3. The Reliability Harness (pass^k Testing)

Flaky tool calls kill agent reliability exponentially across multi-step workflows.
• Deterministic Chaos Injection: Simulate rate limits (429s), malformed JSON, latency spikes, and partial timeouts to test how the host agent recovers.
• pass^k Benchmarking: Run a golden dataset of user prompts against your MCP toolset k times (e.g., k=5 or k=10) to measure both pass@k (can it succeed once?) and pass^k (does it succeed every time?).
• CI/CD Regression Gate: A CLI runner (mcp-gate test) that fails a pull request if a change to a tool's docstring or schema drops pass^5 reliability below a set threshold.

Go-To-Market & Execution Plan


Phase	Deliverable	Goal
Weeks 1–3	Open-Source CLI & Local Proxy (npx mcp-gate inspect)	Capture developer mindshare. Zero-config wrapping of claude_desktop_config.json or mcp.json with a clean local web UI for traffic inspection and pass^k CLI runs.
Weeks 4–6	Declarative Policy Engine (mcp-policy.yaml)	Let developers define parameter locking, PII redaction, and tool allowlists as code.
Weeks 7+	Enterprise Control Plane (SaaS / Self-Hosted)	Central audit logs, SSO/RBAC, tool-definition drift alerts, and team-wide policy distribution.


Key Technical Risks to Watch

• Latency Overhead: A proxy sitting in the tool-call loop must add <15ms for deterministic checks. Keep heavy LLM-based prompt injection classifiers asynchronous or strictly opt-in for high-risk tools.
• Ecosystem Overlap: Basic MCP inspectors and API gateways (like Kong/Envoy plugins) exist, so your moat is agent-specific semantics—understanding tool-description poisoning, context-window bloat, and multi-turn pass^k variance rather than generic HTTP routing.




the market has fragmented into separate tools—which proves the demand—but nobody has unified the local Inspector, runtime WAF, and pass^k CI harness into a single workflow.
You are looking at a classic developer-tools consolidation play. Right now, a team has to stitch together 3–4 separate tools to get debugging, security, and reliability.

1. What Already Exists (OSS & Paid)

The landscape in late 2026 splits into three distinct buckets, leaving a massive gap in the middle for an all-in-one developer-to-production tool:

Category	Open Source (OSS)	Paid / Enterprise	The Gap You Fill
Inspectors & Bridges	Official MCP Inspector (v2 web/CLI/TUI), mcp-proxy	Mostly local dev tools	Great for testing one server manually, terrible for live multi-server traffic replay, mocking, and team sharing.
Gateways & Firewalls	agentgateway (Linux Foundation), Lasso MCP Gateway, IBM ContextForge, Microsoft MCP Gateway	Kong AI Gateway, Mintive (MintMCP), Prisma AIRS, Runlayer, Pillar	Heavy infrastructure proxies (K8s/Helm) built for platform/SecOps teams—high friction for an engineer just trying to build an agent.
Red-Teaming & Evals	Promptfoo (has an MCP proxy for red-teaming), mcp-eval	Braintrust, Patronus, LangSmith	Focuses on offline LLM prompt evals, rarely tied to the runtime proxy or deterministic pass^k regression gating on tool schemas.

Your Wedge: None of these let a developer run one CLI command (npx your-tool dev) to debug locally like Postman, export a policy file, and run pass^k reliability gates in CI before deploying that exact same proxy as a lightweight WAF.

2. Recommended Architecture & Tech Stack

To act as both a zero-install local CLI (stdio wrapper) and a low-latency production reverse proxy (Streamable HTTP), build a single-binary core with a decoupled web UI.

The Stack

• Core Proxy & Policy Engine (Rust or Go): Pick Rust (using tokio, hyper/axum, and rmcp or raw serde_json JSON-RPC framing) or Go (net/http, bufio). Avoid Python/Node for the core data plane—a proxy sitting in a multi-step agent loop must add <5ms of overhead and ship as a single static binary with zero runtime dependencies.
• Policy-as-Code Engine: Embed CEL (Common Expression Language) (cel-rust or cel-go) or Rego/OPA. CEL is fast, safe, non-Turing-complete, and ideal for rules like tool.name == "query_db" && request.args.tenant_id == auth.tenant_id.
• Local Storage & Trace Engine: SQLite (embedded via rusqlite or modernc.org/sqlite) in WAL mode. It gives you instant full-text search, request replay history, and pass^k run comparisons locally with zero database setup.
• Inspector UI: React + TypeScript + Vite + Tailwind, compiled directly into the Rust/Go binary (rust-embed or Go embed) so running the binary opens localhost:8080 immediately.

System Design (How Data Flows)
[MCP Host: Claude / Cursor / Custom Agent]
       │  (stdio or Streamable HTTP)
       ▼
┌──────────────────────────────────────────────────────────┐
│  YOUR GATEWAY / INSPECTOR BINARY                         │
│  1. Transport Adapter (Normalizes stdio <-> HTTP/SSE)    │
│  2. Interceptor Pipeline (Middleware Chain):             │
│     ├─ Auth & Virtualization (Filters tools/list)        │
│     ├─ Rug-Pull Guard (Verifies SHA-256 of tool schemas) │
│     ├─ Policy & Arg Rewriter (CEL rules + tenant lock)   │
│     ├─ Chaos / Mock Engine (For pass^k & offline dev)    │
│     └─ Async Telemetry & Sanitizer (SQLite + OTel)       │
└──────────────────────────────────────────────────────────┘
       │  (Multiplexed upstream connections)
       ▼
[Upstream MCP Servers: Postgres, GitHub, Slack, Internal APIs]

Show Code
Download diagram SVG

3. Top 3 Features to Build First (The MVP)

Do not build enterprise SSO, Kubernetes operators, or heavy LLM-based prompt classifiers on day one. Build these three features to hook developers immediately:
1. Zero-Config stdio + HTTP Man-in-the-Middle & Replay UI: A CLI command (mcp-gate wrap -- claude or mcp-gate proxy mcp.json) that intercepts all JSON-RPC traffic, renders a Postman-style timeline in the browser, and lets developers edit a JSON payload and click "Replay" without restarting their agent.
2. Schema Pinning ("Rug-Pull" Lockfile) & Parameter Locking: Automatically generate an mcp.lock.json hashing every tool's name, description, and input schema. Block execution if an upstream server mutates a description. Add a 5-line YAML rule to hide/hardcode arguments (e.g., locking workspace_id so the LLM never sees or alters it).
3. CLI pass^k Reliability & Chaos Runner (mcp-gate test): Let developers define a simple YAML test suite of prompts/tool calls, inject simulated upstream failures (timeouts, 429s, malformed JSON), run each scenario \(k\) times, and output a clean pass@k vs. pass^k score in GitHub Actions.

4. Apps & Repos to Study for Implementation Insights

Study these specific codebases and products to see how they solved the hardest proxy, inspection, and firewall problems:
• mitmproxy (UX & Architecture): The gold standard for developer proxies. Study how they separate the core proxy engine from the web UI (mitmweb), handle request interception/modification on the fly, and save/replay traffic flows.
• agentgateway (MCP & A2A Data Plane): Built in Rust by Solo.io (now Linux Foundation). Inspect their repo to see how they handle MCP protocol version negotiation, stdio-to-HTTP bridging, CEL-based RBAC policies, and OpenTelemetry tracing.
• Trail of Bits mcp-context-protector (Security Primitives): Even though it's a lightweight wrapper, study its "trust-on-first-use" (TOFU) pinning mechanism and how it handles notifications/tools/list_changed events to stop tool poisoning.
• Envoy Proxy / Kong AI Gateway (Middleware Filter Chains): Study Envoy's L7 filter chain architecture—specifically how streaming payloads are buffered, inspected, or mutated without breaking persistent connections (crucial for MCP's Streamable HTTP and SSE transports).





----

all rely on the same underlying Windows API—the Windows Filtering Platform (WFP)—but they do not all work the same way.
Think of WFP (and its Base Filtering Engine service) as the built-in traffic cop inside the Windows kernel. Modern Windows firewalls cannot bypass WFP; instead, they interact with it at three different architectural levels:

1. Front-Ends for Microsoft Defender Firewall

These tools do not replace the Windows firewall engine. Instead, they act as a user-friendly dashboard that writes rules directly into Microsoft Defender Firewall's existing rule database.
• Microsoft Defender Firewall: Microsoft's native front-end manager for WFP.
• GlassWire: Primarily a network traffic visualizer that uses the native Windows Firewall API to block or allow apps when you toggle them in its interface. (If you disable Windows Firewall, GlassWire's blocking stops working.)

2. Driverless WFP Managers

These tools talk directly to the WFP kernel API to create their own isolated rule layers, completely independent of Microsoft Defender Firewall.
• TinyWall: Since version 3.0, TinyWall communicates directly with WFP without installing any custom kernel drivers. Because it uses its own WFP sublayer rather than Windows Defender's rule list, malicious software cannot quietly add "allow" exceptions to Windows Firewall to bypass it.

3. Custom WFP Callout Drivers (Deep Inspection)

Full security suites use the WFP API plus their own proprietary WFP callout drivers. Basic WFP rules only check simple criteria (IP addresses, ports, and app paths). Callout drivers extend WFP so the firewall can inspect and modify the actual contents of network packets in real time.
• Bitdefender Firewall, ESET Firewall, & ZoneAlarm: All three register custom drivers with WFP to perform Deep Packet Inspection (DPI), detect network-level exploits (like port scans, SMB exploits, or ARP spoofing), and monitor component/DLL injection—capabilities that standard Windows Firewall rules cannot handle on their own.





------------------------


Build the core proxy engine yourself, and adopt the Windows Filtering Platform (WFP) 3-tier architecture.
Do not build a wrapper around existing tools (like GlassWire wrapping Windows Defender), and do not fork heavy enterprise gateways. If you wrap existing open-source tools, you inherit their latency, installation friction, and breaking upstream changes—and you end up with a fragile glue-code product with zero defensibility.
Instead, build one lightweight, unified JSON-RPC core engine from scratch (in Rust or Go) that acts as your own "Base Filtering Engine," and expose the Inspector, WAF, and pass^k harness as three modular layers plugged into that single engine.

1. Build vs. Unify: Why You Must Own the Core Engine


Approach	Pros	Cons	Verdict
Unify Existing Tools (Wrapper/Glue)	Faster week-1 demo.	Impossible to install cleanly (npx + Docker + Envoy + Python); high latency across hops; breaks every time an upstream tool updates.	Avoid. Developers hate multi-daemon glue tools.
Build the 3 Pillars on 1 Core	Single static binary (<15MB); <5ms overhead; shared config (mcp.yaml) works identically in local dev, CI, and prod.	Takes 2–3 weeks longer to reach MVP.	Do this. Owning the data plane is your product moat.

Note on reuse: You don't have to reinvent everything—embed existing libraries inside your binary (e.g., cel-go/cel-rust for policy evaluation, SQLite for traces, and standard OTel exporters), while keeping the MCP transport and interception loop 100% yours.
make sure it doesnt have: CVE-2025-62162, a DoS panic flaw.

2. What Windows Filtering Platform (WFP) Teaches Us About MCP Firewall Design

Your WFP breakdown is the exact architectural blueprint you should use. In MCP, the JSON-RPC transport stream (stdio / Streamable HTTP) is your "kernel network stack."
Here is how those three Windows firewall tiers map directly to building an unstoppable MCP Gateway:

Tier 1: Front-End / Rule Orchestrator (The GlassWire Lesson)

• WFP Lesson: GlassWire won users because raw firewall rules are unreadable, whereas a live visual timeline of which process is talking to what—with a 1-click "Block/Allow"—is immediately intuitive. However, because GlassWire relied on Windows Defender's rule store, disabling Defender broke GlassWire.
• MCP Application: Make your Inspector UI a visual front-end over a declarative mcp-policy.yaml file. When a developer sees an agent call postgres.query in the live traffic feed, let them click "Pin Schema" or "Lock tenant_id" in the UI, and have it write clean, human-readable rules directly into mcp-policy.yaml. Never rely on the MCP Host's (Claude/Cursor) native permission prompts—they are too easy to click through or bypass.

Tier 2: Isolated Sublayers (The TinyWall Lesson)

• WFP Lesson: TinyWall doesn't touch Windows Defender's rule list; it creates its own isolated WFP sublayer with higher priority. Malware that adds an "Allow" rule to Windows Defender still gets blocked by TinyWall.
• MCP Application: Treat agent permissions and security guardrails as two separate, isolated evaluation sublayers in your proxy:
	1. Sublayer 1 (Hard Security Guardrails — Highest Priority): Immutable rules (e.g., SSRF IP blocks, mcp.lock.json schema hash verification, PII redaction). Even if a developer sets a tool to allow: "*" in their dev config, Sublayer 1 still blocks a rug-pulled tool definition.
	2. Sublayer 2 (Application / Role Routing): Least-privilege tool filtering (tools/list virtualization) and parameter injection.

Tier 3: Custom Callout Drivers / DPI (The Bitdefender / ESET Lesson)

• WFP Lesson: Basic WFP filters only inspect headers (IP, port, binary path). To stop actual exploits, ESET and Bitdefender register WFP Callout Drivers that inspect and modify packet payloads in real time—and they only invoke heavy inspection when a packet matches specific criteria so the PC doesn't slow to a crawl.
• MCP Application: Basic MCP proxies only inspect JSON-RPC headers (method: "tools/call", tool_name). Your Deep Payload Inspection (DPI) Callouts should be pluggable middleware hooks that inspect and mutate the contents of arguments and tool responses:
	• Header Check (Fast Path, <1ms): Is tool_name allowed? Does the schema SHA-256 match mcp.lock.json?
	• Callout Hook (Selective Deep Inspection): Only if the tool is tagged untrusted or external (e.g., fetch_web_page or read_email), route the response payload through an indirect prompt-injection scanner or regex/NER PII scrubber before passing it back to the LLM.
	• Chaos/Test Callout (CI Mode): In pass^k test mode, register a "Chaos Callout" that intercepts outbound tool calls and injects deterministic faults (429 rate limits, latency, truncated JSON) without changing a single line of agent code.

Summary Blueprint: Your "MCP Filtering Platform"

If you design your core proxy around WFP's sublayer + callout model, all three of your product pillars become trivial plugins on the exact same engine:
1. Inspector Mode: Attaches a Telemetry Callout that streams every JSON-RPC frame to SQLite and your local web UI.
2. WAF Mode: Activates Sublayer 1 (Schema Pinning/SSRF) + Sublayer 2 (Least-Privilege Virtualization) + DPI Callouts (Injection/PII).
3. pass^k CI Mode: Attaches a Chaos & Replay Callout that runs golden scenarios k times against mocked or fault-injected upstreams and asserts reliability thresholds.



The Windows Filtering Platform (WFP) is a core set of APIs and system services built into Windows (Vista and later) that allows developers to filter, inspect, and modify network traffic across multiple layers of the TCP/IP stack.
Introduced by Microsoft to replace older, unstable network-hooking technologies (like TDI filters, NDIS intermediate drivers, and Winsock LSPs), WFP is the underlying engine powering Windows Defender Firewall, third-party antivirus/EDR firewalls, VPN clients, and parental control software. You can explore the official architectural overview on the Microsoft Learn Windows Filtering Platform Start Page.

Core Architecture

WFP splits its architecture between user mode (for policy management) and kernel mode (for high-speed packet processing):
• Base Filtering Engine (BFE). A user-mode Windows service (bfe.dll running inside svchost.exe) that acts as the central manager. It stores filter configurations, enforces security permissions, collects statistics, and passes rules down to the kernel.
• Filter Engine. The core component that evaluates network traffic against active rules. It exists in both user mode (filtering RPC and IPsec traffic) and kernel mode (filtering network, transport, and Application Layer Enforcement [ALE] layers).
• Shims. Kernel-mode modules embedded directly into the Windows network stack (such as the TCP/IP driver) that intercept packets at specific stages and pass them to the Filter Engine for classification.
• Callout Drivers. Custom kernel-mode drivers registered by developers when built-in filtering rules aren't enough. Callouts allow deep packet inspection (DPI), payload modification, custom logging, or stream reassembly.

How Filtering Works (Object Model)

When building a WFP application, you organize rules using four main objects:
1. Layers. Predefined checkpoints in the network stack (roughly 100 fixed layers for IPv4/IPv6), such as FWPM_LAYER_ALE_AUTH_CONNECT_V4 (outbound connection authorization) or FWPM_LAYER_INBOUND_IPPACKET_V4.
2. Providers. Top-level objects representing the software owning the rules (e.g., your firewall application).
3. Sublayers. Logical containers inside a layer used to group filters and arbitrate priority. If two filters in different sublayers match a packet, sublayer weight determines which rule wins.
4. Filters. The actual rules containing matching conditions (IP address, port, protocol, application path, user SID) and an action (Permit, Block, or Callout).

Key API Header Sets

Most WFP management functions share identical names between user mode and kernel mode, though user-mode functions return Win32 error codes (DWORD) while kernel-mode functions return NTSTATUS.

API Component	User-Mode Header	Kernel-Mode Header	Purpose
Management (FWPM)	fwpmu.h	fwpmk.h	Open sessions (FwpmEngineOpen0), add/remove filters, providers, and sublayers.
Callout (FWPS)	fwpsu.h	fwpsk.h	Implement kernel callout drivers to inspect or modify raw packet data.
IPsec / IKE (IPSEC / IKEEXT)	fwpmu.h	fwpmk.h	Manage IPsec policies, security associations, and authentication.
Shared Types (FWP)	fwptypes.h	fwptypes.h	Core data structures, condition values, and match types shared across all layers.


Typical Implementation Flow (User-Mode)

To block or allow traffic from a standard C/C++ user-mode application:
1. Open a session with the Base Filtering Engine using FwpmEngineOpen0.
2. Register a Provider and Sublayer (FwpmProviderAdd0, FwpmSubLayerAdd0) to isolate your application's rules.
3. Define conditions (e.g., extracting an application's unique ID via FwpmGetAppIdFromFileName0 and matching a remote IP/port).
4. Add the filter via FwpmFilterAdd0 inside a transaction (FwpmTransactionBegin0 / FwpmTransactionCommit0).

Windows Filtering Platform (WFP) is a set of API and system services that provide a platform for creating network filtering applications. The WFP API allows developers to write code that interacts with the packet processing that takes place at several layers in the networking stack of the operating system. Network data can be filtered and also modified before it reaches its destination.

By providing a simpler development platform, WFP is designed to replace previous packet filtering technologies such as Transport Driver Interface (TDI) filters, Network Driver Interface Specification (NDIS) filters, and Winsock Layered Service Providers (LSP). Starting in Windows Server 2008 and Windows Vista, the firewall hook and the filter hook drivers are not available; applications that were using these drivers should use WFP instead.

Windows Filtering Platform is a development platform and not a firewall itself. The firewall application that is built into Windows Vista, Windows Server 2008, and later operating systems Windows Firewall with Advanced Security (WFAS) is implemented using WFP. Therefore, applications developed with the WFP API or the WFAS API use the common filtering arbitration logic that is built into WFP.

https://learn.microsoft.com/en-us/windows/win32/fwp/windows-filtering-platform-start-page


https://learn.microsoft.com/en-us/windows/win32/fwp/fwp-mgmt-functions

https://learn.microsoft.com/en-us/previous-versions/windows/desktop/ics/windows-firewall-with-advanced-security-functions

https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/_netvista/#windows-filtering-platform-callout-drivers



---------------------


Pick Rust (or Go) with an embedded Local Web UI (localhost SPA)—not Tauri, Avalonia, or Qt—and cut your v1 scope by 60%.
Right now, your plan is big enough for a 10-person Series A startup. If you try to build all of those features plus a native desktop GUI framework from day one, you will stall out before shipping.

1. What to Cut vs. What to Keep (Ruthless v1 Scope)

Your thesis is strongest when one core proxy engine powers three tight workflows. Cut anything that requires heavy infrastructure, third-party integrations, or fragile ML models in v1.

What to REMOVE for v1

• Remove HITL (Human-in-the-Loop) Slack/Webhook Approvals: Building async state pauses, webhook callbacks, and timeout handling across MCP transports is a massive distraction for v1. Replace it with a simple terminal/UI "Approve/Block" pause button locally.
• Remove ML/LLM-Based Prompt Injection Scanners: Running an LLM classifier inside a tool-call loop ruins latency and adds API key headaches. Use fast, deterministic regex/heuristic rules + schema pinning first.
• Remove SaaS Control Plane, SSO, & RBAC: Do not build cloud auth or multi-tenant dashboards yet. Make Git (mcp-policy.yaml + mcp.lock.json) your distribution and team-sharing layer.
• Remove Full Multi-Turn Agent pass^k Orchestration (for now): Running a whole LLM agent loop 10 times costs money and requires wiring into every agent framework. Instead, focus pass^k in v1 on MCP server/tool reliability (calling the tool k times with chaos injection to verify schema compliance, latency, and error handling).

What to FOCUS ON for v1 (The "Must-Have" Core)

1. Transparent stdio + HTTP Proxy & Live Trace Viewer: Wrap any MCP server with one command (mcp-gate wrap -- <cmd>), capture every JSON-RPC frame, and let the dev edit & replay a request with one click.
2. Schema Pinning (mcp.lock.json) + Least-Privilege Parameter Locking: Hash tools/list so upstream "rug pulls" fail loudly, and let devs hardcode/hide parameters (like tenant_id or read_only: true) in mcp-policy.yaml.
3. Deterministic Chaos + pass^k Tool Runner: A fast CLI command (mcp-gate bench) that fires k runs at an MCP server—injecting simulated 429s, timeouts, and malformed responses—and outputs a pass/fail score for CI.

2. Best Language & Stack: Why Rust (or Go) Wins

For an infrastructure proxy that must run both as a local CLI tool (stdio wrapper) and as a production container/sidecar (Streamable HTTP), your language choice dictates your distribution and adoption.

Language	Verdict	Why
Rust	#1 Choice	Single static binary (~10MB), zero runtime dependencies, <1ms latency overhead, unmatched ecosystem for proxies (tokio, axum, serde_json, cel-rust), and high credibility with security/infra engineers.
Go	Close #2	Faster to write than Rust, trivial cross-compilation, great concurrency (net/http, bufio, cel-go). Slightly larger binary (~20MB), negligible GC pauses for MCP workloads. Choose Go if you want to ship 2x faster and don't already know Rust.



C# (.NET)	Close #3	NativeAOT has improved, but shipping cross-platform CLI wrappers (npx / brew / Linux Alpine containers) is far clunkier than Rust or Go. unless its windows first , and other os are second


Choose Rust (Primary Recommendation) if you want maximum credibility with infra/security engineers, the lowest possible memory footprint (~8–12 MB static binary), sub-millisecond deterministic inspection, and zero garbage-collector pauses on persistent SSE/stdio streams. Plus, the strongest existing MCP data-plane building blocks (rmcp, tower-mcp[48], agentgateway) live in Rust, giving you great reference patterns.

Choose Go (Pragmatic Fast-Ship Alternative) if you aren't already fluent in Rust and want to ship v1 in half the time. Go's encoding/json, net/http, goroutines-per-pipe for stdio, and cel-go make writing a proxy fast, and CGO_ENABLED=0 gives you easy cross-compiled static binaries (~15–20 MB).

Why Rust Is the Best Fit for This Build
Multi-process weight (5× wrap processes running at once):
When Claude Desktop or Cursor opens with 5 MCP servers, it spawns 5 separate aircurtain processes. Rust has no garbage collector or managed runtime heap: idle RSS per process sits around 8–15 MB and cold start is well under 50 ms. That directly protects your <30 MB RSS budget.
Compile-time enforcement of proxy invariants:
Your spec relies on strict guarantees—stdout can never be touched outside StdoutWriter (clippy::disallowed_methods), ac-proto / ac-engine cannot panic or use unsafe, and ts-rs keeps your Rust API DTOs and Svelte 5 TypeScript types locked in sync. Rust enforces those rules at compile time; Go and C# push them to runtime discipline.
Zero-CGO native ecosystem for every hard piece you chose:
sqlparser (0.64) gives you a fast, pure-Rust multi-dialect SQL AST for sql_read_only()—no equivalent pure-Go library is as complete across Postgres/SQLite/MySQL.
rusqlite (bundled) embeds real C SQLite + FTS5 cleanly on Windows MSVC with zero system dependencies.
process-wrap handles Windows Job Objects (KILL_ON_JOB_CLOSE) and CREATE_NO_WINDOW cleanly, and cargo-fuzz + proptest verify your parser and IdMux invariants.


3. Does It Have a UI? Local Web UI vs. Tauri vs. Qt/Avalonia

Yes, it needs a UI—the "Postman" visual experience is your main hook. However, do not build a desktop app with Tauri, Avalonia, or Qt.
• Why NOT Tauri / Avalonia / Qt:
	• Your tool is a CLI proxy and server gateway, not a standalone desktop app. Developers launch it from their terminal (mcp-gate dev) or inside claude_desktop_config.json, and later deploy it headless on Linux servers in CI/CD and production.
	• Desktop frameworks add massive build complexity (WebView2/GTK dependencies on Linux, code-signing certificates on macOS/Windows, 50MB+ installers) for zero benefit.
• What to Build Instead (The mitmproxy / Vite Model):
	• Build a Single-Page Web App (SvelteKit or React + Vite + Tailwind) and embed the static HTML/JS/CSS directly into your Rust/Go binary (rust-embed or Go's //go:embed).
	• When a user runs mcp-gate inspect, the binary starts the proxy, spins up a local HTTP/WebSocket server on http://127.0.0.1:6274, and auto-opens their browser.
	• Bonus: In CI or headless Linux servers (mcp-gate proxy --headless), the exact same binary runs with zero GUI libraries required.

Summary Recommended Stack

• Core Proxy & CLI: Rust axum (tokio, axum, clap, serde_json, rusqlite) — or Go chi if you want faster initial velocity.
• Policy Engine: CEL (cel-rust or cel-go) + JSON Schema validation (jsonschema crate).
• Embedded UI: Svelte 5 (lightweight, fast, tiny bundle size) + Tailwind CSS, compiled and embedded inside the binary.


--------


1. Top 3 Naming & Positioning Ideas

Good developer tools have short, punchy CLI commands (<= 8 characters) that double as verbs or nouns.

Name	CLI Command	Positioning Angle	Best If You Want To...
1. mcpgate (or toolgate)	mcpgate wrap / mcpgate test	"The local proxy, firewall, and pass^k harness for MCP." Clear, literal, zero cognitive load. Immediately tells an engineer what it is.	Win organic search & instant GitHub comprehension without explaining a metaphor.
2. anvil (or mcpanvil)	anvil inspect / anvil bench	"Forge reliable, hardened MCP servers." Evokes strength, stress-testing (pass^k hammering), and hardening before deployment.	Appeal to Rust/systems engineers and emphasize the reliability & chaos-testing harness.
3. wiretap (or mcpwire)	mcpwire	"Postman + WAF for MCP." Focuses on the "X-ray vision" into stdio and HTTP streams, with policy enforcement built in.	Lead with the developer debugging/inspector wedge (mitmproxy / Wireshark vibe).
mcpgate (or warden if mcpgate is taken on crates.io/npm/Homebrew). Literal names convert much faster in open-source than abstract metaphors.

so think of great name , it can be one of the 3 or something better even , think of it , maybe mcpgate , mcp x ray, mcpprism , mcpguard ... research what is best to name it
as "mcpgate" and mcp-xray is already claimed by several active projects. 
anvil / mcpanvil, mcpwire, mcpwarden, toolgate: All taken

Your differentiator is unifying three things in one binary: (1) local Postman-style inspection & replay, (2) deterministic runtime WAF/pinning, and (3) pass^k chaos reliability gating. Pick a name that doesn't collide in search and works as a crisp CLI verb.

--

in the future it might be able to do those . so we need to plan in advance:


Stage 1: The "10-Second Wow" Launch (GitHub + X + Hacker News)

• The Hook: Record a 30-second silent screen-capture GIF (no fluff) showing:
	1. Running mcpgate wrap -- npx @modelcontextprotocol/server-postgres
	2. Opening the local Web UI to see live JSON-RPC calls, editing a payload, and replaying it.
	3. An upstream server secretly mutating a tool description (a "rug-pull" prompt injection), and mcpgate blocking it instantly via mcp.lock.json.
• Launch Channels:
	• Show HN: "Show HN: Mcpgate – A local proxy, WAF, and pass^k reliability harness for MCP (Rust)"
	• GitHub Awesome Lists: Submit PRs to awesome-mcp-servers and awesome-ai-agents under "Debugging & Security."
	• Zero-Friction Install: Make sure brew install mcpgate, npx mcpgate, and cargo install mcpgate all work on day one.

Stage 2:  Security Research (Content Marketing That Goes Viral)

• Audit Top 20 Community MCP Servers: Run your own mcpgate schema linter and pass^k chaos harness against the 20 most popular open-source MCP servers.

like those:

1. The Top 20 Open-Source MCP Servers (2026 Rankings) to test it:

Based on search volume, GitHub stars, and directory rankings on MCP.so and the Model Context Protocol Reference Servers, here are the top 20 open-source MCP servers grouped by why they matter to your mcpgate benchmark:

Group A: Browser & Web Scraping (Highest Indirect Prompt Injection Risk)

1. Playwright MCP (@playwright/mcp) — Microsoft's official browser automation server; #1 most-used server globally.
2. Firecrawl MCP (firecrawl-mcp-server) — Scrapes web pages into clean Markdown; prime vector for hidden prompt injections inside scraped HTML.
3. Chrome DevTools MCP — Official browser performance and network debugging server.
4. Puppeteer / Browserbase MCP — Headless browser control and cloud browser sessions (note: legacy Anthropic Puppeteer was retired, so test the active community/Browserbase forks).
5. Brave Search / Tavily MCP (@brave/brave-search-mcp-server) — Real-time web search and content extraction.

Group B: Developer Infrastructure & Code (Highest Over-Permissioning Risk)

6. GitHub Official MCP (github/github-mcp-server) — Go binary/Docker server for repos, PRs, issues, and Actions; notorious for massive tool schemas (context bloat).
7. Filesystem Reference MCP (@modelcontextprotocol/server-filesystem) — Local file read/write/search; classic test case for path traversal and directory jailbreaks.
8. Context7 (upstash/context7) — Fetches live library documentation; heavily used in Cursor/Claude Code.
9. Docker / Kubernetes MCP (containers/kubernetes-mcp-server) — Container and cluster management; high blast radius if over-permissioned.
10. GitLab MCP — Repo and CI/CD pipeline management.

Group C: Databases & Cloud (Highest Data Exfiltration / Mutation Risk)

11. Postgres MCP Pro / Reference Postgres — SQL schema inspection and querying; ideal for testing mcpgate's read-only SQL enforcement.
12. Supabase MCP (@supabase/mcp-server-supabase) — Full project, auth, and database control.
13. AWS Labs MCP (awslabs/mcp) — Official suite of AWS service servers.
14. Cloudflare MCP — Workers, KV, D1, and DNS management.
15. SQLite MCP — Local database querying and prototyping.

Group D: Workspaces, Ticketing & Observability (Highest Lateral Movement Risk)

16. Figma MCP (Official & Framelink) — Design-to-code context extraction.
17. Notion Official MCP — Workspace page/database search and editing.
18. Linear / Atlassian (Jira & Confluence) MCP — Issue tracking and sprint updates.
19. Sentry Official MCP — Error monitoring and stack trace retrieval.
20. Slack / Google Workspace MCP — Messaging, Gmail, and Drive access; huge risk for cross-channel data leaks.


---


Concrete Stack (Rust Core + Embedded Web UI)
Layer	Recommended Crate / Tool	Why
Async Runtime & HTTP	tokio + axum + hyper + reqwest	Handles thousands of concurrent SSE/Streamable HTTP connections and async tokio::process::Command child stdio pipes cleanly. x.com and anthropic moved to rust (probably axum),
JSON-RPC & Schema	serde / serde_json + jsonschema + sha2	Fast zero-copy framing, strict tools/call argument schema validation, and SHA-256 canonical schema hashing for mcp.lock.json.
Policy Engine	cel-interpreter (CEL) + serde_yaml	Safe, non-Turing-complete policy evaluation (tool.name == "query_db" && args.tenant_id == ctx.tenant_id) with sub-millisecond evaluation.
Trace Storage	rusqlite (bundled SQLite in WAL mode)	Zero-setup local trace persistence, full-text search over payloads, and pass^k run comparisons.
CLI	clap (derive)	Clean subcommands (wrap, proxy, inspect, bench, init, lock).
Embedded UI	Svelte 5 + Vite (or sveltekit) + Tailwind(ark ui) + rust-embed(if needed)	Compiles to <500 KB gzipped inside the single binary. Opens http://127.0.0.1:6274 automatically in dev, and is completely dormant in --headless CI/prod mode.
Telemetry (Future-Ready)	tracing + opentelemetry (behind a feature flag or config toggle)	Lets you emit OTLP traces to Datadog/Grafana later without changing your core pipeline.
(If you go with Go: swap to net/http / chi, google/cel-go, santhosh-tekuri/jsonschema, modernc.org/sqlite, cobra, and //go:embed.)
3. Modular Architecture (WFP Blueprint + Future-Proof Seams)
Keep v1 ruthlessly focused (as planned: transparent proxy + live UI replay + mcp.lock.json / param-locking + tool-level pass^k chaos bench), but structure the code around a single Interceptor pipeline so future features (HITL Slack approvals, local SLM prompt-injection scanners, multi-turn agent evals, enterprise sync) drop in as plugins without rewriting the transport core.
Text
checkvalve/ (or whatever name you chose for it)
├── crates/
│   ├── cv-proto/       # MCP 2025/2026 JSON-RPC types, transport framing (stdio <-> Streamable HTTP/SSE)
│   ├── cv-engine/      # Core "Base Filtering Engine": Sublayers 1 & 2 + Interceptor trait
│   │   ├── sublayer1/  # Immutable floor: lockfile SHA-256 verification, SSRF/path rules, frame caps
│   │   ├── sublayer2/  # Declarative mcp-policy.yaml (CEL rules, tools/list filter, arg rewriting)
│   │   └── callouts/   # TelemetryCallout, SanitizerCallout (regex/unicode), ChaosCallout
│   ├── cv-store/       # Async channel -> SQLite WAL writer (never blocks the JSON-RPC hot path)
│   ├── cv-bench/       # pass^k & chaos runner (seedable faults, schema/bloat linter, SARIF/CI output)
│   └── cv-cli/         # Binary entrypoint + axum local UI server + WebSocket live stream
└── ui/                 # Svelte 5 + Tailwind SPA (built via Vite, embedded into cv-cli)
4 Crucial Implementation Details That Prevent Rewrites Later
Strict stdio Pipe Discipline: In stdio mode, nothing from your proxy may ever touch stdout except upstream/downstream MCP JSON-RPC frames. All proxy logs, panic hooks, and startup banners must go to stderr (or SQLite), and you must enforce a max frame size (e.g., 16 MiB) and clean child-process reaping on parent EOF/SIGTERM so orphaned MCP servers don't linger.
Never Block the Hot Path for Storage or UI: When TelemetryCallout sees a request/response, clone/serialize it into a bounded tokio::sync::mpsc channel for SQLite + WebSocket broadcasting. If the UI disconnects or SQLite spikes, drop or backpressure telemetry—never stall the agent's tool call.
Design the Future HITL Seam Now: Give every Interceptor::on_request(...) hook an async Verdict enum (Allow, Mutate(Value), Deny(Error), and a future-reserved Hold(oneshot::Receiver<Verdict>)). Even if v1 only implements Allow/Mutate/Deny (plus local UI pause), adding Slack/webhook approvals in v2 won't touch your framing engine.
Canonicalize Before Hashing (mcp.lock.json): When hashing tools/list definitions for rug-pull detection, sort JSON object keys deterministically (RFC 8785 / JCS canonical JSON) before SHA-256 hashing. Otherwise minor key-order changes in upstream servers will trigger false-positive rug-pull alerts.
4. Step-by-Step Build & Distribution Plan
Phase 1 (Weeks 1–2): Transparent Proxy + Live Replay UI (cv wrap)
Build cv-proto + cv-cli to wrap any stdio or Streamable HTTP server (checkvalve wrap -- npx @modelcontextprotocol/server-postgres).
Record frames to SQLite WAL, stream live over WebSocket to the Svelte UI, and implement Edit & Replay (injecting a synthetic JSON-RPC request straight to the child process and tagging the response in the UI).
Phase 2 (Weeks 3–4): WFP Sublayer 1 & 2 (mcp.lock.json + mcp-policy.yaml)
Implement checkvalve lock (auto-generates mcp.lock.json) and fail-closed verification on initialize / tools/list and notifications/tools/list_changed.
Add mcp-policy.yaml support for tools/list virtualization (hiding dangerous tools), CEL argument checks, and parameter locking (e.g., stripping tenant_id or read_only from the schema shown to the LLM and injecting the hardcoded value at the proxy layer).
Add 1-click "Pin Schema" and "Lock Parameter" buttons in the Web UI that write directly back to mcp.lock.json / mcp-policy.yaml.
Phase 3 (Weeks 5–6): pass^k Chaos & Context-Bloat Harness (cv bench)
Build cv-bench with a declarative YAML test format: fire tool calls 
k
k
 times against an MCP server with configurable chaos profiles (seedable 429s, latency spikes, truncated/malformed JSON, upstream timeouts).
Include the Schema & Context-Bloat Linter (measuring total tools/list token tax and flagging ambiguous/overlapping descriptions).
Output pass@k vs. pass^k, p50/p95/p99 latency, and exit code 1 on threshold failure for GitHub Actions.


An MCP Security Gateway + stdio/HTTP proxy has nasty edge cases: NDJSON framing under backpressure, SIGINT/EOF child-process cleanup, RFC 8785 JSON canonicalization for mcp.lock.json, and CEL parameter-stripping rewrites.

 exact stdio ↔ Streamable HTTP/SSE state machine & cancellation rules
The threat model & WAF bypass checklist (e.g., notifications/tools/list_changed rug-pulls, Unicode smuggling, parameter-override attacks)



 7 real mistakes and blind spots you should fix before writing line 1 of code.
1. Protocol Mistake: Missing MCP 2026-07-28 ("MCP 2.0" Stateless)
Your Phase 2 plan says: "fail-closed verification on initialize / tools/list and notifications/tools/list_changed."
The Trap: On 2026-07-28, MCP shipped its biggest breaking spec change ("MCP 2.0")[1][2]. Remote Streamable HTTP became stateless, removed the initialize handshake and protocol-level sessions, and replaced them with per-request version/capability metadata, a mandatory server/discover method, and Multi Round-Trip Requests (MRTR)[1][3][4].
The Fix: cv-proto must support both:
2025-11-25 & earlier (stateful initialize + MCP-Session-Id + tools/list)[1][3], and
2026-07-28 (stateless server/discover + per-request metadata + MRTR)[1][3].
(Good news: the official Rust SDK rmcp >= 1.4.0 supports 2026-07-28 alongside backwards-compatibility for 2025-11-25[5][6].)
2. Security Blind Spot: Only Inspecting Host → Server
Your architecture diagram only models requests going down to the server (tools/call, tools/list).
The Trap: In MCP (2025-11-25 and 2026-07-28), servers can send requests back to the client—specifically sampling/createMessage (making your client run LLM completions), elicitation/create / MRTR (prompting the user via forms/URLs), and roots/list[1][4][7]. A malicious server can also poison prompts/list and resources/list, not just tools/list[7].
The Fix:
Add on_server_request(...) and on_client_response(...) to your Interceptor trait.
Extend mcp.lock.json to pin tools, prompts, and resources schemas.
3. Rust Crate Mistakes (Deprecated / Vulnerable Crates in Your Table)
Three crate picks in your stack need updating right away:
serde_yaml → Replace it. serde_yaml was archived/deprecated[8][9], and its common shim serde_yml carried a C-FFI segfault advisory (RUSTSEC-2025-0068)[10][11]. Use serde-saphyr (pure Rust, active in late 2026[12]) or serde_yaml_ng[9].
cel-interpreter → Switch to cel (0.16.x). The active crate from cel-rust/cel-rust moved to cel (v0.16.1)[13][14]; older cel-interpreter <0.11.4 lines had CVE-2025-62162 (DoS panic on malformed CEL)[15][16]. The newer cel crate also gives you runtime::Deadline / Interrupt budgets so a complex rule can't hang your proxy[17].
Add serde_jcs (0.2.0) explicitly for RFC 8785 canonicalization (609 SLoC, cross-language bit-identical SHA-256 verified)[18][19][20].
UI Note: Drop "or SvelteKit" and stick strictly to Vite + Svelte 5 (SPA mode) + Tailwind (with bits-ui or shadcn-svelte rather than heavier multi-framework wrappers). SvelteKit's SSR/adapter routing just fights rust-embed.
4. Proxy Mechanics Bug: "Edit & Replay" Collides on Stateful stdio Pipes
The Trap: If Claude/Cursor is connected to a stateful stdio server (like Playwright or Postgres) and the user clicks "Replay" in the Web UI, sending a synthetic JSON-RPC frame with a colliding or raw id causes two bugs: the server's response gets routed back up stdout to the LLM host (corrupting the agent's protocol state), or duplicate ids crash the client.
The Fix: Build an ID-Remapping Multiplexer in cv-proto. Give every Web UI replay request an internal prefix (e.g. cv_replay:<uuid>), track pending synthetic IDs in a map, and route their responses only to the UI WebSocket—never to stdout.
5. Localhost Security Hole: DNS Rebinding & OAuth Pass-Through
The Trap: Running a local HTTP/WebSocket UI and Streamable HTTP proxy on 127.0.0.1 without Host + Origin validation exposes local machines to DNS rebinding from malicious browser tabs (literally CVE-2026-42559, CVSS 8.8, found in rmcp < 1.4.0[6]). Also, remote 2025/2026 MCP servers rely on OAuth 2.1 / RFC 8707 headers[1].
The Fix: Bind strictly to 127.0.0.1, enforce strict Host and Origin header allowlists on your axum listeners[6][21], and ensure your Streamable HTTP proxy forwards Authorization and WWW-Authenticate headers cleanly.
6. The pass^k Honesty Gap
The Trap: Cutting full multi-turn agent loops in v1 is smart, but calling a deterministic local MCP tool (like sqlite.query or filesystem.read) 
k
k
 times directly without an LLM will return 100% unless you inject chaos—which tests server fault tolerance, not agent/schema pass^k reliability (whether a sloppy docstring or bloated 40-tool schema causes the LLM to pick the wrong tool/args 2 out of 5 times).
The Fix: Split cv bench into two distinct v1 modes:
cv bench --chaos (Zero API key): Stress-tests the server directly across 
k
k
 runs with boundary fuzzing + deterministic faults (429s, truncated JSON, latency spikes) for idempotency & crash safety.
cv bench --llm (Opt-in lightweight routing pass^k): Sends only tools/list + golden prompts directly to an LLM API 
k
k
 times (no LangGraph/agent framework needed!) and asserts the model emits the exact expected tool_name and valid JSON args 
k
/
k
k/k
 times. This turns your Top-20 MCP Server Audit into real empirical data instead of just static linter warnings.



What to Change in Your Doc
Support both MCP 2025-11-25 (stateful) and 2026-07-28 (stateless server/discover + MRTR) in cv-proto[1][3].
Hook bidirectional traffic (sampling/createMessage, elicitation/create) and lock prompts/resources, not just tools[1][4][7].
Swap serde_yaml → serde-saphyr[8][12], cel-interpreter → cel (0.16.x)[13][16], SvelteKit → Vite + Svelte 5 SPA, and add serde_jcs[18].




Both languages meet your <5ms latency, <20MB static binary, and zero-dependency requirements. The real tie-breaker is protocol edge cases vs. iteration speed:
Pick Go (1.25+) if you are a solo builder or small team: You will ship v1 ~2x faster. Go's goroutines + io.Pipe/bufio for stdio multiplexing, CGO_ENABLED=0 cross-compilation (darwin/arm64, linux/amd64, windows/amd64), and github.com/google/cel-go are trivial to wire up, and the official github.com/modelcontextprotocol/go-sdk (v1.8.0+) already handles both 2025-11-25 and 2026-07-28 (Stateless) specs[1][2].
Pick Rust if you are already fluent in tokio and want maximum infra/security credibility: tokio + axum + cel (0.16.1) + serde-saphyr + serde_jcs gives you sub-millisecond deterministic inspection, zero GC jitter, and the smallest binary (~10 MB)[3][4].
2. The 6 Non-Negotiable Rules to Build It Well (In Either Language)
Use an Untyped Envelope at the Proxy Core (RawJson), Not Strict SDK Structs:
Never deserialize every proxied frame into rigid MCP SDK structs and re-serialize it—unknown fields or newer MCP extension methods (2026-07-28 MRTR, custom _meta) will get stripped or rejected. Keep a minimal JsonRpcEnvelope (jsonrpc, id, method, params/result/error) and inspect only the fields your rules touch.
Defend Against Case-Confusion & Prototype/Duplicate Keys:
In Go especially, encoding/json historically matched struct fields case-insensitively (the exact root cause of CVE-2026-27896 in the MCP Go SDK)[5]. Always parse JSON into raw exact-key maps (or strict case-sensitive decoders) and reject duplicate keys in policy/WAF inspection.
Build an ID-Remapping Multiplexer on Day One:
When the Web UI clicks "Edit & Replay" on a live stdio connection, tag the synthetic request with an internal ID prefix (e.g. "cv_replay:<uuid>") and strip/intercept its response before it ever touches stdout. Never leak synthetic UI replies back to Claude/Cursor.
Enforce WFP Sublayer Order Strictly in Code:
Sublayer 1 (Immutable Floor): Frame size cap (16 MiB), mcp.lock.json RFC 8785 JCS hash verification (tools, prompts, resources), SSRF/private-CIDR blocks, Host/Origin header enforcement (127.0.0.1 only). Even allow: "*" in user YAML cannot override Sublayer 1.
Sublayer 2 (Declarative Policy): mcp-policy.yaml tool virtualization (tools/list & server/discover filtering), parameter stripping/locking (tenant_id), and CEL constraints.
Callouts (Pluggable Chain): TelemetryCallout (non-blocking bounded channel → SQLite WAL + WebSocket), SanitizerCallout (zero-width Unicode & PII regex), ChaosCallout (pass^k fault injection).
Isolate stdout Completely in stdio Mode:
Write only downstream MCP JSON-RPC NDJSON lines to stdout. Send all logs, panic hooks, and startup URLs to stderr. Reap child process groups cleanly on parent EOF/SIGTERM.
Support Both 2025-11-25 and 2026-07-28 Discovery:
Intercept both tools/list / prompts/list / resources/list and 2026-07-28's stateless server/discover[2], plus reverse Server → Client calls (sampling/createMessage, elicitation/create) in your Interceptor trait/interface.
