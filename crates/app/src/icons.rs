//! The line icons (a 24px grid, a 2px round stroke), the window
//! buttons, the brand mark and the sign-in providers' logos, as SVG. gpui paints an SVG as a mask
//! in the element's own `text_color`, so every icon needs one set on it.

use std::rc::Rc;
use std::sync::{Arc, LazyLock};

use gpui::{AnyElement, Div, Image, ImageFormat, SharedString, Svg, div, img, prelude::*, px, svg};
use trunkr_core::chrome::{ChromeTheme, Rgba, tokens};
use trunkr_core::contrast::relative_luminance;
use trunkr_core::palette::Rgb;
use trunkr_ui::{MenuItem, SelectLead, hsla};

macro_rules! line_icon {
    ($($shape:literal),*) => {
        concat!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="black" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">"#,
            $($shape,)*
            "</svg>"
        )
        .as_bytes()
    };
}

pub const CHEVRON_UP: &[u8] = line_icon!(r#"<path d="m6 15 6-6 6 6"/>"#);
pub use trunkr_ui::icons::{CHECK, CHEVRON, CLOSE, RIGHT};
/// Two arrows away from each other: more of what is between.
pub const UNFOLD: &[u8] = line_icon!(r#"<path d="m7 9 5-5 5 5"/>"#, r#"<path d="m7 15 5 5 5-5"/>"#);
/// Two arrows towards each other: less of it.
pub const FOLD: &[u8] = line_icon!(r#"<path d="m7 4 5 5 5-5"/>"#, r#"<path d="m7 20 5-5 5 5"/>"#);
pub const PLUS: &[u8] = line_icon!(r#"<path d="M12 5v14"/>"#, r#"<path d="M5 12h14"/>"#);
pub const MINUS: &[u8] = line_icon!(r#"<path d="M5 12h14"/>"#);
/// An arrow turning back: discard a change.
pub const DISCARD: &[u8] =
    line_icon!(r#"<path d="M9 14 4 9l5-5"/>"#, r#"<path d="M4 9h10a5.5 5.5 0 0 1 0 11h-3"/>"#);
/// A warning: what an entry needs is not here.
pub const ALERT: &[u8] = line_icon!(
    r#"<path d="m21.73 18-8-14a2 2 0 0 0-3.48 0l-8 14A2 2 0 0 0 4 21h16a2 2 0 0 0 1.73-3"/>"#,
    r#"<path d="M12 9v4"/>"#,
    r#"<path d="M12 17h.01"/>"#
);
/// The diff's steps: to the file before and after, to the change above and below.
pub const LEFT: &[u8] = line_icon!(r#"<path d="m15 6-6 6 6 6"/>"#);
pub const UP: &[u8] = line_icon!(r#"<path d="M12 19V5"/>"#, r#"<path d="m6 11 6-6 6 6"/>"#);
pub const DOWN: &[u8] = line_icon!(r#"<path d="M12 5v14"/>"#, r#"<path d="m6 13 6 6 6-6"/>"#);
/// A prompt: what a plain shell pane runs.
pub const SHELL: &[u8] = line_icon!(r#"<path d="m5 7 5 5-5 5"/>"#, r#"<path d="M12 17h7"/>"#);
/// A four-pointed spark with hollow sides: a pane an agent works in.
pub const AGENT: &[u8] =
    line_icon!(r#"<path d="M12 3Q13 11 21 12Q13 13 12 21Q11 13 3 12Q11 11 12 3Z"/>"#);
/// Words taken over into an answer, a prompt used once more, one kept at hand, a conversation that
/// goes over to another agent, a checkout beside the first.
pub const REPLY: &[u8] =
    line_icon!(r#"<path d="M9 7 4 12l5 5"/>"#, r#"<path d="M4 12h10a6 6 0 0 1 6 6"/>"#);
pub const AGAIN: &[u8] =
    line_icon!(r#"<path d="M4 5v4.500h4.500"/>"#, r#"<path d="M4.700 9.500a8 8 0 1 1-.7 4.500"/>"#);
pub const PIN: &[u8] =
    line_icon!(r#"<path d="M9 4h6l-1 6 3 3.500H7L10 10Z"/>"#, r#"<path d="M12 13.500V20"/>"#);
/// The same, for one that is pinned.
pub const PINNED: &[u8] = line_icon!(
    r#"<path fill="black" d="M9 4h6l-1 6 3 3.500H7L10 10Z"/>"#,
    r#"<path d="M12 13.500V20"/>"#
);
pub const HAND_OVER: &[u8] = line_icon!(
    r#"<path d="M4 12h11"/>"#,
    r#"<path d="m11 7 5 5-5 5"/>"#,
    r#"<path d="M20 5v14"/>"#
);
pub const WORKTREE: &[u8] = line_icon!(
    r#"<path d="M3 15V6a1 1 0 0 1 1-1h4l2 2h5"/>"#,
    r#"<path d="M7 19v-8a1 1 0 0 1 1-1h4l2 2h6a1 1 0 0 1 1 1v6a1 1 0 0 1-1 1H8a1 1 0 0 1-1-1Z"/>"#
);
/// The agents' own marks (#755) where there is one, from LobeHub's icons (MIT,
/// github.com/lobehub/lobe-icons; `ci/notices/notices.hbs` names them); the marks are their
/// vendors'. Filled, where the line icons are stroked.
macro_rules! brand_icon {
    ($path:literal) => {
        concat!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="black" fill-rule="evenodd">"#,
            $path,
            "</svg>"
        )
        .as_bytes()
    };
}

/// Claude Code's mark.
pub const CLAUDE: &[u8] = brand_icon!(
    r#"<path d="M4.709 15.955l4.72-2.647.08-.23-.08-.128H9.2l-.79-.048-2.698-.073-2.339-.097-2.266-.122-.571-.121L0 11.784l.055-.352.48-.321.686.06 1.52.103 2.278.158 1.652.097 2.449.255h.389l.055-.157-.134-.098-.103-.097-2.358-1.596-2.552-1.688-1.336-.972-.724-.491-.364-.462-.158-1.008.656-.722.881.06.225.061.893.686 1.908 1.476 2.491 1.833.365.304.145-.103.019-.073-.164-.274-1.355-2.446-1.446-2.49-.644-1.032-.17-.619a2.97 2.97 0 01-.104-.729L6.283.134 6.696 0l.996.134.42.364.62 1.414 1.002 2.229 1.555 3.03.456.898.243.832.091.255h.158V9.01l.128-1.706.237-2.095.23-2.695.08-.76.376-.91.747-.492.584.28.48.685-.067.444-.286 1.851-.559 2.903-.364 1.942h.212l.243-.242.985-1.306 1.652-2.064.73-.82.85-.904.547-.431h1.033l.76 1.129-.34 1.166-1.064 1.347-.881 1.142-1.264 1.7-.79 1.36.073.11.188-.02 2.856-.606 1.543-.28 1.841-.315.833.388.091.395-.328.807-1.969.486-2.309.462-3.439.813-.042.03.049.061 1.549.146.662.036h1.622l3.02.225.79.522.474.638-.079.485-1.215.62-1.64-.389-3.829-.91-1.312-.329h-.182v.11l1.093 1.068 2.006 1.81 2.509 2.33.127.578-.322.455-.34-.049-2.205-1.657-.851-.747-1.926-1.62h-.128v.17l.444.649 2.345 3.521.122 1.08-.17.353-.608.213-.668-.122-1.374-1.925-1.415-2.167-1.143-1.943-.14.08-.674 7.254-.316.37-.729.28-.607-.461-.322-.747.322-1.476.389-1.924.315-1.53.286-1.9.17-.632-.012-.042-.14.018-1.434 1.967-2.18 2.945-1.726 1.845-.414.164-.717-.37.067-.662.401-.589 2.388-3.036 1.44-1.882.93-1.086-.006-.158h-.055L4.132 18.56l-1.13.146-.487-.456.061-.746.231-.243 1.908-1.312-.006.006z"/>"#
);
/// Codex's mark.
pub const CODEX: &[u8] = brand_icon!(
    r#"<path d="M8.086.457a6.105 6.105 0 013.046-.415c1.333.153 2.521.72 3.564 1.7a.117.117 0 00.107.029c1.408-.346 2.762-.224 4.061.366l.063.03.154.076c1.357.703 2.33 1.77 2.918 3.198.278.679.418 1.388.421 2.126a5.655 5.655 0 01-.18 1.631.167.167 0 00.04.155 5.982 5.982 0 011.578 2.891c.385 1.901-.01 3.615-1.183 5.14l-.182.22a6.063 6.063 0 01-2.934 1.851.162.162 0 00-.108.102c-.255.736-.511 1.364-.987 1.992-1.199 1.582-2.962 2.462-4.948 2.451-1.583-.008-2.986-.587-4.21-1.736a.145.145 0 00-.14-.032c-.518.167-1.04.191-1.604.185a5.924 5.924 0 01-2.595-.622 6.058 6.058 0 01-2.146-1.781c-.203-.269-.404-.522-.551-.821a7.74 7.74 0 01-.495-1.283 6.11 6.11 0 01-.017-3.064.166.166 0 00.008-.074.115.115 0 00-.037-.064 5.958 5.958 0 01-1.38-2.202 5.196 5.196 0 01-.333-1.589 6.915 6.915 0 01.188-2.132c.45-1.484 1.309-2.648 2.577-3.493.282-.188.55-.334.802-.438.286-.12.573-.22.861-.304a.129.129 0 00.087-.087A6.016 6.016 0 015.635 2.31C6.315 1.464 7.132.846 8.086.457zm-.804 7.85a.848.848 0 00-1.473.842l1.694 2.965-1.688 2.848a.849.849 0 001.46.864l1.94-3.272a.849.849 0 00.007-.854l-1.94-3.393zm5.446 6.24a.849.849 0 000 1.695h4.848a.849.849 0 000-1.696h-4.848z"/>"#
);
/// OpenCode's mark.
pub const OPENCODE: &[u8] = brand_icon!(r#"<path d="M16 6H8v12h8V6zm4 16H4V2h16v20z"/>"#);

/// Gemini CLI's mark.
pub const GEMINI: &[u8] = brand_icon!(
    r#"<path d="M20.616 10.835a14.147 14.147 0 01-4.45-3.001 14.111 14.111 0 01-3.678-6.452.503.503 0 00-.975 0 14.134 14.134 0 01-3.679 6.452 14.155 14.155 0 01-4.45 3.001c-.65.28-1.318.505-2.002.678a.502.502 0 000 .975c.684.172 1.35.397 2.002.677a14.147 14.147 0 014.45 3.001 14.112 14.112 0 013.679 6.453.502.502 0 00.975 0c.172-.685.397-1.351.677-2.003a14.145 14.145 0 013.001-4.45 14.113 14.113 0 016.453-3.678.503.503 0 000-.975 13.245 13.245 0 01-2.003-.678z"/>"#
);
/// Qwen Code's mark.
pub const QWEN: &[u8] = brand_icon!(
    r#"<path d="M19.713 2.825h-5.907c0-.251-.066-.503-.196-.728L12.819.728A1.46 1.46 0 0 0 11.559 0h-1.58c-.52 0-1 .275-1.26.728l-2.42 4.19a1.45 1.45 0 0 0 0 1.453l.791 1.37c.26.448.74.727 1.26.727h11.36c.52 0 1-.275 1.26-.728l.79-1.37a1.45 1.45 0 0 0 0-1.451l-.79-1.37a1.46 1.46 0 0 0-1.26-.728zM.195 9.905l2.951 5.115a1.46 1.46 0 0 0-.531.531l-.791 1.37a1.45 1.45 0 0 0 0 1.452l.79 1.37c.26.448.74.727 1.26.727h4.84c.52 0 1-.275 1.26-.728l.79-1.37a1.45 1.45 0 0 0 0-1.451L5.086 7.083a1.46 1.46 0 0 0-1.26-.728h-1.58c-.52 0-1 .276-1.26.728l-.79 1.37a1.45 1.45 0 0 0 0 1.452m15.888 13.367 2.951-5.115c.217.125.469.196.728.196h1.582c.52 0 1-.275 1.26-.728l.79-1.37a1.45 1.45 0 0 0 0-1.451l-2.42-4.191a1.46 1.46 0 0 0-1.259-.728h-1.582c-.52 0-1 .276-1.259.728l-5.678 9.838a1.45 1.45 0 0 0 0 1.452l.79 1.37c.26.448.74.727 1.26.727h1.582c.52 0 1-.275 1.26-.728z"/>"#
);
/// GitHub Copilot's mark.
pub const COPILOT: &[u8] = brand_icon!(
    r#"<path d="M19.245 5.364c1.322 1.36 1.877 3.216 2.11 5.817.622 0 1.2.135 1.592.654l.73.964c.21.278.323.61.323.955v2.62c0 .339-.173.669-.453.868C20.239 19.602 16.157 21.5 12 21.5c-4.6 0-9.205-2.583-11.547-4.258-.28-.2-.452-.53-.453-.868v-2.62c0-.345.113-.679.321-.956l.73-.963c.392-.517.974-.654 1.593-.654l.029-.297c.25-2.446.81-4.213 2.082-5.52 2.461-2.54 5.71-2.851 7.146-2.864h.198c1.436.013 4.685.323 7.146 2.864zm-7.244 4.328c-.284 0-.613.016-.962.05-.123.447-.305.85-.57 1.108-1.05 1.023-2.316 1.18-2.994 1.18-.638 0-1.306-.13-1.851-.464-.516.165-1.012.403-1.044.996a65.882 65.882 0 00-.063 2.884l-.002.48c-.002.563-.005 1.126-.013 1.69.002.326.204.63.51.765 2.482 1.102 4.83 1.657 6.99 1.657 2.156 0 4.504-.555 6.985-1.657a.854.854 0 00.51-.766c.03-1.682.006-3.372-.076-5.053-.031-.596-.528-.83-1.046-.996-.546.333-1.212.464-1.85.464-.677 0-1.942-.157-2.993-1.18-.266-.258-.447-.661-.57-1.108-.32-.032-.64-.049-.96-.05zm-2.525 4.013c.539 0 .976.426.976.95v1.753c0 .525-.437.95-.976.95a.964.964 0 01-.976-.95v-1.752c0-.525.437-.951.976-.951zm5 0c.539 0 .976.426.976.95v1.753c0 .525-.437.95-.976.95a.964.964 0 01-.976-.95v-1.752c0-.525.437-.951.976-.951zM7.635 5.087c-1.05.102-1.935.438-2.385.906-.975 1.037-.765 3.668-.21 4.224.405.394 1.17.657 1.995.657h.09c.649-.013 1.785-.176 2.73-1.11.435-.41.705-1.433.675-2.47-.03-.834-.27-1.52-.63-1.813-.39-.336-1.275-.482-2.265-.394zm6.465.394c-.36.292-.6.98-.63 1.813-.03 1.037.24 2.06.675 2.47.968.957 2.136 1.104 2.776 1.11h.044c.825 0 1.59-.263 1.995-.657.555-.556.765-3.187-.21-4.224-.45-.468-1.335-.804-2.385-.906-.99-.088-1.875.058-2.265.394zM12 7.615c-.24 0-.525.015-.84.044.03.16.045.336.06.526l-.001.159a2.94 2.94 0 01-.014.25c.225-.022.425-.027.612-.028h.366c.187 0 .387.006.612.028-.015-.146-.015-.277-.015-.409.015-.19.03-.365.06-.526a9.29 9.29 0 00-.84-.044z"/>"#
);
/// Goose's mark.
pub const GOOSE: &[u8] = brand_icon!(
    r#"<path d="M21.595 23.61c1.167-.254 2.405-.944 2.405-.944l-2.167-1.784a12.124 12.124 0 01-2.695-3.131 12.127 12.127 0 00-3.97-4.049l-.794-.462a1.115 1.115 0 01-.488-.815.844.844 0 01.154-.575c.413-.582 2.548-3.115 2.94-3.44.503-.416 1.065-.762 1.586-1.159.074-.056.148-.112.221-.17.003-.002.007-.004.009-.007.167-.131.325-.272.45-.438.453-.524.563-.988.59-1.193-.061-.197-.244-.639-.753-1.148.319.02.705.272 1.056.569.235-.376.481-.773.727-1.171.165-.266-.08-.465-.086-.471h-.001V3.22c-.007-.007-.206-.25-.471-.086-.567.35-1.134.702-1.639 1.021 0 0-.597-.012-1.305.599a2.464 2.464 0 00-.438.45l-.007.009c-.058.072-.114.147-.17.221-.397.521-.743 1.083-1.16 1.587-.323.391-2.857 2.526-3.44 2.94a.842.842 0 01-.574.153 1.115 1.115 0 01-.815-.488l-.462-.794a12.123 12.123 0 00-4.049-3.97 12.133 12.133 0 01-3.13-2.695L1.332 0S.643 1.238.39 2.405c.352.428 1.27 1.49 2.34 2.302C1.58 4.167.73 3.75.06 3.4c-.103.765-.063 1.92.043 2.816.726.317 1.961.806 3.219 1.066-1.006.236-2.11.278-2.961.262.15.554.358 1.119.64 1.688.119.263.25.52.39.77.452.125 2.222.383 3.164.171l-2.51.897a27.776 27.776 0 002.544 2.726c2.031-1.092 2.494-1.241 4.018-2.238-2.467 2.008-3.108 2.828-3.8 3.67l-.483.678c-.25.351-.469.725-.65 1.117-.61 1.31-1.47 4.1-1.47 4.1-.154.486.202.842.674.674 0 0 2.79-.861 4.1-1.47.392-.182.766-.4 1.118-.65l.677-.483c.227-.187.453-.37.701-.586 0 0 1.705 2.02 3.458 3.349l.896-2.511c-.211.942.046 2.712.17 3.163.252.142.509.272.772.392.569.28 1.134.49 1.688.64-.016-.853.026-1.956.261-2.962.26 1.258.75 2.493 1.067 3.219.895.106 2.051.146 2.816.043a73.87 73.87 0 01-1.308-2.67c.811 1.07 1.874 1.988 2.302 2.34h-.001z"/>"#
);

/// The drawn mark of the agent `id` (`trunkr_core::agents`); the others show letters.
pub fn drawn_mark(id: &str) -> Option<&'static [u8]> {
    Some(match id {
        "claude" => CLAUDE,
        "codex" => CODEX,
        "opencode" => OPENCODE,
        "gemini" => GEMINI,
        "qwen-code" => QWEN,
        "copilot" => COPILOT,
        "goose" => GOOSE,
        _ => return None,
    })
}

/// The mark of the agent `id` (`trunkr_core::agents`), `size` px square and all in `colour`: its
/// own where one is drawn, else its letters in a rounded square, and the spark for an id the
/// catalog does not have. The one function every view shows an agent with.
pub fn agent_mark(id: &str, size: f32, colour: Rgba) -> AnyElement {
    if let Some(data) = drawn_mark(id) {
        return icon(data, size).text_color(hsla(colour)).into_any_element();
    }
    let Some(def) = trunkr_core::agents::find(id) else {
        return icon(AGENT, size).text_color(hsla(colour)).into_any_element();
    };
    div()
        .flex()
        .flex_none()
        .size(px(size))
        .items_center()
        .justify_center()
        .rounded(trunkr_ui::rpx(size * 0.25))
        .border_1()
        .border_color(hsla(colour))
        .text_size(px(size * 0.5))
        .line_height(px(size - 2.0))
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .text_color(hsla(colour))
        .whitespace_nowrap()
        .child(def.mark)
        .into_any_element()
}

/// The colour of the agent `id`'s mark, where that has one, as it reads on the raised ground of `t`
/// (a menu, a picker, a row): Claude Code's orange, Gemini's blue. A mark in black and white, and
/// the letters of an agent without one, take the text's.
pub fn agent_colour(id: &str, t: &ChromeTheme) -> Rgba {
    let own = match id {
        "claude" => Rgba::hex(0xd97757),
        "gemini" => Rgba::hex(0x7aa7f0),
        "qwen-code" => Rgba::hex(0x8f7bf0),
        _ => return t.text,
    };
    own.visible_on(t.bg_elev)
}

/// The mark of the agent `id` in its own colour, as a menu's row leads with it.
pub fn agent_lead(id: &'static str) -> impl Fn(&ChromeTheme) -> AnyElement + 'static {
    move |t| agent_mark(id, tokens::ICON, agent_colour(id, t))
}

/// The same for an entry of a select.
pub fn agent_entry(id: &'static str) -> SelectLead {
    Rc::new(move |cx| agent_lead(id)(trunkr_ui::chrome(cx)))
}

/// An icon for an entry of a select.
pub fn icon_entry(data: &'static [u8]) -> SelectLead {
    Rc::new(move |cx| {
        let colour = hsla(trunkr_ui::chrome(cx).text_dim);
        icon(data, tokens::ICON).text_color(colour).into_any_element()
    })
}

/// What the rows and headers show a pane as: one of the icons here, or its agent by its id.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PaneMark {
    Icon(&'static [u8]),
    Agent(&'static str),
}

impl PaneMark {
    pub fn draw(self, size: f32, colour: Rgba) -> AnyElement {
        match self {
            PaneMark::Icon(data) => icon(data, size).text_color(hsla(colour)).into_any_element(),
            PaneMark::Agent(id) => agent_mark(id, size, colour),
        }
    }

    /// [`Self::draw`] with an agent in its own colour, and an icon in `colour`.
    pub fn draw_own(self, size: f32, colour: Rgba, t: &ChromeTheme) -> AnyElement {
        match self {
            PaneMark::Icon(_) => self.draw(size, colour),
            PaneMark::Agent(id) => self.draw(size, agent_colour(id, t)),
        }
    }

    /// `item` with this before its label.
    pub fn lead(self, item: MenuItem) -> MenuItem {
        match self {
            PaneMark::Icon(data) => item.icon(data),
            PaneMark::Agent(id) => item.lead(agent_lead(id)),
        }
    }
}

/// Two stacked server units: a pane on another machine.
pub const SERVER: &[u8] = line_icon!(
    r#"<rect x="3" y="4" width="18" height="7" rx="2"/>"#,
    r#"<rect x="3" y="13" width="18" height="7" rx="2"/>"#,
    r#"<path d="M7 7.5h.01"/>"#,
    r#"<path d="M7 16.5h.01"/>"#
);
/// A window with its title bar: a pane torn off into its own window.
pub const WINDOW: &[u8] =
    line_icon!(r#"<rect x="3" y="4" width="18" height="16" rx="2"/>"#, r#"<path d="M3 9h18"/>"#);
/// Three dots: the pane menu.
pub const MORE: &[u8] = line_icon!(
    r#"<circle cx="5" cy="12" r="1"/>"#,
    r#"<circle cx="12" cy="12" r="1"/>"#,
    r#"<circle cx="19" cy="12" r="1"/>"#
);
/// A trunk with one branch joining it: a checkout.
pub const BRANCH: &[u8] = line_icon!(
    r#"<circle cx="6" cy="5" r="2"/>"#,
    r#"<circle cx="6" cy="19" r="2"/>"#,
    r#"<circle cx="17" cy="7" r="2"/>"#,
    r#"<path d="M6 7v10"/>"#,
    r#"<path d="M17 9v1a4 4 0 0 1-4 4H6"/>"#
);
/// A sheet with a folded corner: the Files tab, a file open as a document.
pub const FILE: &[u8] = line_icon!(
    r#"<path d="M6 3h8l5 5v12a1 1 0 0 1-1 1H6a1 1 0 0 1-1-1V4a1 1 0 0 1 1-1Z"/>"#,
    r#"<path d="M14 3v5h5"/>"#
);
/// A folder with its tab: Home's Open folder, a folder in a list.
pub const FOLDER: &[u8] = line_icon!(
    r#"<path d="M4 20h16a1 1 0 0 0 1-1V8a1 1 0 0 0-1-1h-8l-2-3H4a1 1 0 0 0-1 1v14a1 1 0 0 0 1 1Z"/>"#
);
/// The same with a plus: make one.
pub const FOLDER_NEW: &[u8] = line_icon!(
    r#"<path d="M4 20h16a1 1 0 0 0 1-1V8a1 1 0 0 0-1-1h-8l-2-3H4a1 1 0 0 0-1 1v14a1 1 0 0 0 1 1Z"/>"#,
    r#"<path d="M12 10.5v6M9 13.5h6"/>"#
);
/// A pencil: write in a note, give a file another path.
pub const PENCIL: &[u8] = line_icon!(
    r#"<path d="M4 20l1-4.5L16.5 4a2.1 2.1 0 0 1 3 3L8 18.5Z"/>"#,
    r#"<path d="m14.5 6 3 3"/>"#
);
/// A house: back to where a view started.
pub const HOME: &[u8] = line_icon!(
    r#"<path d="M4 11 12 4l8 7v8a1 1 0 0 1-1 1H5a1 1 0 0 1-1-1Z"/>"#,
    r#"<path d="M10 20v-6h4v6"/>"#
);
/// An eye: show what is hidden.
pub const EYE: &[u8] = line_icon!(
    r#"<path d="M2.5 12S6 5.5 12 5.5 21.5 12 21.5 12 18 18.5 12 18.5 2.5 12 2.5 12Z"/>"#,
    r#"<circle cx="12" cy="12" r="2.8"/>"#
);
/// A ribbon: a saved tab.
pub const SAVED: &[u8] = line_icon!(r#"<path d="M7 4h10v16l-5-4-5 4Z"/>"#);
/// An arrow turning off its way: a symbolic link.
pub const LINK: &[u8] =
    line_icon!(r#"<path d="m15 14 5-5-5-5"/>"#, r#"<path d="M4 20v-7a4 4 0 0 1 4-4h12"/>"#);
/// Out of the app: a page in the browser.
pub const OUTSIDE: &[u8] = line_icon!(r#"<path d="M7 17 17 7"/>"#, r#"<path d="M8 7h9v9"/>"#);
/// Runs, or waits for its turn.
pub const RUNS: &[u8] =
    line_icon!(r#"<circle cx="12" cy="12" r="8" stroke-dasharray="3.4 4.98"/>"#);
/// Called off.
pub const OFF: &[u8] =
    line_icon!(r#"<circle cx="12" cy="12" r="8"/>"#, r#"<path d="m6.5 6.5 11 11"/>"#);
/// A bell: the title bar's messages.
pub const BELL: &[u8] = line_icon!(
    r#"<path d="M6 9a6 6 0 0 1 12 0c0 6 2.5 7.5 2.5 7.5h-17S6 15 6 9Z"/>"#,
    r#"<path d="M10 20a2.2 2.2 0 0 0 4 0"/>"#
);
/// An arrow up and one down: the title bar's SFTP browser (#579).
pub const TRANSFER: &[u8] =
    line_icon!(r#"<path d="M7 20V4M3 8l4-4 4 4"/>"#, r#"<path d="M17 4v16M13 16l4 4 4-4"/>"#);
/// A speech bubble with two lines: the prompt library in a pane (#940).
pub const PROMPT: &[u8] =
    line_icon!(r#"<path d="M4 5h16v11H10l-6 4Z"/>"#, r#"<path d="M8 9h8M8 12h5"/>"#);
/// A magnifier: Ctrl+K's search (#986).
pub const SEARCH: &[u8] =
    line_icon!(r#"<circle cx="11" cy="11" r="7"/>"#, r#"<path d="m20 20-4.3-4.3"/>"#);
/// A large letter and a small one: whether that counts.
pub const CASE: &[u8] = line_icon!(
    r#"<path d="m2.500 18 4.750-12h.5l4.750 12"/>"#,
    r#"<path d="M4.200 14h6.600"/>"#,
    r#"<circle cx="18" cy="14.500" r="3.500"/>"#,
    r#"<path d="M21.500 11v7"/>"#
);
/// A plug: what connects agents to an app, an MCP server.
pub const PLUG: &[u8] = line_icon!(
    r#"<path d="M9 3v5M15 3v5M12 17.5V21"/>"#,
    r#"<path d="M6.5 8h11v4a5.5 5.5 0 0 1-11 0z"/>"#
);
/// A piece of a puzzle: a plugin.
pub const PIECE: &[u8] =
    line_icon!(r#"<path d="M4 8h4.5a2.2 2.2 0 1 1 4 0H17v4.5a2.2 2.2 0 1 1 0 4V21H4z"/>"#);
/// What's new: a bolt for an improvement, a wrench for a fix, a lock for security (a feature
/// takes the spark, `AGENT`).
pub const BOLT: &[u8] = line_icon!(r#"<path d="M13 2 4 14h8l-1 8 9-12h-8l1-8Z"/>"#);
pub const WRENCH: &[u8] = line_icon!(
    r#"<path d="M14.7 6.3a1 1 0 0 0 0 1.4l1.6 1.6a1 1 0 0 0 1.4 0l3.8-3.8a6 6 0 0 1-7.9 7.9l-6.9 6.9a2.1 2.1 0 0 1-3-3l6.9-6.9a6 6 0 0 1 7.9-7.9l-3.8 3.8Z"/>"#
);
pub const LOCK: &[u8] = line_icon!(
    r#"<rect x="4" y="11" width="16" height="10" rx="2"/>"#,
    r#"<path d="M8 11V7a4 4 0 0 1 8 0v4"/>"#
);
/// An open book: the Memory tab, a note open as a document.
pub const NOTE: &[u8] = line_icon!(
    r#"<path d="M12 6.5C9.5 5 6.5 4.7 4 5.5v12c2.5-.8 5.5-.5 8 1 2.5-1.5 5.5-1.8 8-1v-12c-2.5-.8-5.5-.5-8 1Z"/>"#,
    r#"<path d="M12 6.5v12"/>"#
);
/// A globe: a pane that shows a web page.
pub const GLOBE: &[u8] = line_icon!(
    r#"<circle cx="12" cy="12" r="9"/>"#,
    r#"<path d="M3 12h18"/>"#,
    r#"<path d="M12 3a14 14 0 0 1 0 18 14 14 0 0 1 0-18Z"/>"#
);
/// The browser pane's toolbar: back, forward, reload, and the preview's rotation (a phone on its
/// side with a turning arrow).
pub const BACK: &[u8] = line_icon!(r#"<path d="m12 19-7-7 7-7"/>"#, r#"<path d="M19 12H5"/>"#);
pub const FORWARD: &[u8] = line_icon!(r#"<path d="M5 12h14"/>"#, r#"<path d="m12 5 7 7-7 7"/>"#);
pub const RELOAD: &[u8] =
    line_icon!(r#"<path d="M20 12a8 8 0 1 1-2.34-5.66L20 8.5"/>"#, r#"<path d="M20 3.5v5h-5"/>"#);
/// A browser pane without its sound.
pub const SOUND_OFF: &[u8] =
    line_icon!(r#"<path d="M4 9h4l5-4v14l-5-4H4Z"/>"#, r#"<path d="m17 9 5 6m0-6-5 6"/>"#);
/// A circle in cross hairs: an element of the browser pane's page to pick.
pub const PICK: &[u8] = line_icon!(
    r#"<circle cx="12" cy="12" r="6.5"/>"#,
    r#"<path d="M12 2.5v6m0 7v6M2.5 12h6m7 0h6"/>"#
);
/// A screen with a phone before it: the browser pane's preview size.
pub const DEVICES: &[u8] = line_icon!(
    r#"<path d="M19 8V6a2 2 0 0 0-2-2H5a2 2 0 0 0-2 2v8a2 2 0 0 0 2 2h7"/>"#,
    r#"<path d="M8 20h4"/>"#,
    r#"<rect x="15" y="11" width="6" height="10" rx="1.5"/>"#
);
/// A window with a column at its left or right: the title bar's buttons for the sidebar and the
/// side panel (#437).
pub const PANEL_LEFT: &[u8] =
    line_icon!(r#"<rect x="3" y="3" width="18" height="18" rx="2"/>"#, r#"<path d="M9 3v18"/>"#);
pub const PANEL_RIGHT: &[u8] =
    line_icon!(r#"<rect x="3" y="3" width="18" height="18" rx="2"/>"#, r#"<path d="M15 3v18"/>"#);
/// A window with a top bar and a left column: a pane of a block this version does not know (#940).
pub const LAYOUT: &[u8] = line_icon!(
    r#"<rect x="3" y="3" width="18" height="18" rx="2"/>"#,
    r#"<path d="M3 9h18"/>"#,
    r#"<path d="M9 21V9"/>"#
);
/// Two panes side by side: a tab of several.
pub const SPLIT: &[u8] =
    line_icon!(r#"<rect x="3" y="4" width="18" height="16" rx="2"/>"#, r#"<path d="M12 4v16"/>"#);
/// Four corners pushing outwards.
pub const MAXIMIZE: &[u8] = line_icon!(
    r#"<path d="M4 9V5a1 1 0 0 1 1-1h4"/>"#,
    r#"<path d="M15 4h4a1 1 0 0 1 1 1v4"/>"#,
    r#"<path d="M20 15v4a1 1 0 0 1-1 1h-4"/>"#,
    r#"<path d="M9 20H5a1 1 0 0 1-1-1v-4"/>"#
);

macro_rules! nav_icon {
    ($($shape:literal),*) => {
        concat!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="black" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round">"#,
            $($shape,)*
            "</svg>"
        )
        .as_bytes()
    };
}

// The Settings categories (a 16px grid, a 1.5px round stroke).
/// A terminal window with a prompt: Settings' Terminal.
pub const NAV_TERMINAL: &[u8] = nav_icon!(
    r#"<rect x="1.5" y="2.5" width="13" height="11" rx="2"/>"#,
    r#"<path d="M4.5 6l2.5 2-2.5 2M8.5 10.5h3"/>"#
);
/// A speech bubble with two lines: an agent shown as a chat.
pub const CHAT: &[u8] = nav_icon!(
    r#"<path d="M3.5 2.5h9a2 2 0 0 1 2 2v5a2 2 0 0 1-2 2H8l-3.5 2.6v-2.6h-1a2 2 0 0 1-2-2v-5a2 2 0 0 1 2-2z"/>"#,
    r#"<path d="M5 5.8h6M5 8.3h3.5"/>"#
);
pub const NAV_APPEARANCE: &[u8] = nav_icon!(
    r#"<circle cx="8" cy="8" r="6"/>"#,
    r#"<path d="M8 2a6 6 0 0 1 0 12z" fill="black" stroke="none" opacity=".45"/>"#
);
/// Rays: Settings' Agents.
pub const NAV_AGENTS: &[u8] = nav_icon!(
    r#"<path d="M8 1.5v3M8 11.5v3M1.5 8h3M11.5 8h3M3.4 3.4l2.1 2.1M10.5 10.5l2.1 2.1M12.6 3.4l-2.1 2.1M5.5 10.5l-2.1 2.1"/>"#
);
pub const NAV_SSH: &[u8] = nav_icon!(
    r#"<rect x="1.5" y="9.5" width="13" height="4" rx="1.5"/>"#,
    r#"<path d="M3.5 9.5l1-5a1.5 1.5 0 0 1 1.5-1.2h4a1.5 1.5 0 0 1 1.5 1.2l1 5M4 11.5h.01M6.2 11.5h.01"/>"#
);
pub const NAV_ACCOUNT: &[u8] = nav_icon!(
    r#"<circle cx="8" cy="5.5" r="2.8"/>"#,
    r#"<path d="M2.8 13.5c.8-2.6 2.8-3.8 5.2-3.8s4.4 1.2 5.2 3.8"/>"#
);
/// A wrench: Settings' Agent tools (#472).
pub const NAV_TOOLS: &[u8] = nav_icon!(
    r#"<path d="M10.5 1.8a3.5 3.5 0 0 0-3.9 4.6L1.9 11.1a1.4 1.4 0 0 0 2 2l4.7-4.7a3.5 3.5 0 0 0 4.6-3.9l-2 2-1.9-.5-.5-1.9z"/>"#
);
/// Books on a shelf: the Library (#629).
pub const NAV_LIBRARY: &[u8] =
    nav_icon!(r#"<path d="M2.5 2.5v11M5.5 2.5v11M8.5 4.5v9M10.6 4.2l2.9 9.1M1.5 13.5h13"/>"#);
/// A keyboard: Settings' Keyboard.
pub const NAV_KEYS: &[u8] = nav_icon!(
    r#"<rect x="1.5" y="4" width="13" height="8" rx="1.5"/>"#,
    r#"<path d="M4 6.8h.01M6.7 6.8h.01M9.3 6.8h.01M12 6.8h.01M5 9.4h6"/>"#
);
/// Two opposed arrows: the port forwards.
pub const NAV_FORWARDS: &[u8] =
    nav_icon!(r#"<path d="M2 5.5h11M10.5 3 13 5.5 10.5 8M14 10.5H3M5.5 8 3 10.5 5.5 13"/>"#);
/// A dial with its hand: the plans.
pub const GAUGE: &[u8] =
    line_icon!(r#"<path d="M5.5 18a9 9 0 1 1 13 0"/>"#, r#"<path d="m12 13 4-4"/>"#);
/// A gear: Settings.
pub const GEAR: &[u8] = nav_icon!(
    r#"<circle cx="8" cy="8" r="2.1"/>"#,
    r#"<path d="M6.67 3.18L6.9 1.59L9.1 1.59L9.33 3.18L10.46 3.65L11.75 2.69L13.31 4.25L12.35 5.54L12.82 6.67L14.41 6.9L14.41 9.1L12.82 9.33L12.35 10.46L13.31 11.75L11.75 13.31L10.46 12.35L9.33 12.82L9.1 14.41L6.9 14.41L6.67 12.82L5.54 12.35L4.25 13.31L2.69 11.75L3.65 10.46L3.18 9.33L1.59 9.1L1.59 6.9L3.18 6.67L3.65 5.54L2.69 4.25L4.25 2.69L5.54 3.65z"/>"#
);
/// A question in a circle: Settings' Updates & help.
pub const NAV_HELP: &[u8] = nav_icon!(
    r#"<circle cx="8" cy="8" r="6"/>"#,
    r#"<path d="M6.3 6.2a1.8 1.8 0 0 1 3.5.6c0 1.2-1.8 1.5-1.8 2.7M8 11.5h.01"/>"#
);
pub const NAV_ADMIN: &[u8] = nav_icon!(
    r#"<path d="M8 1.5l5.5 2.2v3.6c0 3.1-2.2 5.6-5.5 7.2-3.3-1.6-5.5-4.1-5.5-7.2V3.7z"/>"#
);

/// A category's icon in a Settings-style nav: 15px, the row's colour at 75% (it follows the row's
/// hover through `group`), the text colour in full on the active row.
pub fn nav(data: &'static [u8], active: bool, group: SharedString, t: &ChromeTheme) -> Svg {
    let svg = icon(data, 15.0);
    if active {
        return svg.text_color(hsla(t.text));
    }
    let dim = |c: Rgba| hsla(c.with_alpha(c.a * 0.75));
    svg.text_color(dim(t.text_dim)).group_hover(group, |s| s.text_color(dim(t.text)))
}

macro_rules! caption_icon {
    ($($shape:literal),*) => {
        concat!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10" fill="none" stroke="black" stroke-width="1">"#,
            $($shape,)*
            "</svg>"
        )
        .as_bytes()
    };
}

/// The window buttons' glyphs, 10px like Windows' own, on half pixels so 1px lines stay sharp.
pub const MINIMIZE_WINDOW: &[u8] = caption_icon!(r#"<path d="M0 5.5h10"/>"#);
pub const MAXIMIZE_WINDOW: &[u8] = caption_icon!(r#"<rect x="0.5" y="0.5" width="9" height="9"/>"#);
pub const RESTORE_WINDOW: &[u8] = caption_icon!(
    r#"<rect x="0.5" y="2.5" width="7" height="7"/>"#,
    r#"<path d="M2.5 2.5v-2h7v7h-2"/>"#
);
pub const CLOSE_WINDOW: &[u8] = caption_icon!(r#"<path d="M0 0l10 10M10 0 0 10"/>"#);

/// An icon `size` px square.
pub fn icon(data: &'static [u8], size: f32) -> Svg {
    svg().data(data).flex_none().size(px(size))
}

/// One colour of the brand mark (`assets/brand/mark.svg`), in a square around it.
macro_rules! mark_layer {
    ($path:literal) => {
        concat!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="160 160 704 704"><path fill="black" d=""#,
            $path,
            r#""/></svg>"#
        )
        .as_bytes()
    };
}

/// The mark's parts, each with its colour: the arms, the fold's shadow and the stem.
const MARK: [(&[u8], u32); 3] = [
    (mark_layer!("M160 192L392 192L392 400L160 400ZM632 192L864 192L864 400L632 400Z"), 0xff5a36),
    (mark_layer!("M392 192L512 248L392 304Z"), 0xa8200c),
    (mark_layer!("M632 192L632 832L392 832L392 304Z"), 0xd92a12),
];

/// The brand mark as an icon of one colour: the sign of a message about the app itself, whose card
/// draws it as [`mark`].
pub const BRAND: &[u8] =
    mark_layer!("M160 192L864 192L864 400L632 400L632 832L392 832L392 400L160 400Z");
/// Its main colour.
pub const BRAND_COLOUR: Rgba = Rgba::hex(0xff5a36);

/// The brand mark, `size` px wide, in its own colours, the same in every theme. gpui paints an SVG
/// in one colour, so each part is a layer.
pub fn mark(size: f32) -> Div {
    div().flex_none().relative().size(px(size)).children(MARK.map(|(data, colour)| {
        svg().data(data).absolute().top_0().left_0().size_full().text_color(hsla(Rgba::hex(colour)))
    }))
}

const RING_SOLID: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 32 32"><circle cx="16" cy="16" r="15" fill="none" stroke="black" stroke-width="2"/></svg>"#;
const RING_FADE: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 32 32"><defs><linearGradient id="g" x1="0" y1="0" x2="1" y2="1"><stop offset="0" stop-color="black"/><stop offset="1" stop-color="black" stop-opacity="0"/></linearGradient></defs><circle cx="16" cy="16" r="15" fill="none" stroke="url(#g)" stroke-width="2"/></svg>"#;

/// The Premium ring around an avatar `size` px wide (#695): gold, from its light end at the top
/// left to its deep end. gpui paints an SVG in one colour, so the gradient is two layers: the ring in
/// the deep end, and over it the light one fading out. It is open in the middle, so it
/// sits on any surface, and it overhangs the avatar (3 px at 26) instead of taking room: the
/// avatar's box must be `relative`.
pub fn premium_ring(size: f32, t: &ChromeTheme) -> Div {
    let (light, deep) = t.premium_gold();
    let reach = size * 32.0 / 26.0;
    let out = px(-(reach - size) / 2.0);
    let layer = |data: &'static [u8]| svg().data(data).absolute().top_0().left_0().size_full();
    div()
        .absolute()
        .top(out)
        .left(out)
        .size(px(reach))
        .child(layer(RING_SOLID).text_color(hsla(deep)))
        .child(layer(RING_FADE).text_color(hsla(light)))
}

/// A sign-in provider's logo (#694), as its owner publishes it, never redrawn
/// (`resources/logos`): GitHub's mark from its Octicons, Apple's and Discord's as Simple Icons
/// carries them, Microsoft's from its branding guidelines. Google's is the "G" of its sign-in
/// assets: the outline as published, and inside it a picture of the colours as a browser draws
/// that file, a conic gradient that no SVG renderer here can draw.
#[derive(Clone, Copy)]
enum Logo {
    /// One colour, which follows the theme: dark on a light one, light on a dark one.
    Mono(&'static [u8]),
    /// The owner's colours, the same in every theme.
    Color(&'static LazyLock<Arc<Image>>),
}

macro_rules! color_logo {
    ($file:literal) => {
        LazyLock::new(|| {
            Arc::new(Image::from_bytes(ImageFormat::Svg, include_bytes!($file).to_vec()))
        })
    };
}

static GOOGLE: LazyLock<Arc<Image>> = color_logo!("../resources/logos/google.svg");
static MICROSOFT: LazyLock<Arc<Image>> = color_logo!("../resources/logos/microsoft.svg");

fn logo(provider: &str) -> Option<Logo> {
    Some(match provider {
        "google" => Logo::Color(&GOOGLE),
        "github" => Logo::Mono(include_bytes!("../resources/logos/github.svg")),
        "discord" => Logo::Mono(include_bytes!("../resources/logos/discord.svg")),
        "microsoft" => Logo::Color(&MICROSOFT),
        "apple" => Logo::Mono(include_bytes!("../resources/logos/apple.svg")),
        _ => return None,
    })
}

/// A logo's side in its button: Google's 18 px, which the colour logos' files are sized to.
pub const LOGO: f32 = 18.0;

/// The colour of a one-colour logo: white on a dark theme, black on a light one. Its owner's
/// rules allow no other, so it is not the theme's own (often tinted) text colour.
fn logo_ink(t: &ChromeTheme) -> Rgba {
    let lum = |c: Rgba| relative_luminance(Rgb { r: c.r, g: c.g, b: c.b });
    if lum(t.text) > lum(t.bg) { Rgba::hex(0xffffff) } else { Rgba::hex(0) }
}

/// The logo of a sign-in provider for its button's left edge (`Button::leading`); nothing for a
/// provider this build has no logo of.
pub fn provider_logo(provider: &str, t: &ChromeTheme) -> AnyElement {
    // A window test finds the logo as `provider-logo-<id>`: only where one is drawn.
    let name = || format!("provider-logo-{provider}");
    match logo(provider) {
        Some(Logo::Mono(data)) => {
            icon(data, LOGO).text_color(hsla(logo_ink(t))).debug_selector(name).into_any_element()
        }
        // shortcut: gpui draws an SVG image from a picture of twice its 18 px, so above 200%
        // scaling it is enlarged and soft; rasterise per scale factor if that shows.
        Some(Logo::Color(image)) => img(Arc::clone(LazyLock::force(image)))
            .flex_none()
            .size(px(LOGO))
            .debug_selector(name)
            .into_any_element(),
        None => div().into_any_element(),
    }
}

// Menus: what a row does.
/// Two sheets: copy, or a second one of it.
pub const COPY: &[u8] = line_icon!(
    r#"<rect x="9" y="9" width="11" height="11" rx="2"/>"#,
    r#"<path d="M5.5 15A1.5 1.5 0 0 1 4 13.5V6a2 2 0 0 1 2-2h7.5A1.5 1.5 0 0 1 15 5.5"/>"#
);
/// A clipboard: paste.
pub const PASTE: &[u8] = line_icon!(
    r#"<path d="M9 5H7a2 2 0 0 0-2 2v11a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2V7a2 2 0 0 0-2-2h-2"/>"#,
    r#"<rect x="9" y="3" width="6" height="4" rx="1"/>"#
);
/// Scissors.
pub const CUT: &[u8] = line_icon!(
    r#"<circle cx="6" cy="7" r="2.5"/><circle cx="6" cy="17" r="2.5"/>"#,
    r#"<path d="M8.2 8.4 20 17M8.2 15.6 20 7"/>"#
);
/// The mirror of [`DISCARD`]: do it again.
pub const REDO: &[u8] =
    line_icon!(r#"<path d="m15 14 5-5-5-5"/>"#, r#"<path d="M20 9H10a5.5 5.5 0 0 0 0 11h3"/>"#);
/// An arrow up to the top's line: the text goes up, out of sight.
pub const CLEAR: &[u8] = line_icon!(
    r#"<path d="M5 4.500h14"/>"#,
    r#"<path d="M12 20V9"/>"#,
    r#"<path d="m7.500 13.500 4.500-4.500 4.500 4.500"/>"#
);
/// A dashed frame round everything.
pub const SELECT_ALL: &[u8] = line_icon!(
    r#"<rect x="4" y="4" width="16" height="16" rx="2" stroke-dasharray="3.2 3.2"/>"#,
    r#"<path d="M9 9h6v6H9Z"/>"#
);
/// A picture with a hill and a sun.
pub const IMAGE: &[u8] = line_icon!(
    r#"<rect x="3" y="4" width="18" height="16" rx="2"/><circle cx="8.5" cy="9.5" r="1.4"/>"#,
    r#"<path d="m4 18 5.5-5 3.5 3 3-2.5 4.5 4"/>"#
);
/// Angle brackets: look into a page.
pub const CODE: &[u8] = line_icon!(r#"<path d="m8 7-5 5 5 5"/>"#, r#"<path d="m16 7 5 5-5 5"/>"#);
pub const ZOOM_IN: &[u8] = line_icon!(
    r#"<circle cx="11" cy="11" r="7"/><path d="m20 20-4.3-4.3"/>"#,
    r#"<path d="M11 8v6M8 11h6"/>"#
);
pub const ZOOM_OUT: &[u8] = line_icon!(
    r#"<circle cx="11" cy="11" r="7"/><path d="m20 20-4.3-4.3"/>"#,
    r#"<path d="M8 11h6"/>"#
);
/// A frame with an equals sign: as large as it is.
pub const ZOOM_NONE: &[u8] = line_icon!(
    r#"<circle cx="11" cy="11" r="7"/><path d="m20 20-4.3-4.3"/>"#,
    r#"<path d="M8.4 9.6h5.2M8.4 12.4h5.2"/>"#
);
pub const PAUSE: &[u8] = line_icon!(r#"<path d="M9 6v12M15 6v12"/>"#);
/// A bin: gone for good.
pub const TRASH: &[u8] = line_icon!(
    r#"<path d="M4.5 7h15M9.5 7V5a1 1 0 0 1 1-1h3a1 1 0 0 1 1 1v2"/>"#,
    r#"<path d="m6.8 7 .8 12a1 1 0 0 0 1 1h6.8a1 1 0 0 0 1-1l.8-12"/>"#
);
/// A person: an account.
pub const PERSON: &[u8] = line_icon!(
    r#"<circle cx="12" cy="8" r="4"/>"#,
    r#"<path d="M4.5 20c.8-4 3.9-6 7.5-6s6.7 2 7.5 6"/>"#
);
/// A person and a plus: a new account.
pub const PERSON_NEW: &[u8] = line_icon!(
    r#"<circle cx="10" cy="8" r="4"/>"#,
    r#"<path d="M3 20c.7-4 3.6-6 7-6 1.6 0 3 .4 4.2 1.2M18 14v6M15 17h6"/>"#
);
/// An arrow into a door, and one out of it.
pub const SIGN_IN: &[u8] = line_icon!(
    r#"<path d="M14 4h4a1 1 0 0 1 1 1v14a1 1 0 0 1-1 1h-4"/>"#,
    r#"<path d="M4 12h10M10.5 8.5 14 12l-3.5 3.5"/>"#
);
pub const SIGN_OUT: &[u8] = line_icon!(
    r#"<path d="M10 4H6a1 1 0 0 0-1 1v14a1 1 0 0 0 1 1h4"/>"#,
    r#"<path d="M10 12h10M16.5 8.5 20 12l-3.5 3.5"/>"#
);
/// A clock whose hand runs back: an earlier one.
pub const EARLIER: &[u8] = line_icon!(
    r#"<path d="M4 4v4.5h4.5"/><path d="M4.4 8.5A8.2 8.2 0 1 1 3.8 13"/>"#,
    r#"<path d="M12 8v4.5l3 1.8"/>"#
);
/// A sheet with a heading and a chart: a page an agent wrote.
pub const PAGES: &[u8] = line_icon!(
    r#"<rect x="4" y="3" width="16" height="18" rx="2"/>"#,
    r#"<path d="M8 7.5h8"/>"#,
    r#"<path d="M8 17v-2.5M12 17v-5M16 17v-3.5"/>"#
);
/// An arrow down to a line: brought here.
pub const FETCH: &[u8] =
    line_icon!(r#"<path d="M12 4v11M7 10.5l5 5 5-5"/>"#, r#"<path d="M5 20h14"/>"#);
/// A triangle: runs it.
pub const PLAY: &[u8] = line_icon!(r#"<path d="M7.5 5v14l11-7Z"/>"#);
/// A square: ends it.
pub const STOP: &[u8] = line_icon!(r#"<path d="M7 7h10v10H7Z"/>"#);
/// A socket's power sign: on or off.
pub const POWER: &[u8] =
    line_icon!(r#"<path d="M12 4v8"/>"#, r#"<path d="M7 7a7.5 7.5 0 1 0 10 0"/>"#);
/// A speaker with a wave.
pub const SOUND: &[u8] = line_icon!(
    r#"<path d="M4 9h4l5-4v14l-5-4H4Z"/>"#,
    r#"<path d="M16.5 9.2a4 4 0 0 1 0 5.6M19 6.7a7.5 7.5 0 0 1 0 10.6"/>"#
);
/// A crescent: a nap.
pub const MOON: &[u8] = line_icon!(r#"<path d="M19.5 14.5A8 8 0 0 1 9.5 4.5a8 8 0 1 0 10 10Z"/>"#);
/// A sun: the day.
pub const SUN: &[u8] = line_icon!(
    r#"<circle cx="12" cy="12" r="4"/>"#,
    r#"<path d="M12 2.5v2.5M12 19v2.5M2.5 12H5M19 12h2.5M5.3 5.3 7 7M17 17l1.7 1.7M5.3 18.7 7 17M17 7l1.7-1.7"/>"#
);
/// An eye struck out: hide it.
pub const HIDE: &[u8] = line_icon!(
    r#"<path d="M2.5 12S6 5.5 12 5.5 21.5 12 21.5 12 18 18.5 12 18.5 2.5 12 2.5 12Z"/>"#,
    r#"<path d="m4.5 19.5 15-15"/>"#
);
/// What an agent thinks with: its model.
pub const MODEL: &[u8] = line_icon!(
    r#"<circle cx="12" cy="12" r="4"/>"#,
    r#"<path d="M12 3v2.5M12 18.5V21M3 12h2.5M18.5 12H21"/>"#
);
/// Tiles beside and under each other.
pub const OVERVIEW: &[u8] = line_icon!(
    r#"<rect x="3.5" y="4.5" width="7.5" height="6" rx="1.4"/>"#,
    r#"<rect x="13" y="4.5" width="7.5" height="6" rx="1.4"/>"#,
    r#"<rect x="3.5" y="13.5" width="7.5" height="6" rx="1.4"/>"#,
    r#"<rect x="13" y="13.5" width="7.5" height="6" rx="1.4"/>"#
);
/// Panes as wide as each other.
pub const EVEN: &[u8] = line_icon!(
    r#"<rect x="3" y="4" width="18" height="16" rx="2"/>"#,
    r#"<path d="M9 4v16M15 4v16"/>"#
);
/// Two arrows round: turned the other way.
pub const TURN: &[u8] = line_icon!(
    r#"<path d="M19.5 10a8 8 0 0 0-14.3-2.5L4 9M4 4.5V9h4.5"/>"#,
    r#"<path d="M4.5 14a8 8 0 0 0 14.3 2.5L20 15M20 19.5V15h-4.5"/>"#
);
/// Two halves with a line between them that goes left and right.
pub const COMPARE: &[u8] = line_icon!(
    r#"<path d="M12 3.5v17"/>"#,
    r#"<path d="M8 8.500 4.500 12 8 15.500"/>"#,
    r#"<path d="M16 8.500 19.500 12 16 15.500"/>"#
);
/// An arrow round to where it was.
pub const UNDO: &[u8] = line_icon!(
    r#"<path d="M9 5 4.500 9.500 9 14"/>"#,
    r#"<path d="M5 9.500h9a5 5 0 0 1 0 10h-3"/>"#
);
/// An arrow back into its frame.
pub const BRING_BACK: &[u8] = line_icon!(
    r#"<path d="M20 4l-9 9M11 6.5V13h6.5"/>"#,
    r#"<path d="M20 14v4a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2h4"/>"#
);
/// A broom, for what is tidied up.
pub const BROOM: &[u8] = line_icon!(
    r#"<path d="M20 4l-6.5 6.5"/>"#,
    r#"<path d="m10.5 7.5 6 6-3 6.5H8.5L4 15.5v-5Z"/>"#,
    r#"<path d="m8.5 20 2-4M4 15.5l4-2"/>"#
);
/// Two that run into each other.
pub const CLASH: &[u8] = line_icon!(
    r#"<path d="M3 12h6M6 8.500 9.500 12 6 15.500"/>"#,
    r#"<path d="M21 12h-6M18 8.500 14.500 12l3.500 3.500"/>"#,
    r#"<path d="M12 5v14"/>"#
);
/// A tab with others behind it.
pub const TABS: &[u8] =
    line_icon!(r#"<rect x="3" y="8" width="18" height="12" rx="2"/>"#, r#"<path d="M6 4.5h12"/>"#);
/// A bug: something is wrong with the app.
pub const BUG: &[u8] = line_icon!(
    r#"<rect x="7.5" y="8" width="9" height="12" rx="4.5"/><path d="M9.5 8a2.5 2.5 0 0 1 5 0"/>"#,
    r#"<path d="M7.5 12H4M20 12h-3.5M7.5 16.5 4.5 18.5M16.5 16.5l3 2M7.5 9.5 5 7.5M16.5 9.5 19 7.5"/>"#
);

/// A picture of a split, for a menu's row of them: thinner lines than an icon's, as it is larger.
macro_rules! split_art {
    ($($shape:literal),*) => {
        concat!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="black" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round">"#,
            $($shape,)*
            "</svg>"
        )
        .as_bytes()
    };
}
/// The pane in two, the new half filled: right of it, and under it.
pub const ART_RIGHT: &[u8] = split_art!(
    r#"<rect x="3" y="4" width="18" height="16" rx="2.5"/><path d="M12 4v16"/>"#,
    r#"<path d="M14 6h3.7a1.3 1.3 0 0 1 1.3 1.3v9.4a1.3 1.3 0 0 1-1.3 1.3H14Z" fill="black" fill-opacity="0.45" stroke="none"/>"#
);
pub const ART_DOWN: &[u8] = split_art!(
    r#"<rect x="3" y="4" width="18" height="16" rx="2.5"/><path d="M3 12h18"/>"#,
    r#"<path d="M5 14h14v2.7a1.3 1.3 0 0 1-1.3 1.3H6.3A1.3 1.3 0 0 1 5 16.7Z" fill="black" fill-opacity="0.45" stroke="none"/>"#
);
/// A globe, as thin.
pub const ART_BROWSER: &[u8] = split_art!(
    r#"<circle cx="12" cy="12" r="8.5"/><path d="M3.5 12h17"/>"#,
    r#"<path d="M12 3.5a13.5 13.5 0 0 1 0 17 13.5 13.5 0 0 1 0-17Z"/>"#
);
/// A window in front of another.
pub const ART_WINDOW: &[u8] = split_art!(
    r#"<rect x="3" y="8.5" width="12.5" height="11" rx="2"/>"#,
    r#"<path d="M8.5 8.5V6.5a2 2 0 0 1 2-2H19a2 2 0 0 1 2 2V13a2 2 0 0 1-2 2h-3.5"/>"#
);

/// Whether the window asked gpui's image store for this provider's logo: a picture in its own
/// colours, not a one-colour mask. That it decodes is `every_provider_has_a_logo_that_draws`.
#[cfg(test)]
pub fn drawn_in_its_colours(provider: &str, cx: &gpui::App) -> bool {
    let Some(Logo::Color(image)) = logo(provider) else { return false };
    gpui::ImageSource::from(Arc::clone(LazyLock::force(image))).is_asset_cached(cx)
}

// Git with one button that always does the next step.

/// A branch that goes back into the main one: a pull request.
pub const GIT_PULL: &[u8] = line_icon!(
    r#"<circle cx="6" cy="6" r="2.5"/>"#,
    r#"<circle cx="6" cy="18" r="2.5"/>"#,
    r#"<circle cx="18" cy="18" r="2.5"/>"#,
    r#"<path d="M6 8.5v7M18 15.5V9a3 3 0 0 0-3-3h-3"/>"#,
    r#"<path d="m14.5 3.5-2.5 2.5 2.5 2.5"/>"#
);
/// A branch that ends in another one: it is merged.
pub const GIT_MERGED: &[u8] = line_icon!(
    r#"<circle cx="6" cy="6" r="2.5"/>"#,
    r#"<circle cx="6" cy="18" r="2.5"/>"#,
    r#"<circle cx="18" cy="13" r="2.5"/>"#,
    r#"<path d="M6 8.5v7M6 8.5c.4 3 3 4.500 9.500 4.500"/>"#
);
/// Three quarters of a ring, to be turned.
pub use trunkr_ui::motion::SPINNER as RING;
/// A box with a lid: changes put aside.
pub const GIT_ASIDE: &[u8] = line_icon!(
    r#"<rect x="4" y="9" width="16" height="11" rx="2"/>"#,
    r#"<path d="M8 9V6a1 1 0 0 1 1-1h6a1 1 0 0 1 1 1v3"/>"#
);
/// More above less: what changed.
pub const GIT_DIFF: &[u8] =
    line_icon!(r#"<path d="M12 4v9M7.5 8.5h9"/>"#, r#"<path d="M7.5 19h9"/>"#);
/// A sheet with a dot at its corner: not read yet.
pub const UNREAD: &[u8] = line_icon!(
    r#"<circle cx="18" cy="6" r="2.6"/>"#,
    r#"<path d="M12 5H6a2 2 0 0 0-2 2v10a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2v-5"/>"#
);
/// A clock: what happened before.
pub const GIT_HISTORY: &[u8] =
    line_icon!(r#"<circle cx="12" cy="12" r="8.5"/>"#, r#"<path d="M12 7.5V12l3 2"/>"#);

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::SvgRenderer;
    use trunkr_account::oauth::PROVIDERS;
    use trunkr_core::contrast::contrast_ratio;
    use trunkr_core::palette::ThemeId;

    /// The logo as gpui draws it: each pixel's colour and alpha.
    fn pixels(logo: Logo) -> Vec<(Rgba, u8)> {
        let data = match logo {
            Logo::Mono(data) => data,
            Logo::Color(image) => image.bytes(),
        };
        let drawn = SvgRenderer::new(Arc::new(()))
            .render_single_frame(data, 1.0)
            .expect("the logo is an SVG gpui can draw");
        let bgra = drawn.as_bytes(0).expect("a picture has one frame");
        let (bgra, _) = bgra.as_chunks::<4>();
        bgra.iter().map(|p| (Rgba { r: p[2], g: p[1], b: p[0], a: 1.0 }, p[3])).collect()
    }

    fn solid(logo: Logo) -> Vec<Rgba> {
        pixels(logo).into_iter().filter(|(_, alpha)| *alpha == 255).map(|(c, _)| c).collect()
    }

    /// The mark's parts are the brand's own drawing.
    #[test]
    fn the_mark_is_the_brands() {
        let brand = include_str!("../../../assets/brand/mark.svg");
        for (data, _) in MARK {
            let layer = std::str::from_utf8(data).unwrap();
            let path = &layer[layer.find("<path").unwrap()..];
            let path = path.split("d=\"").nth(1).unwrap().split('"').next().unwrap();
            assert!(brand.contains(&format!("d=\"{path}\"")), "{path}");
        }
    }

    /// #755: each drawn mark is an agent's of the catalog, its own, and draws; the ids the status
    /// reports are the catalog's too, so a report finds its mark.
    #[test]
    fn each_drawn_mark_is_an_agents_and_draws() {
        use trunkr_pulse::Agent;
        let ids: Vec<_> = trunkr_core::agents::AGENTS.iter().map(|def| def.id).collect();
        let drawn: Vec<_> = ids.iter().filter_map(|id| Some((*id, drawn_mark(id)?))).collect();
        assert_eq!(drawn.len(), 7, "a mark whose id is no agent's");
        for (i, (id, mark)) in drawn.iter().enumerate() {
            assert!(drawn[..i].iter().all(|(_, other)| other != mark), "{id} shares a mark");
            let pixels = solid(Logo::Mono(mark)).len();
            assert!(pixels >= 20, "{id}: {pixels} pixels drawn");
        }
        for agent in [Agent::Claude, Agent::Codex, Agent::OpenCode] {
            assert!(drawn_mark(agent.name()).is_some(), "{agent:?}");
            assert!(ids.contains(&agent.name()), "{agent:?}");
        }
        // The even-odd rule keeps OpenCode's square hollow.
        let drawn = pixels(Logo::Mono(OPENCODE));
        let side = (drawn.len() as f64).sqrt() as usize;
        assert_eq!(drawn[side / 2 * side + side / 2].1, 0, "OpenCode's mark is filled in");
    }

    /// #694: no provider's button is without its logo, and each file draws: a path cut short or
    /// a picture inside it that gpui cannot read would leave the box (nearly) empty.
    #[test]
    fn every_provider_has_a_logo_that_draws() {
        for (id, name) in PROVIDERS {
            let logo = logo(id).unwrap_or_else(|| panic!("{name} has no logo"));
            let (all, drawn) = (pixels(logo).len(), solid(logo));
            assert!(drawn.len() * 4 > all, "{name}: {} of {all} pixels are drawn", drawn.len());
            // Google's and Microsoft's keep their colours, the others are one colour.
            let colored = matches!(logo, Logo::Color(_));
            assert_eq!(colored, matches!(id, "google" | "microsoft"), "{name}");
            if colored {
                let has = |hue: fn(Rgba) -> bool| drawn.iter().any(|c| hue(*c));
                assert!(has(|c| c.r > 200 && c.g < 110 && c.b < 110), "{name} has no red");
                assert!(has(|c| c.b > 200 && c.r < 110), "{name} has no blue");
            }
        }
    }

    /// #694: on its button's fill, in every dark theme, a one-colour logo (white there, black on
    /// a light theme) and every solid pixel of a coloured one keep 3:1 (WCAG's least for a
    /// graphic).
    #[test]
    fn every_logo_shows_in_a_dark_theme() {
        assert_eq!(logo_ink(ThemeId::Tokyo.chrome()), Rgba::hex(0xffffff));
        assert_eq!(logo_ink(ThemeId::SolarizedLight.chrome()), Rgba::hex(0));
        let lum = |c: Rgba| relative_luminance(Rgb { r: c.r, g: c.g, b: c.b });
        let dark: Vec<ThemeId> = ThemeId::ALL
            .into_iter()
            .filter(|id| lum(id.chrome().text) > lum(id.chrome().bg))
            .collect();
        assert!(dark.contains(&ThemeId::Graphite) && !dark.contains(&ThemeId::Light));
        for (id, name) in PROVIDERS {
            let logo = logo(id).expect("every provider has a logo");
            let own = solid(logo);
            for theme in &dark {
                let t = theme.chrome();
                let colors = match logo {
                    Logo::Mono(_) => vec![logo_ink(t)],
                    Logo::Color(_) => own.clone(),
                };
                let fill = lum(t.logo_ground());
                let worst = colors
                    .iter()
                    .map(|c| contrast_ratio(lum(*c), fill))
                    .fold(f64::INFINITY, f64::min);
                assert!(worst >= 3.0, "{name} on {theme:?}: {worst:.2}:1");
            }
        }
    }
}
