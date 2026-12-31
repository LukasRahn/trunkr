//! Settings › Agents, under the agents: what tells the user of one that waits.

use std::io::Read;

use gpui::{
    AnyElement, App, Context, Div, PathPromptOptions, WeakEntity, Window, div, prelude::*, px,
};
use serde_json::{Value, json};
use trunkr_core::chrome::{ChromeTheme, tokens};
use trunkr_core::settings_index::{self as index, row_of};
use trunkr_core::sound::{self, Sound};
use trunkr_pulse::come_back::{GO_ON_KEY, GoOn};
use trunkr_ui::{Button, IconButton, IconKind, Size, Tip, hsla};

use super::rows::{
    ROW_INDENT, card, check, heading, icheck, label_block, off_while, row_box, seg, spot,
};
use super::{Cat, SettingsPanel, config_of, page_failed, set_setting, setting, setting_value};
use crate::icons;
use crate::workspace::Workspace;

/// `settings.pulse`'s switches; their words are the index's `set-pulse-<n>`.
const PULSE: [&str; 3] = ["enabled", "notifications", "inAppNotifications"];

/// Whether agent status is on (`PULSE[0]`), which the rest only works with.
fn status_on(cx: &App) -> bool {
    setting_value(cx, "pulse").is_some_and(|pulse| pulse[PULSE[0]] == true)
}

/// What tells the user that an agent waits: agent status, and indented under it its notifications,
/// messages and sounds.
pub(in crate::workspace) fn alert_rows(
    workspace: &WeakEntity<Workspace>,
    cx: &App,
) -> Vec<AnyElement> {
    let pulse = setting_value(cx, "pulse").cloned().unwrap_or(Value::Null);
    let live = status_on(cx);
    let ids: [&str; PULSE.len()] = ["set-pulse-0", "set-pulse-1", "set-pulse-2"];
    let fails = hook_fails(workspace, cx);
    let mut switches: Vec<AnyElement> = PULSE
        .iter()
        .zip(ids)
        .enumerate()
        .map(|(i, (key, id))| {
            let key = *key;
            let r = row_of(id);
            let desc = if i == 0 { fails.or(r.desc) } else { r.desc };
            let row = check(id, pulse[key] == true, r.label, desc, r.tip, move |on, window, cx| {
                set_pulse(window, cx, key, on)
            });
            if i == 0 { row } else { row.under(live) }.into_any_element()
        })
        .collect();
    // The sounds (#758), after the notifications.
    let sounds = crate::sound::on(cx);
    let switch = icheck("set-sounds", sounds, |on, _, cx| set_setting(cx, sound::KEY, json!(on)));
    switches.push(switch.under(live).into_any_element());
    switches
}

impl SettingsPanel {
    /// The agents, and under them what tells the user that one waits ([`alert_rows`]), and Resume
    /// conversations.
    pub(super) fn render_agents(&self, t: &ChromeTheme, cx: &mut Context<Self>) -> Div {
        let live = status_on(cx);
        let sounds = live && crate::sound::on(cx);
        let mut switches = alert_rows(&self.workspace, cx);
        switches.extend(Sound::ALL.map(|s| sound_row(s, sounds, t, cx)));
        // Resume conversations: absent means on.
        let on = setting(cx, "resumeAgentSessions", true);
        let resume = icheck("set-resume-sessions", on, |on, _, cx| {
            set_setting(cx, "resumeAgentSessions", json!(on))
        });
        switches.push(resume.under(live).into_any_element());
        switches.push(go_on_row(live && on, t, cx));
        div()
            .children(self.agents.clone())
            .child(heading(index::NEEDS_YOU, false, t))
            .child(card(switches, t))
    }
}

/// Whether agents that were at work go on by themselves after a restart. It takes their
/// conversations: `resumes`.
fn go_on_row(resumes: bool, t: &ChromeTheme, cx: &App) -> AnyElement {
    let now = GoOn::of(crate::config::settings(cx));
    let options = GoOn::ALL.map(|(go, label)| (label, go == now));
    let pick = seg("set-go-on", &options, t, |i, cx| {
        if let Some((go, _)) = GoOn::ALL.get(i) {
            set_setting(cx, GO_ON_KEY, json!(go.id()))
        }
    });
    let r = row_of("set-go-on");
    let label = label_block(r.label, r.desc, r.tip.map(|tip| ("set-go-on", tip)), t);
    let row = row_box().justify_between().gap(px(tokens::SPACE_XL)).pl(px(ROW_INDENT));
    spot("set-go-on", off_while(resumes, row.child(label).child(div().flex_none().child(pick))))
}

/// What agent status, and all that goes by it, says where Claude Code's hook does not run.
pub(super) fn hook_fails(workspace: &WeakEntity<Workspace>, cx: &App) -> Option<&'static str> {
    let silent = workspace.upgrade().is_some_and(|ws| !ws.read(cx).claude_spoke());
    let fails = silent && crate::pulse::hook_fails();
    fails.then_some("Claude Code cannot start Trunkr's helper here")
}

