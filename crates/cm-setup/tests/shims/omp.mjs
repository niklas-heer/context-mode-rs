import assert from "node:assert/strict";
import { Host, logged, shim, until } from "./common.mjs";

const load = await shim();
const host = new Host();
load(host);
await host.emit({ type: "session_start" });
assert.deepEqual(logged("start")[0].args, ["bridge", "--agent", "omp"]);
assert.equal(host.tools.get("echo").loadMode, "essential");

// The host's blocks stay in front.
const prompt = { type: "before_agent_start", prompt: "hi", systemPrompt: ["a", "b"] };
assert.deepEqual(await host.emit(prompt), { systemPrompt: ["a", "b", "Use the tools."] });
const injected = await host.emit({ ...prompt, __effects: { verdict: "continue", inject: "state" } });
assert.equal(injected.message.content, "state");

const call = (effects) => ({ type: "tool_call", toolName: "bash", input: { command: "a" }, __effects: effects });
assert.equal(await host.emit(call()), undefined);
assert.deepEqual(await host.emit(call({ verdict: "deny", reason: "no" })), { block: true, reason: "no" });
const rewritten = await host.emit(call({ verdict: "rewrite", input: { command: "b" } }));
assert.deepEqual(rewritten.input, { command: "b" });

const result = (effects) => ({ type: "tool_result", content: [], __effects: effects });
const replaced = await host.emit(result({ verdict: "replace", text: "short", inject: "more" }));
assert.deepEqual(replaced, { content: [{ type: "text", text: "short" }], additionalContext: "more" });

// A subagent has a session of its own in the same process. Its end must not stop the main session.
const sub = new Host();
load(sub);
await sub.emit({ type: "session_start" });
await sub.emit({ type: "session_shutdown" });
assert.equal((await host.run("echo", { text: "x" })).content[1].text, "x");
assert.equal(logged("start").length, 1);

// Registering a tool during this event would run it twice.
await host.run("die", {});
host.tools.clear();
await host.emit(prompt);
assert.equal(logged("start").length, 2);
assert.equal(host.tools.size, 0);

// Anything that goes wrong in the shim lets the tool call continue. OMP would block it otherwise.
const loop = call();
loop.self = loop;
assert.equal(await host.emit(loop), undefined);

await host.emit({ type: "session_shutdown" });
await until(() => logged("end").length === 1);
