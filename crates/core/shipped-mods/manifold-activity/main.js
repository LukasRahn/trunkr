// Manifold's Activity (#1064): every agent under its state's section, over the newest entries of
// the log, as the layout's `activity` part shows it. A click on an agent or an entry shows its
// pane. Duplicate it to change it.
const agent = (a) => ({
  row: [
    { mark: a.state },
    { button: a.name, onClick: () => manifold.showPane(a.id) },
    { text: [a.tab, a.detail, a.age].filter(Boolean).join(" · "), tone: "dim" },
  ],
});

const entry = (e) => ({
  row: [
    { text: e.time, tone: "faint" },
    { button: e.label, onClick: () => manifold.showPane(e.pane) },
    { text: e.text, tone: "dim" },
  ],
});

const draw = () => {
  const activity = manifold.activity() || { sections: [], log: [] };
  const parts = [];
  for (const s of activity.sections) {
    parts.push({ text: `${s.title} ${s.agents.length}`, bold: true });
    if (!s.agents.length) parts.push({ text: s.empty, tone: "faint" });
    s.agents.forEach((a) => parts.push(agent(a)));
  }
  parts.push({ divider: true });
  parts.push({ text: "Log", bold: true });
  if (!activity.log.length) parts.push({ text: "Nothing yet", tone: "faint" });
  activity.log.forEach((e) => parts.push(entry(e)));
  manifold.show({ column: parts });
};

draw();
manifold.on("activity", draw);
