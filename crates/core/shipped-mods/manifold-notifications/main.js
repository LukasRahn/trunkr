// Manifold's notifications (#1057): the cards of agents that want the user and of the app, then
// the toasts, as the layout's `notifications` part shows them. Duplicate it to change it.
const MARK = { input: "needsYou", approval: "needsYou", done: "done" };

const card = (n) => {
  const head = [];
  if (MARK[n.kind]) head.push({ mark: MARK[n.kind] });
  if (n.title) head.push({ text: n.title, bold: true });
  const parts = [];
  if (head.length) parts.push({ row: head });
  if (n.text) parts.push({ text: n.text, tone: n.kind === "warning" ? "warning" : "dim" });
  const buttons = [];
  if (n.pane) buttons.push({ button: "Open", onClick: () => manifold.notice.open(n.id) });
  buttons.push({ button: "Dismiss", onClick: () => manifold.notice.dismiss(n.id) });
  parts.push({ row: buttons });
  return { column: parts };
};

const toast = (n) => ({ text: n.text, tone: n.kind === "refused" ? "warning" : "dim" });

const draw = () => {
  const all = manifold.props().notifications || [];
  const cards = all.filter((n) => n.kind !== "toast" && n.kind !== "refused");
  const toasts = all.filter((n) => n.kind === "toast" || n.kind === "refused");
  const parts = [];
  cards.forEach((n, i) => {
    if (i) parts.push({ divider: true });
    parts.push(card(n));
  });
  if (cards.length && toasts.length) parts.push({ divider: true });
  toasts.forEach((n) => parts.push(toast(n)));
  manifold.show({ column: parts });
};

draw();
manifold.on("props", draw);
