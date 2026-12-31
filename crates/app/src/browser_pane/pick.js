// Picks an element of the page, in a world of its own: it shares the page's elements, not its
// variables, so the page can neither read nor call it. The app hears nothing but the value it ends
// with, always a text:
//   "pick"  the picked element as JSON; "null" for none; "false" where the page takes the layer away;
//           {"pin": n} for a click on the pin of a note of the user's (`notes.js`)
//   "box"   where the element picked last lies now, "null" without one
//   "mark"  keeps a frame round the element picked last, until the next pick or "end"
//   "end"   ends a pick under way
// `secret` names what an attribute's value is not read of (`trunkr_core::browser_pane::secret_name`).
(function (act, secret) {
  "use strict";
  const HTML_MAX = 4000;
  const VALUE_MAX = 200;
  const ENDS_AFTER = 5 * 60 * 1000;
  const MARK = "rgb(76, 141, 255)";

  const kept = (globalThis.trunkrPick ??= {});
  const view = (el) => el.ownerDocument.defaultView;
  const attr = (el, name) => Element.prototype.getAttribute.call(el, name);
  const flat = (text) => (text ?? "").replace(/\s+/g, " ").trim();
  const some = (text) => flat(text).slice(0, 1000);

  // The frame `el` is in, where that is not the page itself.
  const frameOf = (el) => view(el)?.frameElement ?? null;

  // Its left, top, width and height in the page's viewport.
  const boxOf = (el) => {
    const box = el.getBoundingClientRect();
    let [x, y] = [box.left, box.top];
    for (let frame = frameOf(el); frame; frame = frameOf(frame)) {
      const at = frame.getBoundingClientRect();
      x += at.left + frame.clientLeft;
      y += at.top + frame.clientTop;
    }
    return [x, y, box.width, box.height].map((n) => Math.round(n * 100) / 100);
  };

  const style = (el, styles, weight = "") => {
    for (const [name, value] of Object.entries(styles)) el.style.setProperty(name, value, weight);
  };
  const WHOLE = { position: "fixed", top: "0", left: "0", width: "100vw", height: "100vh" };
  // What the script draws in is the page's to see and to style, so nothing of the page's counts
  // there.
  const HOST = {
    all: "initial", display: "block", margin: "0", padding: "0", border: "0",
    "max-width": "none", "max-height": "none", overflow: "hidden", background: "none",
    "z-index": "2147483647", ...WHOLE,
  };
  const FRAME = {
    position: "fixed", display: "none", "box-sizing": "border-box", "pointer-events": "none",
    border: `2px solid ${MARK}`, background: "rgba(76, 141, 255, 0.14)", "border-radius": "2px",
    // Seen on any ground, one as blue as the mark too.
    "box-shadow": "0 0 0 2px #ffffff, 0 0 0 3px rgba(0, 0, 0, 0.35)",
  };
  const frameAt = (frame, [x, y, w, h]) =>
    style(frame, { left: `${x}px`, top: `${y}px`, width: `${w}px`, height: `${h}px` });
  // Behind a dialog that keeps the rest of the page from being clicked, the layer would be too.
  // An older WebKit knows neither, and has the layer over all but such a dialog.
  const put = (host) => {
    const dialogs = host.showPopover ? document.querySelectorAll("dialog:modal") : [];
    (dialogs[dialogs.length - 1] ?? document.documentElement).append(host);
    host.showPopover?.();
  };

  if (act === "box") {
    return JSON.stringify(kept.el?.isConnected ? boxOf(kept.el) : null);
  }
  kept.unmark?.();
  if (act === "mark") {
    const el = kept.el;
    if (!el?.isConnected) return "null";
    const host = document.createElement("div");
    const frame = document.createElement("div");
    // Every press goes through it to the page.
    style(host, { ...HOST, "pointer-events": "none" }, "important");
    style(frame, { ...FRAME, display: "block" });
    host.popover = "manual";
    host.attachShadow({ mode: "closed" }).append(frame);
    const show = () => {
      if (!el.isConnected || !host.isConnected) return kept.unmark?.();
      frameAt(frame, boxOf(el));
    };
    const steady = setInterval(show, 250);
    for (const kind of ["scroll", "resize"]) addEventListener(kind, show, true);
    kept.unmark = () => {
      kept.unmark = null;
      clearInterval(steady);
      for (const kind of ["scroll", "resize"]) removeEventListener(kind, show, true);
      host.remove();
    };
    try {
      put(host);
      show();
    } catch {
      kept.unmark?.();
    }
    return "null";
  }
  kept.end?.();
  kept.el = null;
  if (act !== "pick") return "null";

  // A name some tool made up: long, with digits in it that count nothing.
  const generated = (name) =>
    name.includes(":") ||
    name
      .split(/[-_]+/)
      .some((part) => part.length >= 6 && /\d/.test(part) && (/\d[a-z]/i.test(part) || /^[0-9a-f]+$/i.test(part)));
  const idOf = (el) => {
    const id = attr(el, "id");
    return id && !generated(id) ? id : null;
  };
  const classesOf = (el) => [...el.classList].filter((name) => !generated(name));

  // What matches `el` and nothing else below `root`.
  const selectorIn = (el, root) => {
    const parts = [];
    for (let at = el; at; at = at.parentElement) {
      const id = idOf(at) && "#" + CSS.escape(idOf(at));
      if (id && root.querySelectorAll(id).length === 1) {
        return [id, ...parts].join(" > ");
      }
      let part = CSS.escape(at.localName);
      part += classesOf(at).slice(0, 2).map((name) => "." + CSS.escape(name)).join("");
      const around = [...(at.parentNode?.children ?? [])];
      if (around.some((other) => other !== at && other.matches(part))) {
        const alike = around.filter((other) => other.localName === at.localName);
        part += `:nth-of-type(${alike.indexOf(at) + 1})`;
      }
      parts.unshift(part);
      if (root.querySelectorAll(parts.join(" > ")).length === 1) break;
    }
    return parts.join(" > ");
  };
  const selectorOf = (el) => {
    const root = el.getRootNode();
    const own = selectorIn(el, root);
    return root.host ? `${selectorOf(root.host)} >>> ${own}` : own;
  };

  const parentOf = (el) => el.parentElement ?? el.getRootNode().host ?? frameOf(el);
  const pathOf = (el) => {
    const path = [];
    for (let at = parentOf(el); at && path.length < 8; at = parentOf(at)) {
      if (at.localName === "body" || at.localName === "html") continue;
      const own = idOf(at) ? "#" + idOf(at) : (classesOf(at)[0] ?? "") && "." + classesOf(at)[0];
      path.unshift((at.localName + own).slice(0, 60));
    }
    return path;
  };

  const NAMED = /^(a|button|h[1-6]|label|legend|option|summary|td|th|caption|figcaption|dt)$/;
  const NAMED_ROLE = /^(button|link|tab|menuitem.*|option|heading|checkbox|radio|switch|treeitem|cell|columnheader|rowheader|tooltip)$/;
  const pressed = (el) => /^(button|submit|reset)$/i.test(attr(el, "type") ?? "");
  const roleOf = (el) => flat(attr(el, "role")).split(" ")[0].toLowerCase();
  const textOf = (el) => some(el instanceof view(el).HTMLElement ? el.innerText : el.textContent);
  const nameOf = (el) => {
    const byId = (id) => el.getRootNode().getElementById?.(id)?.textContent ?? "";
    const labels = flat(attr(el, "aria-labelledby")).split(" ").filter(Boolean).map(byId);
    const own = NAMED.test(el.localName) || NAMED_ROLE.test(roleOf(el));
    const names = [
      () => labels.join(" "),
      () => attr(el, "aria-label"),
      () => attr(el, "alt"),
      () => [...(el.labels ?? [])].map((label) => label.textContent).join(" "),
      () => (el.localName === "input" && pressed(el) ? el.value : ""),
      () => (own ? textOf(el) : ""),
      () => attr(el, "title"),
      () => attr(el, "placeholder"),
    ];
    for (const name of names) {
      if (some(name())) return some(name());
    }
    return "";
  };

  const isSecret = (name) => {
    const bare = name.replace(/[-_]/g, "").toLowerCase();
    return (
      secret.whole.includes(bare) ||
      secret.parts.some((part) => bare.includes(part)) ||
      secret.starts.some((start) => bare.startsWith(start))
    );
  };
  // An attribute as the HTML has it: no address keeps its query, its fragment or a login.
  const valueOf = (el, name, value) => {
    if (isSecret(name)) return "";
    if (el.localName === "meta" && name === "content" && isSecret(attr(el, "name") ?? "")) return "";
    let text = value
      .replace(/data:([\w.+-]+\/[\w.+-]+)?[^\s"')]*/gi, (whole, kind) => (kind ? `data:${kind}` : whole))
      .replace(/(:\/\/)[^\s/@"']*@/g, "$1")
      .replace(/(https?:\/\/[^\s?#"'<>]*)[?#][^\s"'<>]*/gi, "$1");
    const address = /^(href|src|srcset|action|formaction|poster|cite|data|ping|xlink:href)$/.test(name);
    if (address && !/^#[^=]*$/.test(text)) text = text.replace(/[?#][^\s]*/g, "");
    return text.length > VALUE_MAX ? text.slice(0, VALUE_MAX) + "\u2026" : text;
  };
  const VOID = /^(area|base|br|col|embed|hr|img|input|link|meta|source|track|wbr)$/;
  const UNREAD = /^(script|style|noscript|template)$/;
  // Written by hand, not as a copy of the element: a copy would run what the page made of it.
  const htmlOf = (picked) => {
    let out = "";
    const add = (text) => {
      if (out.length < HTML_MAX + 1) out += text;
    };
    const escaped = (text) => text.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;");
    const write = (node) => {
      if (out.length > HTML_MAX) return;
      if (node.nodeType === Node.TEXT_NODE) {
        add(escaped(node.data.slice(0, HTML_MAX)).replace(/[^\S\n]*\n\s*/g, "\n").replace(/[^\S\n]+/g, " "));
      }
      if (node.nodeType !== Node.ELEMENT_NODE || UNREAD.test(node.localName)) return;
      const tag = node.localName;
      const kind = (attr(node, "type") ?? "").toLowerCase();
      add(`<${tag}`);
      if (tag === "input" && /^(hidden|password)$/.test(kind)) return add(` type="${kind}">`);
      for (const { name, value } of node.attributes) {
        if (/^(on.*|nonce|srcdoc)$/i.test(name)) continue;
        if (tag === "input" && name === "value" && !pressed(node)) continue;
        const text = valueOf(node, name, value).replace(/&/g, "&amp;").replace(/"/g, "&quot;");
        add(text ? ` ${name}="${text}"` : ` ${name}`);
      }
      add(">");
      if (VOID.test(tag)) return;
      if (tag !== "textarea") for (const child of node.childNodes) write(child);
      add(`</${tag}>`);
    };
    write(picked);
    return [out.slice(0, HTML_MAX), out.length > HTML_MAX];
  };

  // Each with what it is where nobody set it.
  const PLAIN = {
    display: [], position: ["static"], width: ["auto"], height: ["auto"], margin: ["0px"],
    padding: ["0px"], gap: ["normal"], "flex-direction": ["row"], "align-items": ["normal"],
    "justify-content": ["normal"], "grid-template-columns": ["none"], color: [],
    "background-color": ["rgba(0, 0, 0, 0)"], border: [], "border-radius": ["0px"],
    "box-shadow": ["none"], "font-family": [], "font-size": [], "font-weight": [],
    "line-height": ["normal"], "z-index": ["auto"], opacity: ["1"], overflow: ["visible"],
  };
  const stylesOf = (el) => {
    const all = view(el).getComputedStyle(el);
    const styles = {};
    for (const [name, plain] of Object.entries(PLAIN)) {
      const value = all.getPropertyValue(name);
      const none = name === "border" && value.startsWith("0px");
      if (value && !none && !plain.includes(value)) styles[name] = value.slice(0, 1000);
    }
    return styles;
  };

  // Where in it the click was, from 0 to 1.
  const spotOn = (el, place) => {
    const [x, y, w, h] = boxOf(el);
    const part = (at, from, all) => (all > 0 ? Math.min(Math.max((at - from) / all, 0), 1) : 0.5);
    return place ? [part(place[0], x, w), part(place[1], y, h)] : [0.5, 0.5];
  };
  const read = (el, place) => {
    const [html, htmlCut] = htmlOf(el);
    const frames = [];
    for (let frame = frameOf(el); frame; frame = frameOf(frame)) frames.unshift(selectorOf(frame));
    return {
      title: document.title.slice(0, 1000),
      tag: el.localName,
      role: roleOf(el),
      name: nameOf(el),
      text: textOf(el),
      selector: selectorOf(el),
      path: pathOf(el),
      frame: frames.join(" >>> ") || null,
      html,
      htmlCut,
      styles: stylesOf(el),
      rect: boxOf(el),
      spot: spotOn(el, place),
      view: [innerWidth, innerHeight],
    };
  };

  return new Promise((resolve) => {
    const host = document.createElement("div");
    const layer = document.createElement("div");
    const frame = document.createElement("div");
    const label = document.createElement("div");
    style(host, HOST, "important");
    style(layer, { ...WHOLE, cursor: "crosshair" });
    style(frame, FRAME);
    style(label, {
      position: "fixed", display: "none", "box-sizing": "border-box", "pointer-events": "none",
      "max-width": "min(420px, 100vw)", overflow: "hidden", "white-space": "nowrap",
      "text-overflow": "ellipsis", padding: "3px 7px", "border-radius": "4px", color: "#ffffff",
      background: "#1d2026", font: "12px/16px system-ui, sans-serif",
    });
    host.popover = "manual";
    host.attachShadow({ mode: "closed" }).append(layer, frame, label);

    let at = null; // the framed element
    let below = null; // the one under the pointer
    let went = []; // the ones Up came from
    let pointer = null;
    let lost = 0;
    let over = false;

    const gone = () => {
      if (over) return;
      lost += 1;
      if (lost > 3) return finish("false");
      try {
        put(host);
      } catch {
        finish("false");
      }
    };
    const watch = new MutationObserver(() => host.isConnected || gone());

    // The element at a place, into open shadow roots and frames of the page's own origin.
    const under = (x, y) => {
      let root = document;
      let found = null;
      for (let depth = 0; depth < 30; depth += 1) {
        const own = [host, globalThis.trunkrNotes?.host];
        const inside = (el) => !own.includes(el) && (root === document || el.getRootNode() === root);
        const next = root.elementsFromPoint(x, y).find(inside);
        if (!next || next === found) break;
        found = next;
        if (found.shadowRoot) {
          root = found.shadowRoot;
        } else if (/^i?frame$/.test(found.localName) && found.contentDocument?.documentElement) {
          const box = found.getBoundingClientRect();
          x -= box.left + found.clientLeft;
          y -= box.top + found.clientTop;
          root = found.contentDocument;
        } else {
          break;
        }
      }
      return found;
    };

    const show = () => {
      if (!at?.isConnected) at = null;
      for (const el of [frame, label]) el.style.display = at ? "block" : "none";
      if (!at) return;
      const [x, y, w, h] = boxOf(at);
      frameAt(frame, [x, y, w, h]);
      const name = nameOf(at).slice(0, 60);
      const word = roleOf(at) || at.localName;
      const own = idOf(at) ? `#${idOf(at)}` : classesOf(at)[0] ? `.${classesOf(at)[0]}` : "";
      const size = `${Math.round(w)} \u00d7 ${Math.round(h)}`;
      label.textContent = `${name ? `${word} "${name}"` : word + own}  ${size}`;
      const { width, height } = label.getBoundingClientRect();
      const top = y >= height + 4 ? y - height - 4 : Math.min(y + h + 4, innerHeight - height);
      const left = Math.min(Math.max(x, 0), innerWidth - width);
      style(label, { left: `${Math.max(left, 0)}px`, top: `${Math.max(top, 0)}px` });
    };
    const aim = () => {
      const found = pointer && under(...pointer);
      if (found && found !== below) {
        [below, at, went] = [found, found, []];
      }
      show();
    };

    // The layer has the wheel, so what scrolls under it is scrolled for the user.
    const scroll = (e) => {
      const line = e.deltaMode === 1 ? 24 : e.deltaMode === 2 ? innerHeight : 1;
      const [dx, dy] = [e.deltaX * line, e.deltaY * line];
      for (let el = under(e.clientX, e.clientY); el; el = parentOf(el)) {
        const page = el === el.ownerDocument.scrollingElement;
        const { overflowX, overflowY } = view(el).getComputedStyle(el);
        const goes = (how) => (page ? how !== "hidden" : /auto|scroll/.test(how));
        const [x, y] = [el.scrollLeft, el.scrollTop];
        el.scrollBy({
          left: goes(overflowX) ? dx : 0,
          top: goes(overflowY) ? dy : 0,
          behavior: "instant",
        });
        if (el.scrollLeft !== x || el.scrollTop !== y) break;
      }
      aim();
    };

    const take = (place) => {
      if (!at?.isConnected) return;
      let answer = "false";
      try {
        const picked = at;
        close();
        answer = JSON.stringify(read(picked, place));
        kept.el = picked;
      } catch {
        // An element that cannot be read is none.
      }
      // Without the layer and its frame, for the picture.
      const drawn = () => finish(answer);
      requestAnimationFrame(() => requestAnimationFrame(drawn));
      setTimeout(drawn, 250);
    };

    const onPointer = (e) => {
      if (!e.isTrusted) return;
      e.stopImmediatePropagation();
      if (e.type === "wheel") {
        e.preventDefault();
        return scroll(e);
      }
      if (e.cancelable) e.preventDefault();
      if (e.clientX !== undefined) pointer = [e.clientX, e.clientY];
      if (e.type === "pointermove") aim();
      if (e.type === "click" && e.button === 0) {
        const pin = globalThis.trunkrNotes?.pinAt?.(e.clientX, e.clientY) ?? null;
        if (pin !== null) return finish(JSON.stringify({ pin }));
        if (!at) aim();
        take(pointer);
      }
    };
    const onKey = (e) => {
      const keys = ["ArrowUp", "ArrowDown", "Enter", "Escape"];
      if (!e.isTrusted || !keys.includes(e.key) || e.ctrlKey || e.altKey || e.metaKey) return;
      e.preventDefault();
      e.stopImmediatePropagation();
      if (e.type !== "keydown") return;
      if (e.key === "Escape") return finish("null");
      if (e.key === "Enter") return e.repeat || take();
      if (!at) {
        at = below = document.body;
      } else if (e.key === "ArrowUp" && parentOf(at)) {
        went.push(at);
        at = parentOf(at);
      } else if (e.key === "ArrowDown") {
        at = went.pop() ?? at.firstElementChild ?? at;
      }
      show();
    };
    const KEYS = ["keydown", "keypress", "keyup"];
    const POINTER = [
      "pointermove", "pointerdown", "pointerup", "pointercancel", "mousemove", "mousedown", "mouseup",
      "click", "dblclick", "auxclick", "contextmenu", "touchstart", "touchmove", "touchend", "wheel",
    ];

    let steady = 0;
    let end = 0;
    const close = () => {
      over = true;
      watch.disconnect();
      clearInterval(steady);
      clearTimeout(end);
      for (const key of KEYS) removeEventListener(key, onKey, true);
      host.remove();
    };
    const finish = (answer) => {
      if (!over) close();
      if (kept.end === stop) kept.end = null;
      resolve(answer);
    };
    const stop = () => finish("null");
    kept.end = stop;
    for (const event of POINTER) layer.addEventListener(event, onPointer, { passive: false });
    for (const key of KEYS) addEventListener(key, onKey, true);
    host.addEventListener("toggle", (e) => e.newState === "closed" && host.isConnected && gone());
    try {
      put(host);
      watch.observe(document, { childList: true, subtree: true });
    } catch {
      return finish("false");
    }
    // A frame has keys of its own: the layer's window takes them back.
    if (/^i?frame$/.test(document.activeElement?.localName ?? "")) document.activeElement.blur();
    steady = setInterval(show, 250);
    end = setTimeout(stop, ENDS_AFTER);
  });
})
