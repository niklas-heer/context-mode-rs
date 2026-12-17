import assert from "node:assert/strict";
import { Host, log, logged, shim, until } from "./common.mjs";

const load = await shim();
const host = new Host();
load(host);
assert.equal(host.tools.size, 0, "loading must not start a process");

await host.emit({ type: "session_start", reason: "startup" });
assert.deepEqual([...host.tools.keys()], ["echo", "slow", "die", "fail"]);
assert.deepEqual(logged("start")[0].args, ["bridge", "--agent", "pi"]);
assert.equal(log()[1].type, "hello");
const [started] = logged("event");
assert.deepEqual(
  [started.v, started.name, started.cwd, started.session, started.payload.reason],
  [1, "session_start", "/work", "s1", "startup"],
);

// The host's own system prompt stays, and our text has its own section.
const prompt = { type: "before_agent_start", prompt: "hi", systemPrompt: "base", systemPromptOptions: {} };
assert.equal(await host.emit(prompt), undefined);
assert.deepEqual(prompt.systemPromptOptions.sections, { "context-mode-rs": "Use the tools." });
const injected = await host.emit({ ...prompt, __effects: { verdict: "continue", inject: "state" } });
assert.deepEqual(injected, { message: { customType: "context-mode-rs", content: "state", display: false } });
// A host without sections: our text goes behind its own.
const plain = { type: "before_agent_start", prompt: "hi", systemPrompt: "base" };
const answer = await host.emit({ ...plain, __effects: { verdict: "continue", inject: "state" } });
assert.deepEqual(answer, { systemPrompt: "base\n\nUse the tools.", message: injected.message });

const call = (effects) => ({ type: "tool_call", toolName: "bash", input: { command: "a", x: 1 }, __effects: effects });
assert.equal(await host.emit(call()), undefined);
assert.deepEqual(await host.emit(call({ verdict: "deny", reason: "no" })), { block: true, reason: "no" });
const rewritten = call({ verdict: "rewrite", input: { command: "b" } });
assert.equal(await host.emit(rewritten), undefined);
assert.deepEqual(rewritten.input, { command: "b" });

const text = (t) => ({ type: "text", text: t });
const result = (effects) => ({ type: "tool_result", content: [text("long")], details: { a: 1 }, __effects: effects });
assert.equal(await host.emit(result()), undefined);
assert.deepEqual(await host.emit(result({ verdict: "replace", text: "short" })), { content: [text("short")] });
assert.deepEqual(await host.emit(result({ verdict: "continue", inject: "more" })), {
  content: [text("long"), text("more")],
});

const done = await host.run("echo", { text: "x" });
assert.deepEqual(done, { content: [text("head"), text("x")], details: undefined, isError: false });
assert.equal((await host.run("fail", {})).isError, true);

// A cancel is sent once and the caller does not wait.
const abort = new AbortController();
const slow = host.run("slow", {}, abort.signal);
await until(() => logged("call").some((c) => c.tool === "slow"));
abort.abort();
assert.match((await slow).content[0].text, /^CANCELLED/);
await until(() => logged("cancel").length === 1);

// An event without an answer does not hold up the host.
assert.equal(await host.emit(call({ verdict: "silent" })), undefined);

// The process dies: the open call fails and is not sent again, events continue, and the next turn starts a new one.
const died = await host.run("die", {});
assert.equal(died.isError, true);
assert.doesNotMatch(died.content[0].text, /\n/);
assert.equal(await host.emit(call({ verdict: "deny", reason: "no" })), undefined);
assert.match((await host.run("echo", { text: "x" })).content[0].text, /not running/);
assert.equal(logged("start").length, 1);
await host.emit(prompt);
assert.equal(logged("start").length, 2);
assert.equal(logged("call").filter((c) => c.tool === "die").length, 1);
assert.equal((await host.run("echo", { text: "again" })).content[1].text, "again");

// A new session keeps the process. A reload ends it.
await host.emit({ type: "session_shutdown", reason: "new" });
const next = new Host();
load(next);
await next.emit({ type: "session_start", reason: "new" });
assert.equal(logged("start").length, 2);
assert.equal(next.tools.size, 4);
await next.emit({ type: "session_shutdown", reason: "reload" });
await until(() => logged("end").length === 1);
assert.equal(logged("bye").length, 1);
