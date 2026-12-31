//! The UI-free part of the app, testable with plain `cargo test`.

/// What the interface calls the computer it runs on: `here!()`, at a sentence's begin `here!(Begin)`.
/// "This device" is one of several that sync or are signed in.
#[cfg(windows)]
#[macro_export]
macro_rules! here {
    () => {
        "this PC"
    };
    (Begin) => {
        "This PC"
    };
}
#[cfg(target_os = "macos")]
#[macro_export]
macro_rules! here {
    () => {
        "this Mac"
    };
    (Begin) => {
        "This Mac"
    };
}
#[cfg(not(any(windows, target_os = "macos")))]
#[macro_export]
macro_rules! here {
    () => {
        "this computer"
    };
    (Begin) => {
        "This computer"
    };
}

pub mod agent_programs;
pub mod agent_tools;
pub mod agents;
pub mod askpass;
pub mod awake;
pub mod browser_pane;
pub mod cat;
pub mod chat_keys;
pub mod chord_hints;
pub mod chrome;
pub mod claude_models;
pub mod clock;
pub mod command_name;
pub mod confirmed_commands;
pub mod contrast;
pub mod dialog;
pub mod diff_lines;
pub mod diff_more;
pub mod diff_words;
pub mod doc_tabs;
pub mod drop_path_quote;
pub mod file_find;
pub mod file_kind;
pub mod file_links;
pub mod file_save;
pub mod file_stamp;
pub mod file_walk;
pub mod find_text;
pub mod first_steps;
pub mod flags;
pub mod flight;
pub mod folder_input;
pub mod folder_marks;
pub mod folder_move;
pub mod frame_size;
pub mod gallery;
pub mod git_names;
pub mod glide;
pub mod header_fit;
pub mod held;
pub mod home;
pub mod input;
pub mod js;
pub mod keep_terminals;
pub mod keybindings;
pub mod layout;
pub mod library_items;
pub mod library_look;
pub mod library_scope;
pub mod link_ways;
pub mod links;
pub mod long_run;
pub mod markdown;
pub mod mcp_import;
pub mod mcp_library;
pub mod mcp_probe;
pub mod mcp_registry;
pub mod mcp_targets;
pub mod memory_index;
pub mod memory_note;
pub mod motion;
pub mod names;
pub mod oklab;
pub mod onboarding;
pub mod osc;
pub mod overview;
pub mod own_login;
pub mod own_page;
pub mod page_asks;
pub mod page_downloads;
pub mod page_files;
pub mod page_forward;
pub mod page_keys;
pub mod page_pick;
pub mod palette;
pub mod pane_drop;
pub mod pane_names;
pub mod paste;
pub mod pasted_images;
pub mod path_links;
pub mod permission_mode;
pub mod picker;
pub mod picker_found;
pub mod placement;
pub mod port_forward;
pub mod project_picture;
pub mod projects;
pub mod rename;
pub mod scenario;
pub mod scroll_lane;
pub mod seen_text;
pub mod server_place;
pub mod servers;
pub mod session;
pub mod settings_index;
pub mod sftp;
pub mod share_links;
pub mod shell;
pub mod sidebar;
pub mod sound;
pub mod ssh;
pub mod ssh_config;
pub mod ssh_form;
pub mod ssh_guard;
pub mod ssh_options;
pub mod ssh_reconnect;
pub mod ssh_tmux;
pub mod submenu;
pub mod syntax;
pub mod tearoff;
pub mod term_quote;
pub mod terminal_look;
pub mod terminal_paths;
pub mod text_edit;
pub mod text_eol;
pub mod text_find;
pub mod theme_file;
pub mod theme_ground;
pub mod theme_history;
pub mod theme_ours;
pub mod theme_style;
pub mod theme_system;
pub mod timers;
pub mod token_format;
pub mod tree;
pub mod typeahead;
pub mod unsaved;
pub mod wave;
pub mod web_history;
pub mod window_layout;
pub mod window_place;
pub mod wizard;
pub mod workspace_about;
pub mod workspace_files;
pub mod workspaces;
pub mod zoom;

/// How many whole cells fit into `width` x `height` pixels, as (columns, rows). Never less than
/// 2 x 1, the smallest grid alacritty itself goes down to.
pub fn grid_size(width: f32, height: f32, cell_width: f32, cell_height: f32) -> (u16, u16) {
    let fit = |space: f32, cell: f32, min: u16| {
        if cell > 0.0 {
            (space / cell).floor().clamp(f32::from(min), f32::from(u16::MAX)) as u16
        } else {
            min
        }
    };
    (fit(width, cell_width, 2), fit(height, cell_height, 1))
}

