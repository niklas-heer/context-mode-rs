import assert from "node:assert/strict";
import { logged, shim, until } from "./common.mjs";

const plugin = await shim();
assert.deepEqual(Object.keys(plugin), ["id", "server", "setup"]);

// OpenCode 1.x
{
  const hooks = await plugin.server({ directory: "/work" });
  assert.deepEqual(logged("start")[0].args, ["bridge", "--agent", "opencode"]);
  const context = { sessionID: "s1", directory: "/work/sub", abort: new AbortController().signal };
  assert.equal(await hooks.tool.echo.execute({ text: "x" }, context), "head\nx");
  assert.equal(logged("call")[0].cwd, "/work/sub");
  await assert.rejects(hooks.tool.fail.execute({}, context), /NOT_FOUND/);

  const definition = { description: "", parameters: "kept" };
  await hooks["tool.definition"]({ toolID: "echo" }, definition);
  assert.equal(definition.jsonSchema.additionalProperties, false);
  assert.equal(definition.parameters, "kept");
  await hooks["tool.definition"]({ toolID: "bash" }, definition);

  const system = { system: ["base"] };
  await hooks["experimental.chat.system.transform"]({}, system);
  assert.deepEqual(system.system, ["base", "Use the tools."]);

  const parts = [{ id: "prt_1", sessionID: "s1", messageID: "m1", type: "text", text: "hi" }];
  const message = { message: { __effects: { verdict: "continue", inject: "state" } }, parts };
  await hooks["chat.message"]({ sessionID: "s1" }, message);
  assert.equal(parts.length, 2);
  assert.deepEqual([parts[1].text, parts[1].synthetic, parts[1].messageID], ["state", true, "m1"]);
  assert.ok(parts[1].id > parts[0].id);

  const before = hooks["tool.execute.before"];
  const input = (effects) => ({ tool: "bash", sessionID: "s1", callID: "c", __effects: effects });
  await before(input(), { args: {} });
  await assert.rejects(before(input({ verdict: "deny", reason: "no" }), { args: {} }), /^Error: no$/);
  const call = { args: { command: "a", x: 1 } };
  const args = call.args;
  await before(input({ verdict: "rewrite", input: { command: "b" } }), call);
  assert.deepEqual(args, { command: "b" });

  const after = { title: "t", output: "long", metadata: { exit: 0 } };
  await hooks["tool.execute.after"](input({ verdict: "replace", text: "short" }), after);
  assert.deepEqual(after, { title: "t", output: "short", metadata: { exit: 0 } });

  const compact = { context: [] };
  await hooks["experimental.session.compacting"](input({ verdict: "continue", inject: "state" }), compact);
  assert.deepEqual(compact.context, ["state"]);

  await hooks.event({ event: { type: "session.created", properties: { info: { id: "s9" } } } });
  await hooks.event({ event: { type: "message.updated", properties: {} } });
  const created = logged("event").at(-1);
  assert.deepEqual([created.name, created.session], ["session.created", "s9"]);

  await hooks.dispose();
  await until(() => logged("end").length === 1);
}

// OpenCode 2.x
{
  const tools = new Map();
  const on = new Map();
  const hook = async (name, callback) => on.set(name, callback);
  const ctx = {
    app: { version: "2.6.1" },
    location: { directory: "/work" },
    tool: { transform: async (change) => change({ add: (tool) => tools.set(tool.name, tool) }), hook },
    session: { hook },
  };
  const cleanup = await plugin.setup(ctx);
  assert.equal(logged("hello").at(-1).hostVersion, "2.6.1");
  const context = { sessionID: "s1", id: "c1", signal: new AbortController().signal };
  assert.deepEqual(await tools.get("echo").execute({ text: "x" }, context), { content: "head\nx" });
  await assert.rejects(tools.get("fail").execute({}, context), /NOT_FOUND/);

  await on.get("prompt")({ sessionID: "s1", prompt: { text: "hi" }, __effects: { verdict: "continue", inject: "state" } });
  const request = { sessionID: "s1", system: [] };
  await on.get("context")(request);
  assert.deepEqual(
    request.system.map((part) => part.text),
    ["Use the tools.", "state"],
  );
  await on.get("prompt")({ sessionID: "s1", prompt: { text: "next" } });
  const later = { sessionID: "s1", system: [] };
  await on.get("context")(later);
  assert.equal(later.system.length, 1);

  const before = on.get("execute.before");
  await assert.rejects(before({ sessionID: "s1", __effects: { verdict: "deny", reason: "no" } }), /^Error: no$/);
  const rewrite = { sessionID: "s1", input: 1, __effects: { verdict: "rewrite", input: { command: "b" } } };
  await before(rewrite);
  assert.deepEqual(rewrite.input, { command: "b" });

  const after = on.get("execute.after");
  const result = { content: "long", metadata: { exit: 0 } };
  const replace = { sessionID: "s1", status: "completed", result, __effects: { verdict: "replace", text: "short" } };
  await after(replace);
  assert.deepEqual(replace.result, { content: "short", metadata: { exit: 0 } });
  const failed = { sessionID: "s1", status: "error", error: "e", __effects: { verdict: "replace", text: "short" } };
  await after(failed);
  assert.equal(failed.result, undefined);

  cleanup();
  await until(() => logged("end").length === 2);
}
