// Manifold's mod API, for an editor: what `manifold` and `console` hold in a mod, and the parts
// of a view. Manifold writes this file again at every start, so edits to it do not stay. The
// guide (AGENTS.md beside it) says what each call does and what it may do.

/** An agent in one of Manifold's panes, as `manifold.agents()` gives it. */
interface ManifoldAgent {
  id: string;
  name: string;
  /** The tab it is in. */
  tab: string;
  /** Which agent it is. */
  agent: string;
  state: ManifoldState;
  /** What it does now, a line; can be empty. */
  detail: string;
  /** Since when it is in this state, in ms since the epoch. */
  since: number;
}

/** A check of the smoke-test list, as `manifold.smokeChecks()` gives it. */
interface ManifoldSmokeCheck {
  id: number;
  text: string;
  /** The line under the check. */
  detail: string;
  state: "open" | "works" | "fails";
  /** What the user wrote when it failed. */
  note: string | null;
}

/** A prompt of the library, as `manifold.prompts()` gives it. */
interface ManifoldPrompt {
  id: string;
  title: string;
  /** The prompt's first line. */
  line: string;
}

/** A port forward, as `manifold.forwards()` gives it. */
interface ManifoldForward {
  id: string;
  name: string;
  line: string;
  state: "on" | "connecting" | "failed" | "off";
  /** A failure's words. */
  why: string | null;
  /** Whether it can be switched. */
  usable: boolean;
}

/** The side panel's Activity, as `manifold.activity()` gives it. */
interface ManifoldActivity {
  /** Every agent under its state, in the panel's order. */
  sections: {
    id: string;
    title: string;
    /** What the section says while it has no agent. */
    empty: string;
    agents: {
      id: string;
      name: string;
      tab: string;
      agent: string;
      state: ManifoldState;
      detail: string;
      age: string;
    }[];
  }[];
  /** The newest entries first. */
  log: { time: string; pane: string; label: string; text: string }[];
}

/** An agent's state: `working`, `needsYou`, `done`, `idle` or `exited`. */
type ManifoldState = "working" | "needsYou" | "done" | "idle" | "exited";

/** The active tab, as `manifold.workspace()` gives it. */
interface ManifoldWorkspace {
  name: string;
  folder: string | null;
  branch: string | null;
}

/** A text's colour, from the theme. */
type ManifoldTone = "normal" | "dim" | "faint" | "accent" | "danger" | "warning";

/** What `manifold.props()` gives: `{}` for the mod itself, its pane for a copy on a pane. */
interface ManifoldProps {
  pane?: {
    id: string;
    name: string;
    tab: string;
    active: boolean;
    state: ManifoldState | null;
  };
  /** In the copy that shows the notifications, oldest first. */
  notifications?: {
    id: string;
    kind: "input" | "approval" | "done" | "warning" | "news" | "toast" | "refused";
    title: string;
    text: string;
    pane: string | null;
  }[];
  /** In the terminal's menu: the terminal it acts on. */
  terminal?: { id: string; name: string; selection: string };
  /** What a dialog, popup or window was opened with. */
  [key: string]: unknown;
}

/** Goes from `from` to `to` and back once per `period` ms; `size` only on a mark. */
interface ManifoldLoop {
  property: "opacity" | "x" | "y" | "size";
  from: number;
  to: number;
  period: number;
}
/** The motion any part but a plain string may carry. */
interface ManifoldMotion {
  loop?: ManifoldLoop;
  /** The ms a change of this part takes, 0 to 5000. */
  transition?: number;
}

/** Parts one below the other. */
interface ManifoldColumn extends ManifoldMotion {
  column: ManifoldView[];
}
/** Parts side by side. */
interface ManifoldRow extends ManifoldMotion {
  row: ManifoldView[];
}
/** One line of text, cut with "…" where it does not fit. */
interface ManifoldText extends ManifoldMotion {
  text: string;
  tone?: ManifoldTone;
  bold?: boolean;
}
/** An agent state's mark, in the theme's colour for it. */
interface ManifoldMark extends ManifoldMotion {
  mark: ManifoldState;
  /** One turn in that many ms (`working` only). */
  spin?: number;
}
/** A button; `onClick` runs on a click. */
interface ManifoldButton extends ManifoldMotion {
  button: string;
  onClick: () => void;
}
/** A bar from 0 to 1. */
interface ManifoldProgress extends ManifoldMotion {
  progress: number;
}
/** A line between parts. */
interface ManifoldDivider extends ManifoldMotion {
  divider: true;
}

/** Its parts in turn, each for `ms` (50 to 60000). */
interface ManifoldFrames extends ManifoldMotion {
  frames: ManifoldView[];
  ms: number;
}

