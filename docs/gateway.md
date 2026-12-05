# Gateway

Listens on `127.0.0.1:8800` by default (Settings → Gateway; `0.0.0.0` opens it to your LAN). OpenAI requests (`/v1/chat/completions`, `/v1/completions`, `/v1/embeddings`, …) and Anthropic requests (`/v1/messages`) are passed through with streaming intact.

## Keys

Clients send a key as `Authorization: Bearer <key>` or `x-api-key: <key>`. In Settings → API keys you can give each client its own key, disable or delete it, rename it, set your own value or regenerate it. Generated keys follow a configurable format: prefix, random length and character set.

Client keys never reach an engine. If an engine needs a key of its own, set *Upstream API key* on the engine.

`GET /health` needs no key.

## Routing

The first match wins:

1. `/engines/<id>/<path>`: that engine, with `<path>` forwarded as is.
2. The request's `model` against each routable engine's id, name and *Model names* (case-insensitive).
3. The fallback engine (Settings → Gateway).
4. The only running engine, if exactly one is running.

Anything else gets a 404. `GET /v1/models` is answered by the gateway and lists the model names of every routable engine. Responses carry `x-meow-engine: <id>`.

## Request overrides

JSON merged into every JSON body routed to an engine. Objects merge recursively, other values replace, and `null` removes a field:

```json
{ "temperature": 0.6, "max_tokens": null, "chat_template_kwargs": { "enable_thinking": false } }
```

The request log shows the body as it was sent, after overrides.

## On-demand start, idle stop, swap

- **Start on demand.** A request for a stopped engine starts it, waits for its health check to pass (up to the start timeout, 900 s by default) and then forwards the request.
- **Idle stop.** An on-demand engine that gets no requests for the set number of minutes is stopped, and the next request starts it again. A response that is still streaming counts as activity.
- **Swap mode.** Before an engine starts on demand, every other running engine is stopped. Useful with one GPU and several models.

## Request log

The last 1000 requests are kept in memory with headers (keys redacted), bodies, the assistant text reassembled from SSE, TTFB, duration and token usage. *Write to disk* also appends each finished request as one JSON line; Settings → Paths chooses the file.
