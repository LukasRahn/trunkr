// The pins of the user's notes on a page an agent wrote, in a world of the app's own: it shares the
// page's elements, not its variables. It ends with a text:
//   "pins"   draws the notes of `arg.pins` and no others, brings the one in `arg.show` into sight, and
//            says for each what its element is known by and where its pin is: null, it is not here
//   "follow" where the pin of note `arg.id` is, once that is another place than `arg.at`; "null" once it
//            has none, or somebody else asks
// A note stands on its element or nowhere: after a load that is the one its selector finds, else the
// only one of its kind with its words, and never one with other words.
(function (act, arg) {
  "use strict";
  const MARK = "#2f6fe4";
  const SIZE = 22;
  const kept = (globalThis.trunkrNotes ??= { pins: [], els: new Map(), last: 0 });
  const attr = (el, name) => Element.prototype.getAttribute.call(el, name);
  const flat = (text) => (text ?? "").replace(/\s+/g, " ").trim();
  const style = (el, styles, weight = "") => {
    for (const [name, value] of Object.entries(styles)) el.style.setProperty(name, value, weight);
  };

  // What an element is known by over a load: its kind, its words, and what else names it.
  const signOf = (el) => {
    const words = flat(el instanceof HTMLElement ? el.innerText : el.textContent).slice(0, 600);
    const names = ["aria-label", "alt", "title", "placeholder", "name"].map((name) => attr(el, name));
    return JSON.stringify([el.localName, words, flat(names.filter(Boolean).join(" ")).slice(0, 200)]);
  };
  const bySelector = (selector) => {
    let root = document;
    let el = null;
    for (const part of selector.split(" >>> ")) {
      try {
        el = root?.querySelector(part) ?? null;
      } catch {
        return null;
      }
      root = el?.shadowRoot;
    }
    return el;
  };
  const again = (pin) => {
    const el = bySelector(pin.selector);
    if (el && signOf(el) === pin.sign) return el;
    let tag, words;
    try {
      [tag, words] = JSON.parse(pin.sign);
    } catch {
      return null;
    }
    if (!words) return null;
    let found = null;
    let read = 0;
    for (const other of document.getElementsByTagName(tag)) {
      // What has more letters than it was read by, or fewer, is another: no need to lay that out.
      if ((read += 1) > 2000) return null;
      if (flat(other.textContent).length < words.length / 2) continue;
      if (signOf(other) !== pin.sign) continue;
      if (found) return null;
      found = other;
    }
    return found;
  };

  // Where a pin is in the window, or null while its place does not show.
  const spotOf = (pin) => {
    const el = kept.els.get(pin.id);
    if (!el?.isConnected) return null;
    const box = el.getBoundingClientRect();
    if (!box.width && !box.height) return null;
    let [x, y] = [box.left + box.width * pin.spot[0], box.top + box.height * pin.spot[1]];
    for (let frame = el.ownerDocument.defaultView?.frameElement; frame; ) {
      const at = frame.getBoundingClientRect();
      [x, y] = [x + at.left + frame.clientLeft, y + at.top + frame.clientTop];
      frame = frame.ownerDocument.defaultView?.frameElement;
    }
    for (let at = el.parentElement; at && at !== document.body; at = at.parentElement) {
      if (at.scrollHeight <= at.clientHeight + 1 && at.scrollWidth <= at.clientWidth + 1) continue;
      if (getComputedStyle(at).overflow === "visible") continue;
      const room = at.getBoundingClientRect();
      if (x < room.left || x > room.right || y < room.top || y > room.bottom) return null;
    }
    return [Math.round(x * 10) / 10, Math.round(y * 10) / 10];
  };

  const show = () => {
    if (!kept.host) return;
    if (!kept.host.isConnected) {
      // The page took them away: they come back, but not without end.
      kept.lost = (kept.lost ?? 0) + 1;
      if (kept.lost > 5) return end();
      put();
    }
    for (const pin of kept.pins) {
      const at = spotOf(pin);
      pin.el.style.display = at ? "flex" : "none";
      if (at) style(pin.el, { left: `${at[0] - SIZE / 2}px`, top: `${at[1] - SIZE / 2}px` });
      pin.at = at;
    }
  };
  const put = () => {
    const dialogs = kept.host.showPopover ? document.querySelectorAll("dialog:modal") : [];
    (dialogs[dialogs.length - 1] ?? document.documentElement).append(kept.host);
    try {
      kept.host.showPopover?.();
    } catch {
      // It lies over what it can.
    }
  };
  const end = () => {
    clearInterval(kept.steady);
    for (const kind of ["scroll", "resize"]) removeEventListener(kind, kept.show, true);
    kept.host?.remove();
    kept.host = null;
  };
  // Which pin is at a place, for the layer that lies over them while the user points.
  kept.pinAt = (x, y) => {
    const on = kept.pins.filter((pin) => pin.at && Math.hypot(pin.at[0] - x, pin.at[1] - y) <= SIZE / 2 + 2);
    return on.pop()?.id ?? null;
  };

  if (act === "follow") {
    kept.last += 1;
    const mine = kept.last;
    return new Promise((done) => {
      const look = () => {
        const pin = kept.pins.find((pin) => pin.id === arg.id);
        if (kept.last !== mine || !pin) return done("null");
        const at = spotOf(pin);
        const same = at ? arg.at && at.every((n, i) => Math.abs(n - arg.at[i]) < 0.6) : !arg.at;
        if (!same) return done(JSON.stringify({ at }));
        requestAnimationFrame(look);
      };
      look();
    });
  }
  if (act !== "pins") return "null";

  const known = new Set(kept.pins.map((pin) => pin.id));
  const said = [];
  const pins = [];
  for (const note of arg.pins.slice(0, 50)) {
    let el = kept.els.get(note.id);
    if (!el?.isConnected) el = note.sign === null ? globalThis.trunkrPick?.el : again(note);
    if (el) kept.els.set(note.id, el);
    else kept.els.delete(note.id);
    if (el) pins.push({ ...note, isNew: !known.has(note.id) });
    said.push({ id: note.id, sign: el ? signOf(el) : note.sign, here: Boolean(el) });
  }
  for (const id of [...kept.els.keys()]) if (!pins.some((pin) => pin.id === id)) kept.els.delete(id);
  kept.pins = pins;
  if (!pins.length) {
    end();
    return JSON.stringify(said);
  }
  if (!kept.host) {
    kept.host = document.createElement("div");
    style(kept.host, {
      all: "initial", display: "block", position: "fixed", inset: "0", width: "100vw", height: "100vh",
      margin: "0", padding: "0", border: "0", "max-width": "none", "max-height": "none",
      overflow: "hidden", background: "none", "pointer-events": "none", "z-index": "2147483646",
    }, "important");
    kept.host.popover = "manual";
    kept.root = kept.host.attachShadow({ mode: "closed" });
    kept.show = show;
    for (const kind of ["scroll", "resize"]) addEventListener(kind, show, true);
    kept.steady = setInterval(show, 250);
    put();
  }
  const still = matchMedia("(prefers-reduced-motion: reduce)").matches;
  kept.root.replaceChildren(
    ...pins.map((pin) => {
      const el = (pin.el = document.createElement("div"));
      el.textContent = String(pin.number);
      style(el, {
        position: "fixed", display: "none", "align-items": "center", "justify-content": "center",
        "box-sizing": "border-box", width: `${SIZE}px`, height: `${SIZE}px`, "border-radius": "50%",
        border: "2px solid #ffffff", background: MARK, color: "#ffffff", cursor: "pointer",
        font: "600 11px/1 system-ui, sans-serif", "user-select": "none", "pointer-events": "auto",
        "box-shadow": pin.open
          ? "0 0 0 3px rgba(47, 111, 228, .45), 0 2px 8px rgba(0, 0, 0, .35)"
          : "0 1px 5px rgba(0, 0, 0, .4)",
      });
      if (pin.isNew && !still) {
        el.animate([{ transform: "scale(.3)", opacity: 0 }, { transform: "scale(1)", opacity: 1 }], {
          duration: 160,
          easing: "cubic-bezier(.2, 1.4, .4, 1)",
        });
      }
      for (const kind of ["pointerdown", "mousedown", "pointerup", "mouseup", "click", "dblclick"]) {
        el.addEventListener(kind, (e) => {
          e.stopPropagation();
          e.preventDefault();
          if (kind === "click" && e.isTrusted) globalThis.trunkrSays?.say?.({ pin: pin.id });
        });
      }
      return el;
    }),
  );
  if (arg.show !== null && arg.show !== undefined) {
    const el = kept.els.get(arg.show);
    const at = el && spotOf(pins.find((pin) => pin.id === arg.show));
    const seen = at && at[0] >= 0 && at[1] >= 20 && at[0] <= innerWidth && at[1] <= innerHeight - 90;
    if (!seen) el?.scrollIntoView({ block: "center", inline: "nearest", behavior: "instant" });
  }
  show();
  for (const one of said) one.at = pins.find((pin) => pin.id === one.id)?.at ?? null;
  return JSON.stringify(said);
})
