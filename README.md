<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/banner-dark.png">
    <img alt="MeowProvider" src="docs/assets/banner-light.png" width="880">
  </picture>
</p>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/screenshot-dark.png">
    <img alt="MeowProvider window: endpoint, engines, GPU and recent requests" src="docs/assets/screenshot-light.png">
  </picture>
</p>

MeowProvider is a Linux desktop app that runs your local inference engines — llama.cpp, vLLM, SGLang, Ollama or any command — behind one OpenAI- and Anthropic-compatible endpoint, with its own API keys and a full request log.

- **One endpoint.** Requests are routed by `model`; `/v1/models` lists every engine. Engines never see client keys.
- **Engines on demand.** An engine starts on its first request and stops after a set idle time. Swap mode keeps one model in VRAM at a time.
- **Every request recorded.** Headers, bodies, text reassembled from SSE streams, TTFB, tokens/s.
- **Per-engine overrides.** Merge JSON into request bodies (`{"temperature": 0.6}`) or send the engine its own upstream key.
- **Always on.** Gateway and engines live in a systemd user service. The window is only a view and can be closed.

## Install

Linux x86_64 (Wayland or X11). Build with Rust 1.92+:

```sh
git clone https://github.com/Slaviaaa2/MeowProvider && cd MeowProvider
cargo build --release
./target/release/meow-provider
```

`packaging/build-appimage.sh` packages the same build as `target/MeowProvider-<version>-x86_64.AppImage`.

The first launch installs the background service and an app-menu entry. Opening a newer build later updates the service; see [Service](docs/service.md).

## Use

1. **Engines → New**: pick a type and a model, then turn on *Start on demand* or press Start.
2. Copy the endpoint and key from **Overview**.
3. Point any OpenAI or Anthropic client at it:

```sh
curl http://127.0.0.1:8800/v1/chat/completions \
  -H "Authorization: Bearer $MEOW_KEY" \
  -d '{"model": "qwen3", "messages": [{"role": "user", "content": "Hello"}]}'
```

## Docs

- [Gateway](docs/gateway.md): keys, routing, overrides, on-demand start and idle stop
- [Engines](docs/engines.md): what each engine type runs, ports, paths
- [Service](docs/service.md): the background service, updates, files

## License

[MIT](LICENSE). Built with [GPUI](https://github.com/zed-industries/zed) and [GPUI Kit](https://github.com/longbridge/gpui-kit); bundles [Geist](https://github.com/vercel/geist-font) (OFL 1.1) and [Lucide](https://lucide.dev) icons (ISC).
