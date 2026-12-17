const refuse = ({ verdict, reason }) => {
  if (verdict === "deny" || verdict === "ask") throw new Error(reason);
};

const acquire = async (hostVersion) => {
  bridge.users++;
  await bridge.start(hostVersion);
};

const release = () => {
  bridge.users--;
  if (bridge.users === 0) bridge.stop();
};

// OpenCode 1.x.
async function server({ directory }) {
  await acquire("1.x");
  const schemas = new Map(bridge.tools.map((tool) => [tool.name, tool.inputSchema]));
  const tool = Object.fromEntries(
    bridge.tools.map(({ name, description, inputSchema }) => [
      name,
      {
        description,
        args: inputSchema.properties ?? {},
        async execute(args, { sessionID, callID, directory: cwd, abort }) {
          const { text, isError } = await bridge.call(name, cwd ?? directory, sessionID, callID, args, abort);
          if (isError) throw new Error(text);
          return text;
        },
      },
    ]),
  );
  const ask = quietly((name, session, payload) => bridge.event(name, directory, session, payload));

  return {
    tool,
    // OpenCode marks every property as required. The schema that the bridge sent is the right one.
    "tool.definition": async ({ toolID }, output) => {
      if (schemas.has(toolID)) output.jsonSchema = schemas.get(toolID);
    },
    event: async ({ event }) => {
      if (event.type !== "session.created" && event.type !== "session.compacted") return;
      await ask(event.type, event.properties?.sessionID ?? event.properties?.info?.id, event);
    },
    "chat.message": async (input, output) => {
      await bridge.start("1.x");
      const effects = await ask("chat.message", input.sessionID, { input, output });
      const last = output.parts.at(-1);
      if (!effects?.inject || !last) return;
      const { sessionID, messageID } = last;
      // Parts are ordered by id, so ours has to sort behind the last one.
      output.parts.push({ id: `${last.id}z`, sessionID, messageID, ...textPart(effects.inject), synthetic: true });
    },
    "experimental.chat.system.transform": async (_input, output) => {
      if (bridge.instructions) output.system.push(bridge.instructions);
    },
    "tool.execute.before": async (input, output) => {
      const effects = (await ask("tool.execute.before", input.sessionID, { input, output })) ?? {};
      refuse(effects);
      if (effects.verdict === "rewrite") replaceFields(output.args, effects.input);
    },
    "tool.execute.after": async (input, output) => {
      const { verdict, text, inject } = (await ask("tool.execute.after", input.sessionID, { input, output })) ?? {};
      if (verdict === "replace") output.output = text;
      if (inject) output.output += `\n\n${inject}`;
    },
    "experimental.session.compacting": async (input, output) => {
      const effects = await ask("experimental.session.compacting", input.sessionID, { input, output });
      if (effects?.inject) output.context.push(effects.inject);
    },
    dispose: async () => release(),
  };
}

// OpenCode 2.x.
async function setup(ctx) {
  const version = ctx.app?.version ?? "2.x";
  const cwd = ctx.location.directory;
  await acquire(version);
  // Text for the model that belongs to the current turn of a session.
  const turn = new Map();
  const ask = quietly((name, event) => bridge.event(name, cwd, event.sessionID, event));

  await ctx.tool.transform((editor) => {
    for (const { name, description, inputSchema } of bridge.tools) {
      editor.add({
        name,
        description,
        input: inputSchema,
        options: { codemode: false },
        async execute(args, { sessionID, id, signal }) {
          const { text, isError } = await bridge.call(name, cwd, sessionID, id, args, signal);
          if (isError) throw new Error(text);
          return { content: text };
        },
      });
    }
  });
  await ctx.session.hook("prompt", async (event) => {
    await bridge.start(version);
    const effects = await ask("prompt", event);
    turn.delete(event.sessionID);
    if (effects?.inject) turn.set(event.sessionID, effects.inject);
  });
  await ctx.session.hook("context", async (event) => {
    if (bridge.instructions) event.system.push(textPart(bridge.instructions));
    if (turn.has(event.sessionID)) event.system.push(textPart(turn.get(event.sessionID)));
  });
  await ctx.session.hook("compaction", async (event) => {
    const effects = await ask("compaction", event);
    if (effects?.inject) event.system.push(textPart(effects.inject));
  });
  await ctx.tool.hook("execute.before", async (event) => {
    const effects = (await ask("execute.before", event)) ?? {};
    refuse(effects);
    if (effects.verdict === "rewrite") event.input = effects.input;
  });
  await ctx.tool.hook("execute.after", async (event) => {
    const { verdict, text, inject } = (await ask("execute.after", event)) ?? {};
    if (event.status !== "completed") return;
    if (verdict === "replace") event.result = { ...event.result, content: text };
    if (inject) {
      const { content } = event.result;
      const parts = Array.isArray(content) ? content : [textPart(content ?? "")];
      event.result = { ...event.result, content: [...parts, textPart(inject)] };
    }
  });
  return release;
}

export default { id: "context-mode-rs", server, setup };