/// How often a drag selection scrolls while the pointer is above or below the pane (#893).
pub const DRAG_SCROLL_MS: u64 = 50;
/// The most lines one such step scrolls.
pub const DRAG_SCROLL_MAX: i32 = 8;

/// The lines one step of a drag selection scrolls with the pointer at `y` pixels from the grid's
/// top, the grid `height` pixels tall (#893): positive (back into the scrollback) above it,
/// negative (towards the newest output) below it, none inside. One line just past an edge, one
/// more for every two rows further out, at most [`DRAG_SCROLL_MAX`].
pub fn drag_scroll_lines(y: f32, height: f32, cell_height: f32) -> i32 {
    let out = if y < 0.0 {
        -y
    } else if y >= height {
        y - height
    } else {
        return 0;
    };
    let rows = if cell_height > 0.0 { out / (cell_height * 2.0) } else { 0.0 };
    let lines = (1.0 + rows.floor()).min(DRAG_SCROLL_MAX as f32) as i32;
    if y < 0.0 { lines } else { -lines }
}

/// The cell at pixel (`x`, `y`) of a `grid` (columns, rows), and whether that is the cell's right
/// half (where a selection includes the cell). Past the last column — the slack a grid leaves at
/// the right edge — counts as the last column's right half, so a drag there takes the whole line.
pub fn cell_at(
    x: f32,
    y: f32,
    cell_width: f32,
    cell_height: f32,
    grid: (u16, u16),
) -> (usize, usize, bool) {
    let cols = usize::from(grid.0.max(1));
    let rows = usize::from(grid.1.max(1));
    let fx = if cell_width > 0.0 { (x / cell_width).max(0.0) } else { 0.0 };
    let fy = if cell_height > 0.0 { (y / cell_height).max(0.0) } else { 0.0 };
    let row = (fy as usize).min(rows - 1);
    if fx as usize >= cols {
        return (cols - 1, row, true);
    }
    (fx as usize, row, fx.fract() > 0.5)
}

#[cfg(test)]
mod tests {
    use super::{DRAG_SCROLL_MAX, cell_at, drag_scroll_lines, grid_size};

    #[test]
    fn cell_at_maps_pixels_and_halves() {
        assert_eq!(cell_at(0.0, 0.0, 8.0, 16.0, (80, 24)), (0, 0, false));
        assert_eq!(cell_at(13.0, 17.0, 8.0, 16.0, (80, 24)), (1, 1, true));
        assert_eq!(cell_at(-5.0, -5.0, 8.0, 16.0, (80, 24)), (0, 0, false));
    }

    #[test]
    fn past_the_right_edge_is_the_last_cells_right_half() {
        // 80 columns of 8 px end at 640; the pane is a few pixels wider.
        assert_eq!(cell_at(641.0, 0.0, 8.0, 16.0, (80, 24)), (79, 0, true));
        // Below the last row stays on it.
        assert_eq!(cell_at(10.0, 9999.0, 8.0, 16.0, (80, 24)), (1, 23, false));
    }

    #[test]
    fn counts_whole_cells_only() {
        assert_eq!(grid_size(805.0, 419.0, 8.0, 20.0), (100, 20));
    }

    #[test]
    fn never_goes_below_two_by_one() {
        assert_eq!(grid_size(0.0, -5.0, 8.0, 20.0), (2, 1));
        assert_eq!(grid_size(800.0, 400.0, 0.0, 0.0), (2, 1));
    }

    /// #893: a drag past the top scrolls back, past the bottom towards the newest output,
    /// faster the further out, and inside not at all.
    #[test]
    fn a_drag_past_an_edge_scrolls_faster_the_further_out() {
        let (height, cell) = (160.0, 16.0);
        assert_eq!(drag_scroll_lines(0.0, height, cell), 0);
        assert_eq!(drag_scroll_lines(159.0, height, cell), 0);
        assert_eq!(drag_scroll_lines(-1.0, height, cell), 1);
        assert_eq!(drag_scroll_lines(-40.0, height, cell), 2);
        assert_eq!(drag_scroll_lines(-1000.0, height, cell), DRAG_SCROLL_MAX);
        assert_eq!(drag_scroll_lines(160.0, height, cell), -1);
        assert_eq!(drag_scroll_lines(200.0, height, cell), -2);
        assert_eq!(drag_scroll_lines(5000.0, height, cell), -DRAG_SCROLL_MAX);
        assert_eq!(drag_scroll_lines(-10.0, height, 0.0), 1, "no cell size yet");
    }
}
