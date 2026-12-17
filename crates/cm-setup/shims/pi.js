const sessionOf = (ctx) => ctx.sessionManager.getSessionId();

export default function contextMode(pi) {
  const registered = new Set();

  const start = async () => {
    if (!(await bridge.start())) return;
    for (const tool of bridge.tools) {
      if (registered.has(tool.name)) continue;
      registered.add(tool.name);
      pi.registerTool({
        name: tool.name,
        label: tool.name,
        description: tool.description,
        parameters: tool.inputSchema,
        async execute(callId, args, signal, _onUpdate, ctx) {
          const { text, blocks, isError } = await bridge.call(tool.name, ctx.cwd, sessionOf(ctx), callId, args, signal);
          return { content: (blocks ?? [text]).map(textPart), details: undefined, isError };
        },
      });
    }
  };

  const forward = (name, apply) =>
    pi.on(
      name,
      quietly(async (event, ctx) => {
        const effects = await bridge.event(name, ctx.cwd, sessionOf(ctx), event);
        return apply?.(effects ?? {}, event);
      }),
    );

  let active = false;
  pi.on(
    "session_start",
    quietly(async (event, ctx) => {
      if (!active) bridge.users++;
      active = true;
      await start();
      await bridge.event("session_start", ctx.cwd, sessionOf(ctx), event);
    }),
  );
  pi.on(
    "session_shutdown",
    quietly(async (event) => {
      if (!active) return;
      active = false;
      bridge.users--;
      // A new session follows at once for the other reasons, and it can use the same process.
      if (bridge.users === 0 && ["quit", "reload"].includes(event.reason)) bridge.stop();
    }),
  );
  pi.on(
    "before_agent_start",
    quietly(async (event, ctx) => {
      await start();
      const out = {};
      if (bridge.instructions) {
        const options = event.systemPromptOptions;
        // Without sections, our text goes behind the prompt of the host.
        if (options) (options.sections ??= {})["context-mode-rs"] = bridge.instructions;
        else out.systemPrompt = [event.systemPrompt, bridge.instructions].filter(Boolean).join("\n\n");
      }
      const effects = await bridge.event("before_agent_start", ctx.cwd, sessionOf(ctx), event);
      if (effects?.inject) {
        out.message = { customType: "context-mode-rs", content: effects.inject, display: false };
      }
      return Object.keys(out).length > 0 ? out : undefined;
    }),
  );
  forward("tool_call", ({ verdict, reason, input }, event) => {
    if (verdict === "deny" || verdict === "ask") return { block: true, reason };
    if (verdict === "rewrite") replaceFields(event.input, input);
    return undefined;
  });
  forward("tool_result", ({ verdict, text, inject }, event) => {
    const content = verdict === "replace" ? [textPart(text)] : event.content;
    if (inject) return { content: [...content, textPart(inject)] };
    return verdict === "replace" ? { content } : undefined;
  });
  forward("session_compact");
}
