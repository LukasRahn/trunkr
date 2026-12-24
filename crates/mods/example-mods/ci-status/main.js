// The last five CI runs of the workspace's branch, through the GitHub CLI; Open shows one.
const MARKS = { success: "done", failure: "needsYou" };
const FIELDS = "databaseId,status,conclusion,displayTitle,url";

async function refresh() {
  const workspace = manifold.workspace();
  if (!workspace || !workspace.branch) {
    manifold.show({ text: "No branch here", tone: "dim" });
    return;
  }
  const branch = workspace.branch;
  try {
    const args = ["run", "list", "--branch", branch, "--limit", "5", "--json", FIELDS];
    const out = await manifold.run("gh", args);
    if (out.code !== 0) {
      manifold.show({ text: out.stderr.trim() || "gh failed", tone: "danger" });
      return;
    }
    const runs = JSON.parse(out.stdout).map((run) => ({
      row: [
        { mark: run.status === "completed" ? MARKS[run.conclusion] || "idle" : "working" },
        run.displayTitle,
        { button: "Open", onClick: () => manifold.open(run.url) },
      ],
    }));
    manifold.show({ column: [{ text: branch, bold: true }, ...runs] });
  } catch (e) {
    manifold.show({ text: String(e.message || e), tone: "danger" });
  }
}

manifold.on("workspace", refresh);
manifold.every(30, refresh);
refresh();
