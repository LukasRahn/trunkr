//! Electron's line icons (`src/renderer/icons.ts`: a 24px grid, a 2px round stroke), the window
//! buttons, the brand mark and the sign-in providers' logos, as SVG. gpui paints an SVG as a mask
//! in the element's own `text_color`, so every icon needs one set on it.

use std::sync::{Arc, LazyLock};

use gpui::{
    AnyElement, BoxShadow, Div, Image, ImageFormat, SharedString, Svg, div, img, point, prelude::*,
    px, svg,
};
use manifold_core::chrome::{ChromeTheme, Rgba};
use manifold_core::contrast::relative_luminance;
use manifold_core::palette::Rgb;
use manifold_ui::hsla;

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

/// Points down; a folded row turns it.
pub const CHEVRON: &[u8] = line_icon!(r#"<path d="m6 9 6 6 6-6"/>"#);
pub const CLOSE: &[u8] = line_icon!(r#"<path d="M18 6 6 18"/>"#, r#"<path d="m6 6 12 12"/>"#);
pub const PLUS: &[u8] = line_icon!(r#"<path d="M12 5v14"/>"#, r#"<path d="M5 12h14"/>"#);
/// A prompt: what a plain shell pane runs.
pub const SHELL: &[u8] = line_icon!(r#"<path d="m5 7 5 5-5 5"/>"#, r#"<path d="M12 17h7"/>"#);
/// A four-pointed spark with hollow sides: a pane an agent works in.
pub const AGENT: &[u8] =
    line_icon!(r#"<path d="M12 3Q13 11 21 12Q13 13 12 21Q11 13 3 12Q11 11 12 3Z"/>"#);
/// The agents' own marks (#755), from LobeHub's icons (MIT, github.com/lobehub/lobe-icons); the
/// marks are their vendors'. Filled, where the line icons are stroked.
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

/// The icon of a pane an agent works in, by what its status says it is (#755): the agent's own
/// mark, the generic one for a program reporting through OSC 7501 (#759); `None` for a pane no
/// agent reported in, or whose shell ended.
pub fn agent_icon(info: Option<&manifold_pulse::PulseInfo>) -> Option<&'static [u8]> {
    use manifold_pulse::Agent;
    let info = info.filter(|i| manifold_pulse::display::is_agent(Some(i)))?;
    Some(match info.agent {
        Agent::Claude => CLAUDE,
        Agent::Codex => CODEX,
        Agent::OpenCode => OPENCODE,
        Agent::Program => AGENT,
    })
}

/// The mark of the agent an agent pane runs (#990), by its id in `manifold_acp::agents`; the
/// spark before one is chosen, and for the demo.
pub fn acp_icon(agent: Option<&str>) -> &'static [u8] {
    match agent {
        Some("claude") => CLAUDE,
        Some("codex") => CODEX,
        Some("opencode") => OPENCODE,
        Some("gemini") => GEMINI,
        Some("qwen") => QWEN,
        Some("copilot") => COPILOT,
        Some("goose") => GOOSE,
        _ => AGENT,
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
/// Six dots: a grip, to drag a head by (Arrange, #940).
pub const GRIP: &[u8] = line_icon!(
    r#"<circle cx="9" cy="6" r="1"/>"#,
    r#"<circle cx="15" cy="6" r="1"/>"#,
    r#"<circle cx="9" cy="12" r="1"/>"#,
    r#"<circle cx="15" cy="12" r="1"/>"#,
    r#"<circle cx="9" cy="18" r="1"/>"#,
    r#"<circle cx="15" cy="18" r="1"/>"#
);
/// Three dots: the pane menu.
pub const MORE: &[u8] = line_icon!(
    r#"<circle cx="5" cy="12" r="1"/>"#,
    r#"<circle cx="12" cy="12" r="1"/>"#,
    r#"<circle cx="19" cy="12" r="1"/>"#
);
/// A trunk with one branch joining it: git.
pub const BRANCH: &[u8] = line_icon!(
    r#"<circle cx="6" cy="5" r="2"/>"#,
    r#"<circle cx="6" cy="19" r="2"/>"#,
    r#"<circle cx="17" cy="7" r="2"/>"#,
    r#"<path d="M6 7v10"/>"#,
    r#"<path d="M17 9v1a4 4 0 0 1-4 4H6"/>"#
);
/// A short list: lines waiting their turn (the queue tag).
pub const QUEUE: &[u8] = line_icon!(
    r#"<path d="M9 6h11"/>"#,
    r#"<path d="M9 12h11"/>"#,
    r#"<path d="M9 18h11"/>"#,
    r#"<path d="M4 6h.01"/>"#,
    r#"<path d="M4 12h.01"/>"#,
    r#"<path d="M4 18h.01"/>"#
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
/// An arrow turning off its way: a symbolic link.
pub const LINK: &[u8] =
    line_icon!(r#"<path d="m15 14 5-5-5-5"/>"#, r#"<path d="M4 20v-7a4 4 0 0 1 4-4h12"/>"#);
/// A desk with someone at it: the title bar's Office (#579).
pub const OFFICE: &[u8] = line_icon!(
    r#"<rect x="3" y="12" width="18" height="3" rx="1"/>"#,
    r#"<path d="M6 15v5M18 15v5"/>"#,
    r#"<circle cx="12" cy="6.5" r="2.5"/>"#
);
/// A pulse line: the title bar's Activity (#624).
pub const ACTIVITY: &[u8] = line_icon!(r#"<path d="M22 12h-4l-3 9L9 3l-3 9H2"/>"#);
/// An arrow up and one down: the title bar's SFTP browser (#579).
pub const TRANSFER: &[u8] =
    line_icon!(r#"<path d="M7 20V4M3 8l4-4 4 4"/>"#, r#"<path d="M17 4v16M13 16l4 4 4-4"/>"#);
/// A speech bubble with two lines: the prompt library where a layout places it (#940).
pub const PROMPT: &[u8] =
    line_icon!(r#"<path d="M4 5h16v11H10l-6 4Z"/>"#, r#"<path d="M8 9h8M8 12h5"/>"#);
/// Two ticked lines: the title bar's Smoke tests (#579).
pub const CHECKLIST: &[u8] =
    line_icon!(r#"<path d="m4 7 2 2 4-4M4 16l2 2 4-4"/>"#, r#"<path d="M13 7h7M13 16h7"/>"#);
/// A magnifier: Ctrl+K's search (#986).
pub const SEARCH: &[u8] =
    line_icon!(r#"<circle cx="11" cy="11" r="7"/>"#, r#"<path d="m20 20-4.3-4.3"/>"#);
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
/// The browser pane's start page, the copy of its address, and a feed's sound, on and off.
pub const HOME: &[u8] = line_icon!(r#"<path d="M4 11 12 4l8 7v9h-5v-6H9v6H4Z"/>"#);
pub const COPY: &[u8] = line_icon!(
    r#"<rect x="9" y="9" width="11" height="11" rx="2"/>"#,
    r#"<path d="M5 15V6a2 2 0 0 1 2-2h9"/>"#
);
pub const SOUND_ON: &[u8] =
    line_icon!(r#"<path d="M4 9h4l5-4v14l-5-4H4Z"/>"#, r#"<path d="M17 9a4 4 0 0 1 0 6"/>"#);
pub const SOUND_OFF: &[u8] =
    line_icon!(r#"<path d="M4 9h4l5-4v14l-5-4H4Z"/>"#, r#"<path d="m17 9 5 6m0-6-5 6"/>"#);
pub const ROTATE: &[u8] = line_icon!(
    r#"<rect x="3" y="9" width="14" height="10" rx="2"/>"#,
    r#"<path d="M13 3a6 6 0 0 1 6 6v1"/>"#,
    r#"<path d="m17 8 2 2 2-2"/>"#
);
/// A window with a column at its left or right: the title bar's buttons for the sidebar and the
/// side panel (#437).
pub const PANEL_LEFT: &[u8] =
    line_icon!(r#"<rect x="3" y="3" width="18" height="18" rx="2"/>"#, r#"<path d="M9 3v18"/>"#);
pub const PANEL_RIGHT: &[u8] =
    line_icon!(r#"<rect x="3" y="3" width="18" height="18" rx="2"/>"#, r#"<path d="M15 3v18"/>"#);
/// A window with a top bar and a left column: the title bar's layouts menu (#940).
pub const LAYOUT: &[u8] = line_icon!(
    r#"<rect x="3" y="3" width="18" height="18" rx="2"/>"#,
    r#"<path d="M3 9h18"/>"#,
    r#"<path d="M9 21V9"/>"#
);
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

// The Settings categories (`index.html`'s `.settings-nav-item`: a 16px grid, a 1.5px round
// stroke).
/// A terminal window with a prompt: Settings' Terminal.
pub const NAV_TERMINAL: &[u8] = nav_icon!(
    r#"<rect x="1.5" y="2.5" width="13" height="11" rx="2"/>"#,
    r#"<path d="M4.5 6l2.5 2-2.5 2M8.5 10.5h3"/>"#
);
pub const NAV_APPEARANCE: &[u8] = nav_icon!(
    r#"<circle cx="8" cy="8" r="6"/>"#,
    r#"<path d="M8 2a6 6 0 0 1 0 12z" fill="black" stroke="none" opacity=".45"/>"#
);
pub const NAV_CLAUDE: &[u8] = nav_icon!(
    r#"<path d="M8 1.5v3M8 11.5v3M1.5 8h3M11.5 8h3M3.4 3.4l2.1 2.1M10.5 10.5l2.1 2.1M12.6 3.4l-2.1 2.1M5.5 10.5l-2.1 2.1"/>"#
);
pub const NAV_SSH: &[u8] = nav_icon!(
    r#"<rect x="1.5" y="9.5" width="13" height="4" rx="1.5"/>"#,
    r#"<path d="M3.5 9.5l1-5a1.5 1.5 0 0 1 1.5-1.2h4a1.5 1.5 0 0 1 1.5 1.2l1 5M4 11.5h.01M6.2 11.5h.01"/>"#
);
pub const NAV_DISCORD: &[u8] = nav_icon!(
    r#"<rect x="1.5" y="4.5" width="13" height="7.5" rx="3.5"/>"#,
    r#"<path d="M4.75 7v2.5M3.5 8.25H6M10.5 7.6h.01M12 9.1h.01"/>"#
);
pub const NAV_ACCOUNT: &[u8] = nav_icon!(
    r#"<circle cx="8" cy="5.5" r="2.8"/>"#,
    r#"<path d="M2.8 13.5c.8-2.6 2.8-3.8 5.2-3.8s4.4 1.2 5.2 3.8"/>"#
);
/// A wrench: Settings' Agent tools (#472).
pub const NAV_TOOLS: &[u8] = nav_icon!(
    r#"<path d="M10.5 1.8a3.5 3.5 0 0 0-3.9 4.6L1.9 11.1a1.4 1.4 0 0 0 2 2l4.7-4.7a3.5 3.5 0 0 0 4.6-3.9l-2 2-1.9-.5-.5-1.9z"/>"#
);
/// Books on a shelf: Settings' MCP library (#629).
pub const NAV_LIBRARY: &[u8] =
    nav_icon!(r#"<path d="M2.5 2.5v11M5.5 2.5v11M8.5 4.5v9M10.6 4.2l2.9 9.1M1.5 13.5h13"/>"#);
/// Three blocks and a plus: Settings' Mods (#941).
pub const NAV_MODS: &[u8] = nav_icon!(
    r#"<rect x="2" y="2" width="5" height="5" rx="1"/>"#,
    r#"<rect x="9" y="2" width="5" height="5" rx="1"/>"#,
    r#"<rect x="2" y="9" width="5" height="5" rx="1"/>"#,
    r#"<path d="M11.5 9v5M9 11.5h5"/>"#
);
/// A keyboard: Settings' Keyboard.
pub const NAV_KEYS: &[u8] = nav_icon!(
    r#"<rect x="1.5" y="4" width="13" height="8" rx="1.5"/>"#,
    r#"<path d="M4 6.8h.01M6.7 6.8h.01M9.3 6.8h.01M12 6.8h.01M5 9.4h6"/>"#
);
/// A pulse line: Settings' Agent status.
pub const NAV_PULSE: &[u8] = nav_icon!(r#"<path d="M1.5 8h3l1.5-4 3 8 1.5-4h4"/>"#);
/// Two opposed arrows: Settings' Port forwards.
pub const NAV_FORWARDS: &[u8] =
    nav_icon!(r#"<path d="M2 5.5h11M10.5 3 13 5.5 10.5 8M14 10.5H3M5.5 8 3 10.5 5.5 13"/>"#);
/// Two arcs that chase each other: Settings' Sync.
pub const NAV_SYNC: &[u8] = nav_icon!(
    r#"<path d="M13.5 7a5.5 5.5 0 0 0-10.2-2.2M2.5 9a5.5 5.5 0 0 0 10.2 2.2"/>"#,
    r#"<path d="M3 2v3h3M13 14v-3h-3"/>"#
);
/// A question in a circle: Settings' Updates & help.
pub const NAV_HELP: &[u8] = nav_icon!(
    r#"<circle cx="8" cy="8" r="6"/>"#,
    r#"<path d="M6.3 6.2a1.8 1.8 0 0 1 3.5.6c0 1.2-1.8 1.5-1.8 2.7M8 11.5h.01"/>"#
);
pub const NAV_ADMIN: &[u8] = nav_icon!(
    r#"<path d="M8 1.5l5.5 2.2v3.6c0 3.1-2.2 5.6-5.5 7.2-3.3-1.6-5.5-4.1-5.5-7.2V3.7z"/>"#
);

/// A category's icon in a Settings-style nav (`.settings-nav-item svg`): 15px, the row's colour
/// at 75% (it follows the row's hover through `group`), the accent in full on the active row.
pub fn nav(data: &'static [u8], active: bool, group: SharedString, t: &ChromeTheme) -> Svg {
    let svg = icon(data, 15.0);
    if active {
        return svg.text_color(hsla(t.accent));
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

/// The brand mark: a rounded square turned 45°, in a gradient from the accent to its dark end
/// (`.brand .dot`, `.boot-mark`). gpui paints an SVG in one colour, so the gradient is two layers:
/// the square in the dark end, and over it the accent fading out along the same diagonal as CSS's
/// `linear-gradient(135deg, …)` on a square. The turned square overhangs its box like the CSS one,
/// whose layout box stays the unturned square.
#[derive(Clone, Copy)]
pub enum Mark {
    /// The title bar's, 14px with a 3px corner.
    Brand,
    /// The boot screen's, 34px with a 7px corner.
    Boot,
    /// A page's title (`.settings-title .dot`: Settings, SFTP, the office), 12px with a
    /// 3px corner and a glow in the accent.
    Title,
}

const BRAND_SOLID: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="-2.9 -2.9 19.8 19.8"><rect width="14" height="14" rx="3" fill="black" transform="rotate(45 7 7)"/></svg>"#;
const BRAND_FADE: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="-2.9 -2.9 19.8 19.8"><defs><linearGradient id="g" x1="0" y1="0" x2="1" y2="1"><stop offset="0" stop-color="black"/><stop offset="1" stop-color="black" stop-opacity="0"/></linearGradient></defs><rect width="14" height="14" rx="3" fill="url(#g)" transform="rotate(45 7 7)"/></svg>"#;
const BOOT_SOLID: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="-7.04 -7.04 48.08 48.08"><rect width="34" height="34" rx="7" fill="black" transform="rotate(45 17 17)"/></svg>"#;
const BOOT_FADE: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="-7.04 -7.04 48.08 48.08"><defs><linearGradient id="g" x1="0" y1="0" x2="1" y2="1"><stop offset="0" stop-color="black"/><stop offset="1" stop-color="black" stop-opacity="0"/></linearGradient></defs><rect width="34" height="34" rx="7" fill="url(#g)" transform="rotate(45 17 17)"/></svg>"#;
const TITLE_SOLID: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="-2.485 -2.485 16.97 16.97"><rect width="12" height="12" rx="3" fill="black" transform="rotate(45 6 6)"/></svg>"#;
const TITLE_FADE: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="-2.485 -2.485 16.97 16.97"><defs><linearGradient id="g" x1="0" y1="0" x2="1" y2="1"><stop offset="0" stop-color="black"/><stop offset="1" stop-color="black" stop-opacity="0"/></linearGradient></defs><rect width="12" height="12" rx="3" fill="url(#g)" transform="rotate(45 6 6)"/></svg>"#;

pub fn mark(kind: Mark, t: &ChromeTheme) -> Div {
    let (side, solid, fade) = match kind {
        Mark::Brand => (14.0, BRAND_SOLID, BRAND_FADE),
        Mark::Boot => (34.0, BOOT_SOLID, BOOT_FADE),
        Mark::Title => (12.0, TITLE_SOLID, TITLE_FADE),
    };
    // The turned square's bounding box: the diagonal.
    let reach = side * std::f32::consts::SQRT_2;
    let out = px(-(reach - side) / 2.0);
    let layer =
        |data: &'static [u8]| svg().data(data).absolute().top(out).left(out).size(px(reach));
    // `box-shadow: 0 0 10px` in the accent at 35%, under the square. gpui cannot turn a shadow:
    // it is the unturned square's, which a blur that wide makes look nearly the same.
    let glow = matches!(kind, Mark::Title).then(|| {
        div().absolute().size_full().rounded(manifold_ui::rpx(3.0)).shadow(vec![BoxShadow {
            color: hsla(t.accent.mix(Rgba::hexa(0, 0.0), 0.35)),
            offset: point(px(0.0), px(0.0)),
            blur_radius: px(10.0),
            spread_radius: px(0.0),
            inset: false,
        }])
    });
    div()
        .flex_none()
        .relative()
        .size(px(side))
        .children(glow)
        .child(layer(solid).text_color(hsla(t.brand_dark())))
        .child(layer(fade).text_color(hsla(t.accent)))
}

const RING_SOLID: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 32 32"><circle cx="16" cy="16" r="15" fill="none" stroke="black" stroke-width="2"/></svg>"#;
const RING_FADE: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 32 32"><defs><linearGradient id="g" x1="0" y1="0" x2="1" y2="1"><stop offset="0" stop-color="black"/><stop offset="1" stop-color="black" stop-opacity="0"/></linearGradient></defs><circle cx="16" cy="16" r="15" fill="none" stroke="url(#g)" stroke-width="2"/></svg>"#;

/// The Premium ring around an avatar `size` px wide (#695): gold, from its light end at the top
/// left to its deep end, in two layers as [`mark`]'s gradient. It is open in the middle, so it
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

/// Whether the window asked gpui's image store for this provider's logo: a picture in its own
/// colours, not a one-colour mask. That it decodes is `every_provider_has_a_logo_that_draws`.
#[cfg(test)]
pub fn drawn_in_its_colours(provider: &str, cx: &gpui::App) -> bool {
    let Some(Logo::Color(image)) = logo(provider) else { return false };
    gpui::ImageSource::from(Arc::clone(LazyLock::force(image))).is_asset_cached(cx)
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::SvgRenderer;
    use manifold_account::oauth::PROVIDERS;
    use manifold_core::contrast::contrast_ratio;
    use manifold_core::palette::ThemeId;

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

    /// #755: each agent has a mark of its own that draws; a pane no agent reported in, or whose
    /// shell ended, keeps its other icon.
    #[test]
    fn each_agent_has_its_own_icon_that_draws() {
        use manifold_pulse::{Agent, PulseInfo, Status};
        let of =
            |agent, status| agent_icon(Some(&PulseInfo { agent, status, ..PulseInfo::default() }));
        let agents = [Agent::Claude, Agent::Codex, Agent::OpenCode];
        let icons = agents.map(|a| of(a, Status::Working).expect("an agent's icon"));
        for (i, icon) in icons.iter().enumerate() {
            assert!(icons[..i].iter().all(|other| other != icon), "{:?} shares an icon", agents[i]);
            assert_ne!(*icon, AGENT, "{:?} has the generic icon", agents[i]);
            let drawn = solid(Logo::Mono(icon)).len();
            assert!(drawn >= 20, "{:?}: {drawn} pixels drawn", agents[i]);
        }
        // The even-odd rule keeps OpenCode's square hollow.
        let drawn = pixels(Logo::Mono(OPENCODE));
        let side = (drawn.len() as f64).sqrt() as usize;
        assert_eq!(drawn[side / 2 * side + side / 2].1, 0, "OpenCode's mark is filled in");
        assert_eq!(agent_icon(None), None);
        assert_eq!(of(Agent::Codex, Status::Exited), None, "an ended shell");
        // #759: any other program keeps the generic icon, its error too (its shell still runs).
        assert_eq!(of(Agent::Program, Status::Working), Some(AGENT));
        assert_eq!(of(Agent::Program, Status::Exited), Some(AGENT));
    }

    /// #990: every agent an agent pane offers has its own mark that draws; before one is chosen,
    /// and for the demo, the spark.
    #[test]
    fn every_agent_pane_agent_has_its_own_mark() {
        let marks: Vec<_> =
            manifold_acp::agents::AGENTS.iter().map(|a| (a.id, acp_icon(Some(a.id)))).collect();
        for (i, (id, mark)) in marks.iter().enumerate() {
            assert!(marks[..i].iter().all(|(_, other)| other != mark), "{id} shares a mark");
            assert_ne!(*mark, AGENT, "{id} has the spark");
            let drawn = solid(Logo::Mono(mark)).len();
            assert!(drawn >= 20, "{id}: {drawn} pixels drawn");
        }
        assert_eq!(acp_icon(Some("claude")), CLAUDE, "a pane's mark differs by kind of pane");
        assert_eq!(acp_icon(Some("codex")), CODEX);
        assert_eq!(acp_icon(None), AGENT);
        assert_eq!(acp_icon(Some(manifold_acp::agents::DEMO_ID)), AGENT);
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
