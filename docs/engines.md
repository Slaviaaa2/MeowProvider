# Engines

| Type | Command |
| --- | --- |
| llama.cpp | `llama-server -m <model> --host <host> --port <port> --alias <first model name>` |
| vLLM | `vllm serve <model> --host <host> --port <port> --served-model-name <model names>` |
| SGLang | `python3 -m sglang.launch_server --model-path <model> --host <host> --port <port>` |
| Ollama | `ollama serve` with `OLLAMA_HOST=<host>:<port>` |
| Strata | `strata serve --profile <run config> --host <host> --port <port>` |
| Custom | the executable and its extra arguments only |
| Remote | no process; requests go to the base URL |

*Extra arguments* are appended to the command, with `{port}`, `{host}`, `{model}` and `{alias}` filled in. The form shows a live preview of the full command.

## Ports

Leave Port empty and the engine gets a free port from 18000–18999 (the range is set in Settings → Engines). The port is saved, so it stays the same afterwards. The Ports page shows assignment conflicts and every listening socket on the machine.

## Executables and models

Engines run in the service's environment, not your shell's, so a `PATH` set in `.bashrc` does not apply. Add those folders under Settings → Paths → *Executable folders*, which are put in front of `PATH` for every engine, or use absolute paths.

*Model folders* are scanned for `.gguf` files and for directories that contain a `config.json`. Matches show up as one-click suggestions in the engine form.

## Health and stopping

An engine is *Ready* once its health path (`/health` for llama.cpp, vLLM and SGLang, `/api/version` for Ollama, `/v1/models` otherwise) answers without a 5xx error. Three failed checks in a row mark it *Unhealthy*.

Each engine runs in its own process group. Stop sends SIGTERM and, after the grace period (15 s, set in Settings → Engines), SIGKILL.
