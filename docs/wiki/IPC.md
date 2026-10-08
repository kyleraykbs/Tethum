You can communicate with the running europa instance over an IPC socket.
Check `europa msg --help` for available commands.

The `--json` flag prints the response in JSON, rather than formatted.
For example, `europa msg --json outputs`.

> [!TIP]
> If you're getting parsing errors from `europa msg` after upgrading europa, make sure that you've restarted europa itself.
> You might be trying to run a newer `europa msg` against an older `europa` compositor.

### Event Stream

<sup>Since: 0.1.9</sup>

While most europa IPC requests return a single response, the event stream request will make europa continuously stream events into the IPC connection until it is closed.
This is useful for implementing various bars and indicators that update as soon as something happens, without continuous polling.

The event stream IPC is designed to give you the complete current state up-front, then follow up with updates to that state.
This way, your state can never "desync" from europa, and you don't need to make any other IPC information requests.

Where reasonable, event stream state updates are atomic, though this is not always the case.
For example, a window may end up with a workspace id for a workspace that had already been removed.
This can happen if the corresponding workspaces-changed event arrives before the corresponding window-changed event.

To get a taste of the events, run `europa msg event-stream`.
Though, this is more of a debug function than anything.
You can get raw events from `europa msg --json event-stream`, or by connecting to the europa socket and requesting an event stream manually.

You can find the full list of events along with documentation [here](https://niri-wm.github.io/niri/niri_ipc/enum.Event.html).

### Programmatic Access

`europa msg --json` is a thin wrapper over writing and reading to a socket.
When implementing more complex scripts and modules, you're encouraged to access the socket directly.

Connect to the UNIX domain socket located at `$EUROPA_SOCKET` in the filesystem.
Write your request encoded in JSON on a single line, followed by a newline character, or by flushing and shutting down the write end of the connection.
Read the reply as JSON, also on a single line.

You can use `socat` to test communicating with europa directly:

```sh
$ socat STDIO "$EUROPA_SOCKET"
"FocusedWindow"
{"Ok":{"FocusedWindow":{"id":12,"title":"t socat STDIO /run/u ~","app_id":"Alacritty","workspace_id":6,"is_focused":true}}}
```

The reply is an `Ok` or an `Err` wrapping the same JSON object as you get from `europa msg --json`.

<sup>Since: next release</sup>
For more complex requests, you can pass `--print-request` to `europa msg` to see how the request should be formatted:

```sh
$ europa msg --print-request action focus-workspace 2
{"Action":{"FocusWorkspace":{"reference":{"Index":2}}}}
```

This is the format that you should use for communicating with the europa socket directly.
You can also use `europa msg raw-request` to send a raw JSON request without `socat`:

```sh
$ echo '{"Action":{"FocusWorkspace":{"reference":{"Id":8}}}}' | europa msg raw-request
"Handled"
```

You can find all available requests and response types in the [europa-ipc sub-crate documentation](https://niri-wm.github.io/niri/niri_ipc/).

### Backwards Compatibility

The JSON output *should* remain stable, as in:

- existing fields and enum variants should not be renamed
- non-optional existing fields should not be removed

However, new fields and enum variants will be added, so you should handle unknown fields or variants gracefully where reasonable.

The formatted/human-readable output (i.e. without `--json` flag) is **not** considered stable.
Please prefer the JSON output for scripts, since I reserve the right to make any changes to the human-readable output.

The `europa-ipc` sub-crate (like other europa sub-crates) is *not* API-stable in terms of the Rust semver; rather, it follows the version of europa itself.
In particular, new struct fields and enum variants will be added.