/// One of `settings.pulse`'s switches. The first one also adds the agent status hook to Claude Code, or
/// takes it out again; when that fails, the switch goes back and says so.
fn set_pulse(window: &mut Window, cx: &mut App, key: &str, on: bool) {
    save_pulse(cx, key, on);
    if key != "enabled" {
        return;
    }
    let Some(config) = config_of(cx) else { return };
    let hook = crate::pulse::set_hook(config, on, cx);
    let window = window.window_handle();
    cx.spawn(async move |cx| {
        let failed = hook.await.err().filter(|failed| failed.is_latest());
        cx.update(|cx| {
            if let Some(failed) = &failed {
                save_pulse(cx, "enabled", failed.back_to);
            }
            let _ = window.update(cx, |_, window, cx| {
                // Whether the hook runs is known by now ([`hook_fails`]).
                window.refresh();
                if failed.is_some() {
                    let why = "Agent status could not change Claude Code's settings";
                    page_failed(Cat::Agents.label(), why, window, cx)
                }
            });
        });
    })
    .detach();
}

fn save_pulse(cx: &mut App, key: &str, on: bool) {
    let mut pulse = setting_value(cx, "pulse").cloned().filter(Value::is_object);
    let pulse = pulse.get_or_insert_with(|| json!({}));
    pulse[key] = json!(on);
    let pulse = pulse.clone();
    set_setting(cx, "pulse", pulse);
}

/// One of the agents' sounds (#758): its own file (whole on hover) or Built-in, × back to that,
/// Choose… and Play. Indented under agent status as the switch is, still while the sounds are off.
fn sound_row(which: Sound, enabled: bool, t: &ChromeTheme, cx: &App) -> AnyElement {
    let id = match which {
        Sound::NeedsYou => "set-sound-needs",
        Sound::Done => "set-sound-done",
        // Not in `Sound::ALL`: never listed here.
        Sound::Meow => return div().into_any_element(),
    };
    let r = row_of(id);
    let own = setting_value(cx, sound::FILES_KEY).and_then(|f| f[which.id()].as_str());
    let name = trunkr_ui::cut_text((id, 0usize), own.unwrap_or("Built-in").to_owned())
        .max_w(px(180.0))
        .text_ellipsis_start()
        .text_size(px(tokens::UI_FONT_SM))
        .text_color(hsla(if own.is_some() { t.text } else { t.text_dim }));
    let clear = own.filter(|_| enabled).map(|_| {
        let x = IconButton::svg((id, 1usize), IconKind::Close, icons::CLOSE)
            .on_press(move |_, _, cx| set_sound_file(cx, which, None));
        Tip::new((id, 2usize), "Back to built-in", x)
    });
    let choose = Button::new((id, 3usize), "Choose\u{2026}")
        .size(Size::Compact)
        .disabled(!enabled)
        .on_press(move |_, window, cx| pick_sound(which, window, cx));
    let play = Button::new((id, 4usize), "Play")
        .size(Size::Compact)
        .disabled(!enabled)
        .on_press(move |_, _, cx| crate::sound::play(which, cx));
    let label = label_block(r.label, r.desc, r.tip.map(|tip| (id, tip)), t);
    let controls = div().flex_none().flex().items_center().gap(px(tokens::SPACE_SM));
    let name = div().child(name).when(!enabled, |d| d.opacity(0.5));
    let controls = controls.child(name).children(clear);
    let row = row_box()
        .justify_between()
        .pl(px(ROW_INDENT))
        .child(label.when(!enabled, |d| d.opacity(0.5)))
        .child(controls.child(choose).child(play));
    spot(id, row)
}

/// Choose… for `which` (#758): a WAV file on this device becomes its own, anything else is
/// refused.
fn pick_sound(which: Sound, window: &mut Window, cx: &mut App) {
    let picked = cx.prompt_for_paths(PathPromptOptions {
        files: true,
        directories: false,
        multiple: false,
        prompt: None,
    });
    let window = window.window_handle();
    cx.spawn(async move |cx| {
        let Ok(Ok(Some(paths))) = picked.await else { return };
        let Some(path) = paths.into_iter().next() else { return };
        // Checked before it is opened: a share is never read (`playable_path`).
        let wav = sound::playable_path(&path) && {
            let mut head = [0; 12];
            let read = std::fs::File::open(&path).and_then(|mut f| f.read_exact(&mut head));
            read.is_ok() && sound::is_wav(&head)
        };
        cx.update(|cx| {
            if wav {
                set_sound_file(cx, which, Some(path.to_string_lossy().into_owned()));
            } else {
                let _ = window.update(cx, |_, window, cx| {
                    page_failed(Cat::Agents.label(), "Not a WAV file on this device", window, cx)
                });
            }
        });
    })
    .detach();
}

/// `which`'s own file in `settings.soundFiles` (on this device only), or none: the built-in one.
fn set_sound_file(cx: &mut App, which: Sound, path: Option<String>) {
    let files = setting_value(cx, sound::FILES_KEY).and_then(Value::as_object);
    let mut files = files.cloned().unwrap_or_default();
    match path {
        Some(path) => files.insert(which.id().into(), json!(path)),
        None => files.remove(which.id()),
    };
    set_setting(cx, sound::FILES_KEY, Value::Object(files));
}
