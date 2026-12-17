# Bridge protocol

Pi, OMP and OpenCode load JavaScript instead of starting an MCP server. Our shim starts one
`context-mode-rs bridge --agent <id>` process per host process and talks to it over stdin and stdout. All decisions are
made in the binary. The shim only moves data.

Each message is one line of JSON, UTF-8, at most 64 MiB. Anything the bridge wants to log goes to stderr.

## Messages

Shim to bridge:

```json
{"v":1,"id":1,"type":"hello","host":"pi","hostVersion":"1.10.0"}
{"v":1,"id":2,"type":"event","name":"tool_result","cwd":"/work/app","session":"abc","payload":{}}
{"v":1,"id":3,"type":"call","tool":"ctx_search","cwd":"/work/app","session":"abc","callId":"t1","args":{"queries":["x"]}}
{"v":1,"type":"cancel","id":3}
{"v":1,"id":4,"type":"bye"}
```

Bridge to shim, one reply per `id`, in any order:

```json
{"v":1,"id":1,"ok":true,"instructions":"…","tools":[{"name":"ctx_execute","description":"…","inputSchema":{}}]}
{"v":1,"id":2,"ok":true,"effects":{"verdict":"replace","text":"…","inject":"…"}}
{"v":1,"id":3,"ok":true,"blocks":["…"],"isError":false}
{"v":1,"id":3,"ok":false,"error":"CANCELLED: the call was cancelled"}
```

`payload` is the host's event object without functions. `effects.verdict` is `continue`, `deny` (`reason`), `ask` (`reason`),
`rewrite` (`input`) or `replace` (`text`). `inject` may accompany each of them. The bridge lowers a verdict that the host cannot
express before it replies.

## Rules

- A different `v` in `hello` gives `ok: false` and the version that is needed. The shim then does nothing for the session.
- A line that cannot be read gets `ok: false` with `id: null`. A `call` whose `id` is still running gets `ok: false` and does
  not start.
- The adapter decodes the whole event message (`name`, `cwd`, `session`, `payload`), not only the payload. If decoding or the
  hook fails, the reply is `continue`.
- `cwd` is an absolute path. `cwd` and `session` belong to each message. One bridge can serve several sessions and projects.
- `cancel` has no reply of its own. The cancelled call gets its one reply.
- At most 32 requests run at a time. Further ones wait in order. Events of one session are handled in order.
- End of input ends the process within 2 s. Calls get half a second to finish. After that they are cancelled.
- If the bridge dies, the shim fails open calls with a one-line error, lets events continue, and starts a new bridge at the next
  turn. It never sends a `call` a second time, because the first one may have run.
- The shim gives an event 5 s. After that the host continues without us.