/** One shape of a canvas, in the canvas's units; `id` makes it clickable. */
type ManifoldShape = ManifoldMotion & { id?: string } & (
    | { rect: [number, number, number, number]; round?: number; fill?: ManifoldTone; stroke?: ManifoldTone }
    | { circle: [number, number, number]; fill?: ManifoldTone; stroke?: ManifoldTone }
    | { polygon: [number, number][]; fill?: ManifoldTone; stroke?: ManifoldTone }
    | { line: [number, number][]; stroke?: ManifoldTone }
    | { text: string; at: [number, number]; tone?: ManifoldTone; bold?: boolean }
    | { image: string; at: [number, number, number, number] }
  );

/** A picture as wide as its place, `width` by `height` of its own units (1 to 10000). */
interface ManifoldCanvas extends ManifoldMotion {
  canvas: ManifoldShape[];
  width: number;
  height: number;
  /** A click on a shape with an id. */
  onClick?: (hit: { id: string; x: number; y: number }) => void;
  /** The wheel zooms, a drag pans. */
  zoom?: boolean;
}

/** One of Manifold's own icons (#1047), `size` px (8 to 48, 14 when left out). */
type ManifoldIconName =
  | "activity" | "agent" | "back" | "bolt" | "branch" | "checklist" | "chevron" | "close"
  | "copy" | "file" | "folder" | "forward" | "globe" | "home" | "layout" | "link" | "lock"
  | "maximize" | "more" | "note" | "office" | "panel-left" | "panel-right" | "plus" | "prompt"
  | "queue" | "reload" | "search" | "server" | "shell" | "window" | "wrench";

interface ManifoldIcon {
  icon: ManifoldIconName;
  size?: number;
}
/** An SVG of the mod's folder (#1047), 16 px square unless `width` and `height` say. */
interface ManifoldImage {
  image: string;
}
/** A small count (#1047), as the sidebar's. */
interface ManifoldBadge {
  badge: number;
}

/** A theme role, which follows the user's theme, or `#rrggbb` of the mod's own (#1047). */
type ManifoldColour =
  | "text" | "dim" | "faint" | "accent" | "danger" | "warning" | "surface" | "raised" | "line"
  | ManifoldState
  | `#${string}`;

/** Where the pointer was in the window, in px, for a click on a part (#1048). */
interface ManifoldPoint {
  x: number;
  y: number;
}

/** A part's look (see "A part's look" in AGENTS.md); a key a part would not show refuses it. */
interface ManifoldLook {
  tip?: string;
  width?: number;
  height?: number;
  grow?: boolean;
  padding?: number;
  /** On a row or column. */
  gap?: number;
  /** On a row or column. */
  align?: "start" | "center" | "end";
  /** On a text, an icon or a badge. */
  color?: ManifoldColour;
  background?: ManifoldColour;
  fontSize?: number;
  weight?: number;
  /** Its colours under the pointer (#1048); `color` only on a text. */
  hover?: { color?: ManifoldColour; background?: ManifoldColour };
  selected?: boolean;
  /** Shows only while its row is under the pointer. */
  hoverOnly?: boolean;
  /** On a column: its parts scroll, only those on screen drawn. */
  scroll?: boolean;
  onClick?: (at?: ManifoldPoint) => void;
  onRightClick?: (at: ManifoldPoint) => void;
  onDoubleClick?: (at: ManifoldPoint) => void;
  onMiddleClick?: (at: ManifoldPoint) => void;
}

/** What a mod's tab shows: a tree of these, a plain string being a `normal` text. */
type ManifoldView =
  | string
  | ((
      | ManifoldColumn
      | ManifoldRow
      | ManifoldText
      | ManifoldMark
      | ManifoldButton
      | ManifoldProgress
      | ManifoldDivider
      | ManifoldFrames
      | ManifoldIcon
      | ManifoldImage
      | ManifoldBadge
    ) &
      ManifoldMotion &
      ManifoldLook)
  | (ManifoldCanvas &
      Omit<
        ManifoldLook,
        "width" | "height" | "onClick" | "color" | "fontSize" | "weight" | "gap" | "align" | "scroll"
      >);

interface ManifoldFetchOptions {
  method?: string;
  headers?: Record<string, string>;
  body?: string | null;
}

interface ManifoldFetchAnswer {
  status: number;
  headers: Record<string, string>;
  text: string;
}

interface ManifoldRunAnswer {
  code: number;
  stdout: string;
  stderr: string;
}

interface ManifoldFileEntry {
  name: string;
  kind: "file" | "folder" | "link";
}

/** Every action `manifold.act` runs; the last seven only where this build has them. */
type ManifoldActionName =
  | "new-tab"
  | "close-tab"
  | "reopen-tab"
  | "split-row"
  | "split-col"
  | "close-pane"
  | "maximize"
  | "even"
  | "flip-split"
  | "find"
  | "sidebar"
  | "side-panel"
  | "memory"
  | "files"
  | "settings"
  | "home"
  | "activity"
  | "launcher"
  | "prompts"
  | "next-session"
  | "prev-session"
  | "next-waiting"
  | "screenshot-mode"
  | "next-layout"
  | "copy"
  | "paste"
  | "focus-left"
  | "focus-right"
  | "focus-up"
  | "focus-down"
  | "swap-left"
  | "swap-right"
  | "swap-up"
  | "swap-down"
  | "browser-pane"
  | "agent-pane"
  | "customise"
  | "sftp"
  | "office"
  | "port-forwards"
  | "smoke-tests";

