// The mods' API (#941), run before a mod's own code inside its engine. It only turns calls into
// requests to Manifold and events back into callbacks: every check of what a mod may do is
// Manifold's, so nothing here guards anything, and a mod that changes it hurts only itself.
"use strict";
(() => {
  // Only here from now on: the notice's scan knows a mod's calls by `manifold`'s names.
  const host = globalThis.__call;
  delete globalThis.__call;
  const answered = (answer) => {
    if (answer === null || answer === undefined) return undefined;
    const parsed = JSON.parse(answer);
    if (parsed && typeof parsed.error === "string") throw new Error(parsed.error);
    return parsed ? parsed.ok : undefined;
  };
  const call = (op, fields) => answered(host(JSON.stringify(Object.assign({ op }, fields))));
  const words = (args) =>
    args
      .map((a) => {
        if (typeof a === "string") return a;
        try {
          return JSON.stringify(a);
        } catch (_) {
          return String(a);
        }
      })
      .join(" ");

  const handlers = {
    agents: [],
    workspace: [],
    props: [],
    link: [],
    smokeChecks: [],
    prompts: [],
    forwards: [],
    activity: [],
  };
  const timers = new Map();
  const pending = new Map();
  let clicks = new Map();
  let next = 1;

  // A shown view's functions become ids as it is written out; a click names one. In the one
  // pass of JSON.stringify: a walk of its own cost most of a row's time (#941).
  const clickKeys = new Set(["onClick", "onRightClick", "onDoubleClick", "onMiddleClick"]);
  const clickIds = (key, value) => {
    if (!clickKeys.has(key) || typeof value !== "function") return value;
    const id = next++;
    clicks.set(id, value);
    return id;
  };

  const request = (op, fields) =>
    new Promise((resolve, reject) => {
      const id = next++;
      pending.set(id, { resolve, reject });
      try {
        call(op, Object.assign({ id }, fields));
      } catch (e) {
        pending.delete(id);
        reject(e);
      }
    });

  const timer = (seconds, fn, every) => {
    if (typeof fn !== "function") throw new Error("a timer needs a function");
    const id = next++;
    timers.set(id, { fn, every });
    const ms = Math.min(Math.max(0, Number(seconds) * 1000 || 0), 31536e6);
    try {
      call("timer", { id, ms, every });
    } catch (e) {
      timers.delete(id);
      throw e;
    }
    return id;
  };

  globalThis.console = Object.freeze({
    log: (...args) => call("log", { level: "log", text: words(args) }),
    warn: (...args) => call("log", { level: "warn", text: words(args) }),
    error: (...args) => call("log", { level: "error", text: words(args) }),
  });

  globalThis.manifold = Object.freeze({
    show(view) {
      clicks = new Map();
      answered(host(JSON.stringify({ op: "show", view }, clickIds)));
    },
    agents: () => call("agents") || [],
    workspace: () => call("workspace") || null,
    props: () => call("props") || {},
    smokeChecks: () => call("part", { name: "smokeChecks" }) || [],
    smoke: Object.freeze({
      works: (id) => call("act", { act: "smoke.works", args: { id: Number(id) } }),
      fails: (id) => call("act", { act: "smoke.fails", args: { id: Number(id) } }),
      reopen: (id) => call("act", { act: "smoke.reopen", args: { id: Number(id) } }),
      remove: (id) => call("act", { act: "smoke.remove", args: { id: Number(id) } }),
      clearDone: () => call("act", { act: "smoke.clearDone", args: {} }),
    }),
    prompts: () => call("part", { name: "prompts" }) || [],
    usePrompt: (id) => call("act", { act: "prompts.use", args: { id: String(id) } }),
    forwards: Object.assign(() => call("part", { name: "forwards" }) || [], {
      switch: (id, on) =>
        call("act", { act: "forwards.switch", args: { id: String(id), on: Boolean(on) } }),
      edit: () => call("act", { act: "forwards.edit", args: {} }),
    }),
    actions: () => call("actions") || [],
    act: (name) => call("action", { name: String(name) }),
    // The side panel's Activity, in the copy a layout's `activity` part draws (#1064).
    activity: () => (call("props") || {}).activity || null,
    showPane: (leaf) => call("pane", { leaf: String(leaf) }),
    on(kind, fn) {
      if (!handlers[kind]) throw new Error(`manifold.on: there is no event "${kind}"`);
      if (typeof fn !== "function") throw new Error("manifold.on needs a function");
      handlers[kind].push(fn);
    },
    every: (seconds, fn) => timer(seconds, fn, true),
    after: (seconds, fn) => timer(seconds, fn, false),
    cancel(id) {
      timers.delete(id);
      call("cancel", { id });
    },
    store: Object.freeze({
      get: (key) => call("store.get", { key: String(key) }),
      set: (key, value) => call("store.set", { key: String(key), value }),
    }),
    open: (url) => call("open", { url: String(url) }),
    dialog: (mod, props) => call("overlay", { as: "dialog", mod: String(mod), props }),
    popup: (mod, props) => call("overlay", { as: "popup", mod: String(mod), props }),
    window: (mod, props, options) =>
      call("overlay", { as: "window", mod: String(mod), props, terminal: !!options?.terminal }),
    close: () => call("close"),
    terminal: Object.freeze({
      copy: () => call("terminal", { act: "copy" }),
      paste: () => call("terminal", { act: "paste" }),
      type: (text) => call("terminal", { act: "type", text: String(text) }),
    }),
    notice: Object.freeze({
      open: (id) => call("notice", { act: "open", notice: String(id) }),
      dismiss: (id) => call("notice", { act: "dismiss", notice: String(id) }),
    }),
    fetch: (url, options = {}) =>
      request("fetch", {
        url: String(url),
        method: String(options.method || "GET"),
        headers: options.headers || {},
        body: options.body === undefined || options.body === null ? null : String(options.body),
      }),
    run: (program, args = []) =>
      request("run", { program: String(program), args: Array.from(args, String) }),
    files: Object.freeze({
      read: (path) => request("files.read", { path: String(path) }),
      list: (path) => request("files.list", { path: String(path) }),
      write: (path, text) => request("files.write", { path: String(path), text: String(text) }),
    }),
  });

  globalThis.__event = (json) => {
    const event = JSON.parse(json);
    switch (event.kind) {
      case "agents":
      case "workspace":
      case "props":
      case "smokeChecks":
      case "prompts":
      case "forwards":
        for (const fn of handlers[event.kind]) fn();
        if (event.kind === "props") for (const fn of handlers.activity) fn();
        break;
      case "timer": {
        const t = timers.get(event.id);
        if (t) {
          if (!t.every) timers.delete(event.id);
          t.fn();
        }
        break;
      }
      case "click": {
        const fn = clicks.get(event.id);
        if (fn) fn(event.data);
        break;
      }
      case "link": {
        // The first handler that says it handled the link ends the asking; one that throws
        // passes.
        let handled = false;
        for (const fn of handlers.link) {
          let said;
          try {
            said = fn(event.url);
          } catch (e) {
            console.error(String(e));
          }
          if (said === true || said === "handled") {
            handled = true;
            break;
          }
        }
        call("link", { ask: event.ask, handled });
        break;
      }
      case "result": {
        const p = pending.get(event.id);
        if (p) {
          pending.delete(event.id);
          if (typeof event.error === "string") p.reject(new Error(event.error));
          else p.resolve(event.ok);
        }
        break;
      }
    }
  };
})();
