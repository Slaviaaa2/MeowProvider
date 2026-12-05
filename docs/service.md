# Service

The gateway, the engines and the GPU monitor run in a background process, `meow-provider daemon`. The window is a client of that process: closing it changes nothing for API clients, and reopening it shows the same logs and request history.

```
meow-provider daemon                  systemd user unit: meow-provider.service
 ├─ gateway :8800 ──► engines
 └─ $XDG_RUNTIME_DIR/meow-provider.sock ◄── meow-provider (window)
```

On launch the window installs and starts the unit, which then starts at login. The unit runs a copy of the binary at `~/.local/share/meow-provider/bin/meow-provider`, so an AppImage doesn't have to stay mounted. A unit file without the `# Managed by MeowProvider` header is never overwritten.

Without systemd, or with `MEOW_PROVIDER_SERVICE=detached`, the service runs as a detached process and logs to `~/.local/share/meow-provider/service.log`.

## Updates

Every build is stamped with its commit and build time, shown in the title bar and in Settings → Service. When you open a newer build:

- with no engine running, the service restarts on the new build right away;
- with engines running, a banner offers *Update service*, and the engines that were running start again afterwards.

Until the builds match, settings are read-only, so an older build can't drop settings it doesn't know about. Opening an older build never downgrades the service on its own.

## Command line

```sh
systemctl --user status meow-provider        # also: restart, stop
journalctl --user -u meow-provider -f
systemctl --user disable meow-provider       # don't start at login
```

Stopping the service stops every engine.

## Files

| | |
| --- | --- |
| Config, including API keys (mode 0600, written only by the service) | `~/.config/meow-provider/config.json` |
| systemd unit | `~/.config/systemd/user/meow-provider.service` |
| Request log, when *Write to disk* is on | `~/.local/share/meow-provider/requests.jsonl` |
| App-menu entry | `~/.local/share/applications/meow-provider.desktop` |
