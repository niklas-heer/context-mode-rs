// A stand-in for OpenCode 1.x: loads the plugin through its `server` export, runs a short session and prints what it
// saw as JSON. Usage: node opencode.mjs <plugin file> <project directory>
import { pathToFileURL } from "node:url";

const [file, cwd] = process.argv.slice(2);
const plugin = await import(pathToFileURL(file).href);
const entry = plugin.server ?? plugin.default?.server ?? plugin.default;
const hooks = await entry({
  client: {},
  project: { id: "p", worktree: cwd },
  directory: cwd,
  worktree: cwd,
  serverUrl: new URL("http://127.0.0.1:1"),
  $: () => {},
});
const call = { tool: "bash", sessionID: "js-session", callID: "t1" };
const before = { args: { command: "make log", description: "log" } };
await hooks["tool.execute.before"]?.(call, before);
const after = {
  title: "log",
  output: Array.from({ length: 900 }, (_, i) => `row ${i} of the javascript host`).join("\n"),
  metadata: { kept: "yes", exit: 0 },
};
await hooks["tool.execute.after"]?.({ ...call, args: before.args }, after);
const run = await hooks.tool?.ctx_execute?.execute(
  { language: "shell", code: "echo from the extension" },
  {
    sessionID: "js-session",
    messageID: "m1",
    agent: "build",
    directory: cwd,
    worktree: cwd,
    abort: new AbortController().signal,
    metadata() {},
    ask: async () => {},
  },
);
await hooks.dispose?.();

const systems = [];
for (let i = 0; i < 2; i += 1) {
  const output = { system: ["base"] };
  await hooks["experimental.chat.system.transform"]?.({ sessionID: "js-session", model: {} }, output);
  systems.push(output.system);
}
console.log(
  JSON.stringify({
    tools: Object.keys(hooks.tool ?? {}),
    after,
    run,
    systems,
    exports: { server: typeof (plugin.server ?? plugin.default?.server), setup: typeof (plugin.setup ?? plugin.default?.setup) },
  }),
);
process.exit(0);
