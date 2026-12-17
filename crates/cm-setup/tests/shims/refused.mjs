// The bridge speaks another protocol version: nothing is registered and it is not asked again.
import assert from "node:assert/strict";
import { Host, logged, shim } from "./common.mjs";

const host = new Host();
(await shim())(host);
await host.emit({ type: "session_start", reason: "startup" });
const prompt = { type: "before_agent_start", prompt: "hi", systemPromptOptions: {} };
assert.equal(await host.emit(prompt), undefined);
assert.equal(await host.emit({ type: "tool_call", input: {} }), undefined);
assert.equal(host.tools.size, 0);
assert.deepEqual(prompt.systemPromptOptions, {});
assert.equal(logged("start").length, 1);
