const sessionOf = (ctx) => ctx.sessionManager.getSessionId();

export default function contextMode(omp) {
  const registered = new Set();

  const start = async () => {
    if (!(await bridge.start())) return;
    for (const tool of bridge.tools) {
      if (registered.has(tool.name)) continue;
      registered.add(tool.name);
      omp.registerTool({
        name: tool.name,
        label: tool.name,
        description: tool.description,
        parameters: tool.inputSchema,
        loadMode: "essential",
        async execute(callId, args, signal, _onUpdate, ctx) {
          const { text, blocks, isError } = await bridge.call(tool.name, ctx.cwd, sessionOf(ctx), callId, args, signal);
          return { content: (blocks ?? [text]).map(textPart), isError };
        },
      });
    }
  };

  const forward = (name, apply) =>
    omp.on(
      name,
      quietly(async (event, ctx) => {
        const effects = await bridge.event(name, ctx.cwd, sessionOf(ctx), event);
        return apply?.(effects ?? {}, event);
      }),
    );

  let active = false;
  omp.on(
    "session_start",
    quietly(async (event, ctx) => {
      if (!active) bridge.users++;
      active = true;
      await start();
      await bridge.event("session_start", ctx.cwd, sessionOf(ctx), event);
    }),
  );
  omp.on(
    "session_shutdown",
    quietly(async () => {
      if (!active) return;
      active = false;
      bridge.users--;
      if (bridge.users === 0) bridge.stop();
    }),
  );
  omp.on(
    "before_agent_start",
    quietly(async (event, ctx) => {
      // OMP runs this event again when a tool is registered in it. So a restarted bridge keeps the tools it has.
      await bridge.start();
      const effects = await bridge.event("before_agent_start", ctx.cwd, sessionOf(ctx), event);
      const out = {};
      if (bridge.instructions) out.systemPrompt = [...event.systemPrompt, bridge.instructions];
      if (effects?.inject) {
        out.message = { customType: "context-mode-rs", content: effects.inject, display: false };
      }
      return out;
    }),
  );
  forward("tool_call", ({ verdict, reason, input, inject }) => {
    const additionalContext = inject || undefined;
    if (verdict === "deny" || verdict === "ask") return { block: true, reason };
    if (verdict === "rewrite") return { input, additionalContext };
    return additionalContext && { additionalContext };
  });
  forward("tool_result", ({ verdict, text, inject }) => {
    const additionalContext = inject || undefined;
    if (verdict === "replace") return { content: [textPart(text)], additionalContext };
    return additionalContext && { additionalContext };
  });
  forward("session_compact");
}
