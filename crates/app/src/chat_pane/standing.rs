//! For the tests: a chat in a window of its own whose agent is up, with nobody behind it.

use gpui::{Entity, Focusable as _, TestAppContext, VisualTestContext};
use serde_json::{Value, json};
use trunkr_chat::claude::Claude;
use trunkr_core::clock::epoch_now_ms;

use super::ChatView;

pub(super) struct Standing<'a> {
    pub view: Entity<ChatView>,
    pub folder: tempfile::TempDir,
    /// The app's data folder.
    pub data: tempfile::TempDir,
    pub cx: &'a mut VisualTestContext,
}

/// Claude Code with the models `opus` (four efforts) and `haiku` (none), and three commands. The
/// keys are in the message field.
pub(super) fn chat(cx: &mut TestAppContext) -> Standing<'_> {
    let data = tempfile::tempdir().unwrap();
    let config = crate::config::load_isolated(data.path());
    cx.update(|cx| {
        trunkr_ui::init(cx);
        cx.set_global(crate::config::AppConfig(config));
    });
    cx.executor().allow_parking();
    // macOS' temp folder stands behind a link, and a picture is read only where it really is.
    let temp = std::env::temp_dir();
    let temp = if cfg!(windows) { temp } else { temp.canonicalize().unwrap() };
    let folder = tempfile::tempdir_in(temp).unwrap();
    let agent = trunkr_core::agents::find("claude").unwrap();
    let (view, cx) =
        cx.add_window_view(|_, cx| ChatView::new(agent, folder.path().into(), None, 13.0, cx));
    let model = |id: &str, efforts: &[&str]| {
        json!({"value": id, "resolvedModel": id, "displayName": id, "description": "",
            "supportedEffortLevels": efforts})
    };
    let commands =
        [("compact", "Sums up", "<what to keep>"), ("review", "Reads", ""), ("init", "", "")];
    let command = |(name, about, hint): (&str, &str, &str)| json!({"name": name, "description": about, "argumentHint": hint});
    let up = json!({
        "models": [model("opus", &["low", "medium", "high", "max"]), model("haiku", &[])],
        "commands": commands.map(command),
        "current_permission_mode": "default",
    });
    let mut chat = Standing { view, folder, data, cx };
    chat.with(|view, _, cx| {
        view.meets(Box::new(Claude::new(None, false)));
        view.changed(cx);
    });
    chat.hears(&json!({"type": "control_response", "response":
        {"subtype": "success", "request_id": "t1", "response": up}}));
    chat.with(|view, window, cx| {
        view.set_model("opus", cx);
        window.focus(&view.composer.focus_handle(cx), cx);
    });
    chat
}

impl ChatView {
    /// Its agent is up and rests, with nobody behind it.
    pub(crate) fn stands(&mut self, cx: &mut gpui::Context<Self>) {
        self.meets(Box::new(Claude::new(None, false)));
        let up = json!({"type": "control_response", "response":
            {"subtype": "success", "request_id": "t1", "response": {"models": []}}});
        self.talk.receive(&up.to_string(), epoch_now_ms());
        self.changed(cx);
    }

    /// A program is behind it, which reads what it is sent and says nothing.
    pub(crate) fn is_heard(&mut self) {
        let (program, args) = match cfg!(windows) {
            true => ("findstr", vec!["/c:nobody writes this line"]),
            false => ("sh", vec!["-c", "cat > /dev/null"]),
        };
        let args = args.into_iter().map(str::to_owned).collect();
        let launch = trunkr_process::Launch { program: program.into(), args };
        let running = trunkr_process::spawn(&launch, &std::env::temp_dir(), &[]).unwrap();
        self.running = Some(running.into());
    }

    /// Its agent says `lines`, one after the other.
    pub(crate) fn hears_lines(&mut self, lines: &[Value], cx: &mut gpui::Context<Self>) {
        for line in lines {
            self.talk.receive(&line.to_string(), epoch_now_ms());
        }
        self.changed(cx);
    }

    /// Its turn ends at the plan's limit, which resets at `secs` (seconds since the epoch).
    pub(crate) fn meets_limit(&mut self, secs: u64, cx: &mut gpui::Context<Self>) {
        let words = json!([{"type": "text", "text": "You've hit your session limit"}]);
        let lines = [
            json!({"type": "rate_limit_event",
                "rate_limit_info": {"status": "rejected", "resetsAt": secs}}),
            json!({"type": "assistant", "error": "rate_limit", "is_api_error_message": true,
                "message": {"id": "limit", "content": words}}),
            json!({"type": "result", "subtype": "success", "is_error": true, "result": ""}),
        ];
        self.hears_lines(&lines, cx);
    }
}

impl Standing<'_> {
    pub(super) fn with<R>(
        &mut self,
        does: impl FnOnce(&mut ChatView, &mut gpui::Window, &mut gpui::Context<ChatView>) -> R,
    ) -> R {
        let view = self.view.clone();
        let out = self.cx.update(|window, cx| view.update(cx, |view, cx| does(view, window, cx)));
        self.cx.run_until_parked();
        out
    }

    /// One line from the agent.
    pub(super) fn hears(&mut self, line: &Value) {
        let line = line.to_string();
        self.with(|view, _, cx| {
            view.talk.receive(&line, epoch_now_ms());
            view.changed(cx);
        });
    }

    pub(super) fn keys(&mut self, keys: &str) {
        self.cx.simulate_keystrokes(keys);
        self.cx.run_until_parked();
    }

    pub(super) fn field(&mut self) -> String {
        self.with(|view, _, cx| view.composer.read(cx).text(cx).to_string())
    }
}
