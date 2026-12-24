// Every agent with its state, and how long it worked today. Needs nothing beyond the base.
const today = () => new Date().toISOString().slice(0, 10);
let last = Date.now();
let working = new Set();

// The minutes each agent worked today, by its id; a new day starts from nothing.
function sums() {
  const saved = manifold.store.get("today");
  return saved && saved.day === today() ? saved.sums : {};
}

function update() {
  const now = Date.now();
  const worked = sums();
  for (const id of working) worked[id] = (worked[id] || 0) + (now - last) / 60000;
  manifold.store.set("today", { day: today(), sums: worked });
  last = now;
  const agents = manifold.agents();
  working = new Set(agents.filter((a) => a.state === "working").map((a) => a.id));
  const rows = agents.map((a) => ({
    row: [
      { mark: a.state },
      a.name,
      { text: `${Math.round(worked[a.id] || 0)} min`, tone: "dim" },
    ],
  }));
  const none = [{ text: "No agents", tone: "dim" }];
  manifold.show({ column: [{ text: "Today", bold: true }, ...(rows.length ? rows : none)] });
}

manifold.on("agents", update);
manifold.every(60, update);
update();
