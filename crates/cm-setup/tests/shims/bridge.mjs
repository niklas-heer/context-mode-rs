#!/usr/bin/env node
// Stands in for `context-mode-rs bridge`. It logs what it gets. An event is answered with the `__effects` found in its
// payload, and the tool name decides what a call does.
import { appendFileSync } from "node:fs";
import { createInterface } from "node:readline";

const log = (entry) => appendFileSync(process.env.BRIDGE_LOG, `${JSON.stringify(entry)}\n`);
const reply = (message) => process.stdout.write(`${JSON.stringify({ v: 1, ...message })}\n`);

const find = (value) => {
  if (value === null || typeof value !== "object") return undefined;
  if (value.__effects) return value.__effects;
  return Object.values(value).map(find).find(Boolean);
};

log({ type: "start", pid: process.pid, args: process.argv.slice(2) });

const schema = { type: "object", properties: { text: { type: "string" } }, additionalProperties: false };
const tools = ["echo", "slow", "die", "fail"].map((name) => ({ name, description: `${name}!`, inputSchema: schema }));

const handlers = {
  hello({ id }) {
    if (process.env.BRIDGE_REFUSES) return reply({ id, ok: false, error: "INVALID_ARGS: version 2 is needed" });
    reply({ id, ok: true, instructions: "Use the tools.", tools });
  },
  event({ id, payload }) {
    const effects = find(payload) ?? { verdict: "continue" };
    if (effects.verdict !== "silent") reply({ id, ok: true, effects });
  },
  call({ id, tool, args }) {
    if (tool === "echo") reply({ id, ok: true, blocks: ["head", args.text], isError: false });
    if (tool === "fail") reply({ id, ok: true, blocks: ["NOT_FOUND: no"], isError: true });
    if (tool === "die") process.exit(1);
  },
  cancel({ id }) {
    reply({ id, ok: false, error: "CANCELLED: late" });
  },
  bye() {},
};

createInterface({ input: process.stdin })
  .on("line", (line) => {
    const message = JSON.parse(line);
    log(message);
    handlers[message.type](message);
  })
  .on("close", () => log({ type: "end" }));
