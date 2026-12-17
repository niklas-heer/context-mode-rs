// The shared half of every shim: one `context-mode-rs bridge` process per host process, JSON lines over its
// stdin and stdout. See docs/bridge.md.
import { spawn } from "node:child_process";

const EVENT_TIMEOUT_MS = 5000;
const GONE = "INTERNAL: the context-mode-rs bridge is not running. It starts again with the next prompt";

const line = (message) => `${JSON.stringify({ v: 1, ...message })}\n`;

class Bridge {
  users = 0;
  tools = [];
  instructions = "";
  #child;
  #hello;
  #refused = false;
  #nextId = 1;
  #open = new Map();
  #rest = "";

  // Start the process, or wait for the one that runs. Resolves to whether it is usable.
  start(hostVersion) {
    if (!this.#child && !this.#refused) this.#hello = this.#launch(hostVersion).catch(() => false);
    return this.#ready();
  }

  async #launch(hostVersion) {
    const child = spawn(PROGRAM, ["bridge", "--agent", AGENT], { stdio: ["pipe", "pipe", "ignore"] });
    this.#child = child;
    this.#rest = "";
    child.on("error", () => this.#lost(child));
    child.on("close", () => this.#lost(child));
    child.stdin.on("error", () => this.#lost(child));
    child.stdout.setEncoding("utf8");
    child.stdout.on("data", (text) => this.#read(text));
    const hello = { type: "hello", host: AGENT, hostVersion: hostVersion ?? "unknown" };
    const reply = await this.#ask(hello, EVENT_TIMEOUT_MS);
    if (this.#child !== child) return false;
    if (!reply?.ok) {
      // A process that answers with a refusal speaks another protocol version. Asking again cannot help.
      this.#refused = reply !== undefined;
      this.stop();
      return false;
    }
    this.tools = reply.tools ?? [];
    this.instructions = reply.instructions ?? "";
    return true;
  }

  // What the bridge wants for one host event. `undefined` means: continue as if we were not here.
  async event(name, cwd, session, payload) {
    if (!(await this.#ready())) return undefined;
    const reply = await this.#ask({ type: "event", name, cwd, session, payload }, EVENT_TIMEOUT_MS);
    return reply?.ok ? reply.effects : undefined;
  }

  // Run one tool. Never sent twice, because the first one may have run.
  async call(tool, cwd, session, callId, args, signal) {
    if (!(await this.#ready())) return { text: GONE, isError: true };
    const reply = await this.#ask({ type: "call", tool, cwd, session, callId, args }, 0, signal);
    if (!reply?.ok) return { text: reply?.error ?? GONE, isError: true };
    return { text: reply.blocks.join("\n"), blocks: reply.blocks, isError: reply.isError === true };
  }

  stop() {
    const child = this.#child;
    if (!child) return;
    this.#send(line({ id: this.#nextId++, type: "bye" }));
    child.stdin.end();
    this.#lost(child);
  }

  #ready() {
    return this.#hello ?? Promise.resolve(false);
  }

  #ask(message, timeoutMs, signal) {
    const id = this.#nextId++;
    const request = line({ id, ...message });
    return new Promise((resolve) => {
      let timer;
      const abort = () => {
        this.#send(line({ type: "cancel", id }));
        settle({ ok: false, error: "CANCELLED: the call was cancelled" });
      };
      const settle = (reply) => {
        if (!this.#open.delete(id)) return;
        clearTimeout(timer);
        signal?.removeEventListener("abort", abort);
        this.#hold();
        resolve(reply);
      };
      this.#open.set(id, settle);
      this.#hold();
      if (signal?.aborted) return settle({ ok: false, error: "CANCELLED: the call was cancelled" });
      signal?.addEventListener("abort", abort, { once: true });
      if (timeoutMs) timer = setTimeout(settle, timeoutMs);
      this.#send(request);
    });
  }

  #send(request) {
    if (this.#child?.stdin.writable) this.#child.stdin.write(request);
  }

  #read(text) {
    const lines = (this.#rest + text).split("\n");
    this.#rest = lines.pop();
    for (const text of lines) {
      let reply;
      try {
        reply = JSON.parse(text);
      } catch {
        continue;
      }
      this.#open.get(reply.id)?.(reply);
    }
  }

  #lost(child) {
    if (this.#child !== child) return;
    this.#child = undefined;
    this.#hello = undefined;
    for (const settle of [...this.#open.values()]) settle(undefined);
  }

  // The process keeps the host alive only while a request is open.
  #hold() {
    const child = this.#child;
    if (!child) return;
    const change = this.#open.size > 0 ? "ref" : "unref";
    for (const handle of [child, child.stdin, child.stdout]) handle[change]?.();
  }
}

// Hosts load a plugin once per session or project, and all of them share one process.
const bridge = (globalThis[Symbol.for(`context-mode-rs:${AGENT}`)] ??= new Bridge());

const quietly = (run) => async (...args) => {
  try {
    return await run(...args);
  } catch {
    // A broken shim must not break the host.
    return undefined;
  }
};

const replaceFields = (target, source) => {
  for (const key of Object.keys(target)) delete target[key];
  Object.assign(target, source);
};

const textPart = (text) => ({ type: "text", text });
