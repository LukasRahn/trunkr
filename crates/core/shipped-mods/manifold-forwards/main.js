// The port forwards (#1073): each with its state and a switch; their editor stays in Settings.
const STATES = {
  on: { text: "On", tone: "accent" },
  connecting: { text: "Connecting", tone: "warning" },
  failed: { text: "Failed", tone: "danger" },
  off: { text: "Off", tone: "faint" },
};

const draw = () => {
  const forwards = manifold.forwards();
  if (forwards.length === 0) {
    manifold.show({
      column: [
        { text: "No port forwards", tone: "faint" },
        { button: "New forward", onClick: () => manifold.forwards.edit() },
      ],
    });
    return;
  }
  const rows = [];
  for (const f of forwards) {
    if (rows.length > 0) rows.push({ divider: true });
    const on = f.state === "on" || f.state === "connecting";
    const state = Object.assign({}, STATES[f.state] || STATES.off);
    if (f.why) state.text = f.why;
    const head = [state];
    if (f.usable) {
      head.push({
        button: on ? "Turn off" : "Turn on",
        onClick: () => manifold.forwards.switch(f.id, !on),
      });
    }
    rows.push({
      column: [
        f.name,
        { text: f.line, tone: f.usable ? "faint" : "danger" },
        { row: head },
      ],
    });
  }
  rows.push({ button: "Edit forwards…", onClick: () => manifold.forwards.edit() });
  manifold.show({ column: rows });
};

manifold.on("forwards", draw);
draw();
