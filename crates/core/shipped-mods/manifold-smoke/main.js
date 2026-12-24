// The smoke-test list (#1072): the checks the agents added, newest first. Works ticks one off,
// Doesn't work asks for a note that goes to the check's agent, x takes it off the list.
const draw = () => {
  const checks = manifold.smokeChecks();
  if (checks.length === 0) {
    manifold.show({ text: "No smoke tests yet", tone: "faint" });
    return;
  }
  const rows = [];
  for (const c of checks) {
    if (rows.length > 0) rows.push({ divider: true });
    const about = [c.text, { text: c.detail, tone: "faint" }];
    if (c.state === "fails" && c.note) about.push({ text: c.note, tone: "danger" });
    const ends =
      c.state === "open"
        ? [
            { button: "Works", onClick: () => manifold.smoke.works(c.id) },
            { button: "Doesn't work", onClick: () => manifold.smoke.fails(c.id) },
          ]
        : [
            c.state === "works"
              ? { text: "Works", tone: "accent" }
              : { text: "Doesn't work", tone: "danger" },
            { button: "Reopen", onClick: () => manifold.smoke.reopen(c.id) },
          ];
    ends.push({ button: "\u2715", onClick: () => manifold.smoke.remove(c.id) });
    rows.push({ column: about }, { row: ends });
  }
  const done = checks.filter((c) => c.state !== "open").length;
  if (done > 0) {
    rows.push({ button: `Clear done (${done})`, onClick: () => manifold.smoke.clearDone() });
  }
  manifold.show({ column: rows });
};

manifold.on("smokeChecks", draw);
draw();