interface ManifoldApi {
  /** What the tab shows now, until the next call. Throws on a view that is not this tree. */
  show(view: ManifoldView): void;
  /** Every agent now. */
  agents(): ManifoldAgent[];
  /** The active tab. */
  workspace(): ManifoldWorkspace | null;
  /** The smoke-test list, newest first (a shipped mod's part, #1027). */
  smokeChecks(): ManifoldSmokeCheck[];
  /** Changes the smoke-test list, only while a click on one of the mod's buttons is handled. */
  smoke: {
    works(id: number): void;
    /** Asks the user for the note that goes to the check's agent. */
    fails(id: number): void;
    reopen(id: number): void;
    remove(id: number): void;
    clearDone(): void;
  };
  /** The prompt library, as the prompt list orders it (a shipped mod's part, #1027). */
  prompts(): ManifoldPrompt[];
  /** Puts a prompt into the active pane as the list does, only while a click on one of the mod's
   * buttons is handled. */
  usePrompt(id: string): void;
  /** The port forwards (a shipped mod's part, #1027); `switch` and `edit` only while a click on
   * one of the mod's buttons is handled. */
  forwards: {
    (): ManifoldForward[];
    /** Starts or stops one. */
    switch(id: string, on: boolean): void;
    /** Opens their editor in Settings. */
    edit(): void;
  };
  /** The side panel's Activity, in the copy a layout's `activity` part draws (#1064); `null`
   * elsewhere. */
  activity(): ManifoldActivity | null;
  /** Shows pane `id`, only while a click on one of the mod's buttons is handled. */
  showPane(id: string): void;
  /** Every action Manifold's keys and Ctrl+K run; `shortcut` is the user's chord now or null. */
  actions(): { name: ManifoldActionName; label: string; shortcut: string | null }[];
  /** Runs action `name` as its key would, only while a click is handled: one per click. */
  act(name: ManifoldActionName): void;
  /** What the place this is drawn in tells it: a copy on a pane hears of its pane. */
  props(): ManifoldProps;
  /** `fn` runs after a change of the agents, the active tab (at most every 250 ms) or the props;
   * with "link", for each link clicked in a terminal ("handled" or `true`: the mod took it). */
  on(
    kind:
      | "agents"
      | "workspace"
      | "props"
      | "smokeChecks"
      | "prompts"
      | "forwards"
      | "activity",
    fn: () => void): void;
  on(kind: "link", fn: (url: string) => "handled" | boolean | void): void;
  /** Mod `id` (it must be on) as a dialog in the middle of the window; that copy reads `props`. */
  dialog(id: string, props?: Record<string, unknown>): void;
  /** Mod `id` (it must be on) as a popup at the pointer; that copy reads `props`. */
  popup(id: string, props?: Record<string, unknown>): void;
  /** Mod `id` in a window of its own; with `terminal`, a shell of its own under it. */
  window(id: string, props?: Record<string, unknown>, options?: { terminal?: boolean }): void;
  /** Closes this copy's dialog, popup or window. */
  close(): void;
  /** In the copy that shows the notifications (a layout's part). */
  notice: {
    /** Goes to its pane and takes it away. */
    open(id: string): void;
    dismiss(id: string): void;
  };
  /** In the terminal's menu (a layout's part): acts on that terminal. */
  terminal: {
    copy(): void;
    paste(): void;
    /** 4 KB at most, no Enter or other control key: the user presses Enter. */
    type(text: string): void;
  };
  /** `fn` every `seconds` (at least 1); the id is for `cancel`. */
  every(seconds: number, fn: () => void): number;
  /** `fn` once, after `seconds`; the id is for `cancel`. */
  after(seconds: number, fn: () => void): number;
  cancel(id: number): void;
  /** JSON values that stay across starts and code changes, 256 KB in all. */
  store: {
    get(key: string): unknown;
    /** `null` removes the key. */
    set(key: string, value: unknown): void;
  };
  /** An address in the system's browser, only while a click is handled, once per click. */
  open(url: string): void;
  fetch(url: string, options?: ManifoldFetchOptions): Promise<ManifoldFetchAnswer>;
  /** A program with its arguments, never a shell. */
  run(program: string, args?: string[]): Promise<ManifoldRunAnswer>;
  files: {
    read(path: string): Promise<string>;
    list(path: string): Promise<ManifoldFileEntry[]>;
    write(path: string, text: string): Promise<null>;
  };
}

declare const manifold: ManifoldApi;

/** Lines for PROBLEMS.txt. */
declare const console: {
  log(...args: unknown[]): void;
  warn(...args: unknown[]): void;
  error(...args: unknown[]): void;
};
