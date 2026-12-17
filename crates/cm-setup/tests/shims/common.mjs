import { readFileSync } from "node:fs";
import { setTimeout as sleep } from "node:timers/promises";

export const shim = async () => (await import(process.env.SHIM)).default;

export const log = () =>
  readFileSync(process.env.BRIDGE_LOG, "utf8")
    .split("\n")
    .filter(Boolean)
    .map((line) => JSON.parse(line));

export const logged = (type) => log().filter((entry) => entry.type === type);

export const until = async (done) => {
  for (let i = 0; i < 400; i++) {
    if (done()) return;
    await sleep(5);
  }
  throw new Error(`never happened: ${done}`);
};

// A host with `on` and `registerTool`, as Pi and OMP have it.
export class Host {
  handlers = new Map();
  tools = new Map();
  ctx = { cwd: "/work", sessionManager: { getSessionId: () => "s1" } };

  on(name, handler) {
    this.handlers.set(name, handler);
  }

  registerTool(tool) {
    this.tools.set(tool.name, tool);
  }

  emit(event) {
    return this.handlers.get(event.type)(event, this.ctx);
  }

  run(name, args, signal) {
    return this.tools.get(name).execute("c1", args, signal, undefined, this.ctx);
  }
}
