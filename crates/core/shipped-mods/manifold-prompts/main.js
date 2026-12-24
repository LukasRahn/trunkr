// The prompt library (#1074), as the prompt list orders it: a click puts a prompt into the
// active pane, asking there for its gaps.
const draw = () => {
  const prompts = manifold.prompts();
  if (prompts.length === 0) {
    manifold.show({ text: "No prompts yet", tone: "faint" });
    return;
  }
  const rows = prompts.map((p) => ({
    column: [
      { button: p.title, onClick: () => manifold.usePrompt(p.id) },
      { text: p.line, tone: "faint" },
    ],
  }));
  manifold.show({ column: rows });
};

manifold.on("prompts", draw);
draw();
