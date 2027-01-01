# Hot Paths

Three code flows matter most for day-to-day development. This document traces each one from entry point to response, naming the functions and files along the way. Read it with the source open.

---

## Flow 1: A Tool Call from Claude Code

Claude Code calls an orca tool (e.g. `settings_get`) over the MCP protocol. The whole path lives in `serve()` in [`projects/server/src/mcp/mod.rs`](../../projects/server/src/mcp/mod.rs).

### Step 1: stdin arrives

`orca mcp-serve` runs `mcp::serve()`, which reads newline-delimited JSON-RPC from stdin in a loop. Claude Code writes one request per line to the subprocess.

### Step 2: JSON-RPC parsing

Each line is parsed as untyped JSON (`serde_json::Value`); the `id`, `method`, and `params` are pulled out. Notifications (requests without an `id`) are dropped — the MCP protocol says not to reply to them.

### Step 3: Method dispatch

A `match` on `method` handles `initialize`, `ping`, `tools/list`, and `tools/call`. For `tools/list`, orca returns its own tool definitions (from `dispatch::mcp_definitions()`) merged with any federated servers' tools.

### Step 4: `tools/call` routing

`tools_call` maps the MCP name (`settings_get`) to its resource verb, then:

1. **Federated tools**: a name an external MCP server owns is forwarded to it over the `McpPool`.
2. **Resource verbs**: outside the daemon, the call goes to the daemon's `/v1` path through `tool_registry::cli::call_v1`.
3. **Registered tools**: when `dispatch::tool_exists(name)`, the call runs in process through the dispatch runtime.
4. **Fallback**: anything else goes to `call_legacy`.

### Step 5: Response written to stdout

The JSON-RPC response is serialized to a single newline-terminated line and flushed to stdout. Claude Code reads it and delivers the tool result into its context.

**Files touched:**
```
mcp/mod.rs:serve()                     ← stdin loop, method + tools/call routing
dispatch/src/registry.rs               ← tool_exists(), dispatch() over the tool inventory
<domain>/src/…  (the resource verb)     ← the actual logic
```

---

## Flow 2: An HTTP API Request

Any HTTP client hits the server built by `build_router()` in [`projects/server/src/serve/mod.rs`](../../projects/server/src/serve/mod.rs).

### Step 0: where the request comes from

A `curl`, the Scalar API viewer, the web dashboard ([peacock](https://github.com/argyle-labs/peacock), through its generated client) or another mesh peer calls a `/v1` resource path; the [REST reference](../api/index.md) lists them. One declaration serves that path, the MCP tool and the CLI command, so every caller lands on the same dispatch.
Peacock owns its own client and route files; this doc picks the request up at
axum.

### Step 1: axum router

`build_router(dev, config)` assembles the route tree: the fixed `#[orca::route]` routes from `dispatch::routes::router` (`/api/health`, `/api/mcp`, `/api/discovery`, `/signin`, ...) and the `/v1` resources from `dispatch::v1::router`. The router carries shared state (the `McpPool`) and CORS + correlation-id layers.

### Step 2: Middleware runs

Before the handler: the `log_requests` middleware (in [`serve/middleware.rs`](../../projects/server/src/serve/middleware.rs)) resolves a correlation id — reusing an inbound `x-correlation-id` header or minting a fresh one with `utils::id::new` — carries it as a `CorrelationId` extension, and logs the request/response around the handler; the CORS layer adds its headers.

### Step 3: Handler runs

- A fixed route like `GET /api/health` calls its small handler (`ping_handler`) and returns JSON directly.
- A `/v1` path runs its resource verb through the same dispatch runtime as Flow 1: the query or body is the verb's args, and its typed output is serialized to the response.

### Step 4: Response serialized

Handlers return a type that implements `IntoResponse`; axum serializes it (JSON for data routes) with the right status and headers and sends it to the client.

**Files touched:**
```
serve/mod.rs:build_router()   ← route tree + /v1 mount
serve/middleware.rs           ← correlation-id injection
dispatch/src/v1.rs            ← router() projects one path per resource verb
```

---

## Flow 3: A Chat Message in a Session

The user types a message at the readline prompt. Sessions live in the `conversation` crate under [`projects/conversation/src/sessions/`](../../projects/conversation/src/sessions/).

### Step 1: Session starts

With no subcommand, `main.rs` resolves a `ProjectContext` (from an explicit `--project`, an auto-detected cwd, or empty) and constructs a `Session` via `Session::new` (in [`sessions/session/mod.rs`](../../projects/conversation/src/sessions/session/mod.rs)). `new` loads config, builds the model backend with `build_backend`, and prepares the system prompt through `ProjectContext::build_system_prompt`. It then runs `run()`.

### Step 2: User input read

`run()` reads lines from stdin with readline, and the user's text reaches the session's `chat()` method (in [`sessions/session/chat.rs`](../../projects/conversation/src/sessions/session/chat.rs)) as a `String`.

### Step 3: Message added to history

The session holds a `Vec<Message>` of conversation history. The user's input is appended as a user message.

### Step 4: `ModelBackend::chat()` called

`chat()` calls `self.backend.chat(...)`, passing the full history, the tool definitions, the system prompt, a `CancellationToken`, and the `OutputSink`. `self.backend` is a `Box<dyn ModelBackend>` whose concrete type (a plugin backend / LM Studio / Ollama) was fixed at session creation. The backend serializes the messages to its provider's format and issues the request — for `RemoteBackend`, a `chat` call on the plugin registered for the `model_backend` seam (see [`projects/model/src/backend/remote.rs`](../../projects/model/src/backend/remote.rs)).

### Step 5: Stream parsed, tokens written to output

The backend reads server-sent events and writes each token to the `OutputSink` as it arrives. That is why output streams live in the terminal instead of appearing all at once.

### Step 6: Tool calls dispatched (if any)

When the model stops with a tool-use request, the session executes the requested tool locally, appends the result to the history as a tool-result message, and calls `chat()` again with the extended history. This loops until the model ends its turn.

### Step 7: Response appended to history

The model's final text is appended to the history as an assistant message, and the session loops back for the next input.

**Files touched:**
```
server/src/main.rs                        ← entry point, ProjectContext + Session::new
conversation/src/sessions/session/mod.rs  ← Session, new(), run()
conversation/src/sessions/session/chat.rs ← conversation loop, tool dispatch
model/src/backend/mod.rs                  ← ModelBackend trait, OutputSink
model/src/backend/remote.rs               ← hand-off to the model backend plugin
```

---

## Reading Tip

The fastest way to understand a flow you haven't traced before:

1. Start at the entry point (`main.rs` for CLI, `mcp/mod.rs` for MCP, `serve/mod.rs` for HTTP).
2. Follow the function calls with `grep` or LSP "go to definition".
3. Look for the `Result<T>` return type — that tells you where errors are converted to responses.
4. Look for `.await` — that tells you where the flow suspends and what it is waiting for.
