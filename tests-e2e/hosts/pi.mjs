// A stand-in for Pi and OMP: loads one extension, runs a short session and prints what it saw as JSON.
// Usage: node pi.mjs <extension file> <project directory>
import { readFileSync } from "node:fs";
import { setTimeout as sleep } from "node:timers/promises";
import { pathToFileURL } from "node:url";

const [file, cwd] = process.argv.slice(2);
const handlers = new Map();
const tools = new Map();
const pi = new Proxy(
  {
    on(name, handler) {
      handlers.set(name, [...(handlers.get(name) ?? []), handler]);
    },
    registerTool(tool) {
      tools.set(tool.name, tool);
    },
    events: { on() {}, emit() {} },
  },
  { get: (target, key) => target[key] ?? (() => undefined) },
);
const ctx = {
  cwd,
  hasUI: false,
  mode: "print",
  ui: { notify() {}, setStatus() {} },
  sessionManager: {
    getSessionId: () => "js-session",
    getSessionFile: () => undefined,
    getCwd: () => cwd,
    getBranch: () => [],
    getEntries: () => [],
  },
  isIdle: () => true,
  getSystemPrompt: () => "You are a coding agent.",
};

async function fire(name, event) {
  let last;
  for (const handler of handlers.get(name) ?? []) last = (await handler({ type: name, ...event }, ctx)) ?? last;
  return last;
}

const extension = await import(pathToFileURL(file).href);
await extension.default(pi);
await fire("session_start", { reason: "startup" });
// OMP has a list of prompts. Pi has one, and newer versions also have sections.
const omp = file.includes(".omp");
const own = "You are a coding agent.";
const systemPrompt = omp ? [own] : own;
const options = { cwd };
const prompt = { messageType: "user", prompt: "look at the log", systemPrompt };
const started = await fire("before_agent_start", omp ? prompt : { ...prompt, systemPromptOptions: options });
const plain = omp ? undefined : await fire("before_agent_start", prompt);

const text = Array.from({ length: 900 }, (_, i) => `row ${i} of the javascript host`).join("\n");
const call = { toolName: "bash", toolCallId: "t1", input: { command: "make log" } };
const before = await fire("tool_call", call);
const after = await fire("tool_result", {
  ...call,
  content: [{ type: "text", text }],
  details: { kept: "yes" },
  isError: false,
});
const run = await tools
  .get("ctx_execute")
  ?.execute("t2", { language: "shell", code: "echo from the extension" }, new AbortController().signal, () => {}, ctx);

// The bridge dies. The next event goes on without it, and the next turn has a new one.
const children = () => readFileSync(`/proc/${process.pid}/task/${process.pid}/children`, "utf8").trim().split(" ").filter(Boolean);
const bridges = children().length;
for (const pid of children()) process.kill(Number(pid), "SIGKILL");
await sleep(100);
const orphaned = await fire("tool_call", { ...call, toolCallId: "t3" });
await fire("before_agent_start", { messageType: "user", prompt: "again", systemPrompt });
const again = await tools
  .get("ctx_execute")
  ?.execute("t4", { language: "shell", code: "echo a second bridge" }, new AbortController().signal, () => {}, ctx);

await fire("session_shutdown", { reason: "reload" });
for (let i = 0; i < 60 && children().length > 0; i++) await sleep(50);
const left = children().length;

console.log(JSON.stringify({ tools: [...tools.keys()], started: started ?? null, sections: options.sections, plain, before, after, run, bridges, orphaned, again, left }));
process.exit(0);
