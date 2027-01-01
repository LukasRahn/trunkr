// The app's own part of a page: tabs, charts from a table, tables that scroll by themselves, and a
// text that can be read on whatever ground the page has. It tells nobody anything, and without it
// all of the page still stands there.
(() => {
"use strict";
const root = document.documentElement;
const all = (what, of = document) => [...of.querySelectorAll(what)];
const make = (name, more = {}, of) => {
  const el = document.createElement(name);
  Object.assign(el, more);
  of?.append(el);
  return el;
};

// ---- tabs ----------------------------------------------------------------------------------------

const tabs = (box) => {
  const parts = [...box.children].filter((part) => part.title);
  if (box.dataset.on !== undefined || parts.length < 2) return;
  const bar = make("div", { role: "tablist" });
  bar.dataset.bar = "";
  const show = (at, focus) => {
    parts.forEach((part, i) => part.toggleAttribute("data-shown", i === at));
    all("button", bar).forEach((button, i) => {
      button.ariaSelected = String(i === at);
      button.tabIndex = i === at ? 0 : -1;
      if (focus && i === at) button.focus();
    });
    settle();
  };
  parts.forEach((part, i) => {
    // As a title it would stand under the pointer all over the part.
    part.dataset.title = part.title;
    part.removeAttribute("title");
    part.role = "tabpanel";
    const button = make("button", { type: "button", role: "tab", textContent: part.dataset.title }, bar);
    button.onclick = () => show(i);
  });
  bar.onkeydown = (e) => {
    const by = { ArrowRight: 1, ArrowLeft: -1 }[e.key];
    const now = parts.findIndex((part) => part.hasAttribute("data-shown"));
    if (by) show((now + by + parts.length) % parts.length, true);
  };
  box.prepend(bar);
  box.dataset.on = "";
  show(0);
};

// ---- numbers -------------------------------------------------------------------------------------

const NONE = /^(|[-\u2013\u2014?]|n\/?a)$/i;
const TIMES = { k: 1e3, K: 1e3, M: 1e6, B: 1e9, bn: 1e9, T: 1e12 };

// Whether the dots in `texts` stand between thousands (1.240.000): always three digits behind one, and
// something that is no decimal. A time has decimals.
const grouped = (texts) => {
  const dots = texts.filter((text) => /\d\.\d/.test(text));
  if (!dots.length || !dots.every((text) => /(^|\D)[1-9]\d{0,2}(\.\d{3})+(?![.,]?\d)/.test(text))) return false;
  if (texts.some((text) => /\d,\d/.test(text) || /\d\s?[mn\u00b5]?s\b/i.test(text))) return false;
  return dots.length < texts.filter((text) => /\d/.test(text)).length || dots.some((text) => /\d{2}\.|\.\d{3}\.|[\u20ac$\u00a3]|EUR/.test(text));
};

// The numbers in `texts` with what stands around them, or nothing where one is none.
const numbers = (texts) => {
  // Where a comma stands before the last digits, a dot stands between the thousands.
  const comma = texts.some((text) => /\d,\d{1,2}(\D|$)/.test(text)) && !texts.some((t) => /,\d{3}\./.test(t)) || grouped(texts);
  const read = texts.map((text) => {
    if (NONE.test(text)) return { value: null };
    const parts = /^([^\d.,\-\u2212+]*)([-\u2212+]?)\s*([^\d.,\-\u2212+]*)(\d[\d.,'\u2019\u00a0\u202f ]*|[.,]\d+)(.*)$/.exec(text);
    if (!parts || /\d/.test(parts[5])) return;
    const [, before, sign, mark, digits, after] = parts;
    let plain = digits.replace(/['\u2019\u00a0\u202f ]/g, "");
    plain = comma ? plain.replace(/\./g, "").replace(",", ".") : plain.replace(/,/g, "");
    const value = Number(plain);
    if (!Number.isFinite(value)) return;
    const minus = sign && sign !== "+" ? -1 : 1;
    return { value: value * minus, before: (before + mark).trimStart(), after: (/ $/.test(digits) ? " " : "") + after.trimEnd(), text: text.replace(/-(?=\W*\d)/, "\u2212") };
  });
  if (read.includes(undefined) || read.every((one) => one.value === null)) return;
  for (const one of read) {
    const [word, ...rest] = one.after?.trim().split(" ") ?? [];
    if (!TIMES[word]) continue;
    one.value *= TIMES[word];
    one.after = rest.length ? ` ${rest.join(" ")}` : "";
  }
  read.comma = comma;
  return read;
};

const words = (cell) => (cell?.textContent ?? "").replace(/\s+/g, " ").trim();

// A column of numbers stands at its right.
const aligned = new WeakSet();
const align = (table) => {
  if (aligned.has(table) || table.rows.length < 3 || table.rows.length > 2000) return;
  aligned.add(table);
  const rows = [...table.rows].map((row) => [...row.cells]);
  if (rows.some((row) => row.length !== rows[0].length || row.some((cell) => cell.colSpan + cell.rowSpan > 2))) return;
  const head = rows[0].every((cell) => cell.localName === "th") ? 1 : 0;
  for (let i = 1; i < rows[0].length; i++) {
    if (numbers(rows.slice(head).map((row) => words(row[i])))) rows.forEach((row) => (row[i].dataset.number = ""));
  }
};

// ---- charts --------------------------------------------------------------------------------------

const MOST = 6;
const HIGH = 200;
const LINE = 16;
const pen = document.createElement("canvas").getContext("2d");
const svg = (name, more, of) => {
  const el = document.createElementNS("http://www.w3.org/2000/svg", name);
  for (const [key, value] of Object.entries(more)) key === "text" ? (el.textContent = value) : el.setAttribute(key, value);
  of?.append(el);
  return el;
};
const wide = (text) => pen.measureText(text).width;
const cut = (text, room) => {
  if (wide(text) <= room) return text;
  while (text && wide(text + "\u2026") > room) text = text.slice(0, -1);
  return text.trimEnd() + "\u2026";
};

// What `table` says; nothing where that is no chart.
const read = (table) => {
  const rows = [...table.rows].map((row) => [...row.cells].map(words)).filter((row) => row.some(Boolean));
  const names = rows.shift()?.slice(1) ?? [];
  if (!rows.length || rows.length > 400 || names.length < 1 || names.length > MOST) return;
  const series = names.map((name, i) => ({ name, colour: `var(--c${i + 1})`, all: numbers(rows.map((row) => row[i + 1] ?? "")) }));
  if (series.some((one) => !one.all)) return;
  const values = series.flatMap((one) => one.all).filter((one) => one.value !== null);
  // An axis speaks of one thing: what stands around a number shows there where it is always the same.
  const same = (key) => (new Set(values.map((one) => one[key])).size === 1 ? values[0][key] : "");
  return { labels: rows.map((row) => row[0]), series, values: values.map((one) => one.value), before: same("before"), after: same("after"), k: rows.flat().some((text) => /\dk/.test(text)) ? "k" : "K", tongue: series.some((one) => one.all.comma) ? "de" : "en", title: words(table.caption) };
};

// Round numbers from `low` to `high`, about `n` of them.
const ticks = (low, high, n) => {
  const rough = (high - low || 1) / n;
  const ten = 10 ** Math.floor(Math.log10(rough));
  const step = [1, 2, 2.5, 5, 10].map((by) => by * ten).find((by) => by >= rough * 0.999);
  const from = Math.floor(low / step + 1e-9) * step;
  const out = [];
  for (let at = from; out.length < 20; at += step) {
    out.push(Number(at.toPrecision(12)));
    if (at >= high - step * 1e-9) break;
  }
  return out;
};
const short = (value, most, k, tongue) => {
  const [by, mark] = most >= 1e9 ? [1e9, "B"] : most >= 1e6 ? [1e6, "M"] : most >= 1e4 ? [1e3, k] : [1, ""];
  return (value / by).toLocaleString(tongue, { maximumFractionDigits: 2 }).replace("-", "\u2212") + (value ? mark : "");
};

// A box that is round at its end and square where it begins.
const bar = (x, y, w, h, side) => {
  const r = Math.min(4, side === "top" || side === "foot" ? Math.min(h, w / 2) : Math.min(w, h / 2));
  const [a, b, c, d] = { top: [r, r, 0, 0], foot: [0, 0, r, r], right: [0, r, r, 0], left: [r, 0, 0, r] }[side];
  const arc = (r, x, y) => (r ? `a${r} ${r} 0 0 1 ${x} ${y}` : "");
  return `M${x + a} ${y}h${w - a - b}${arc(b, b, b)}v${h - b - c}${arc(c, -c, c)}h${-(w - c - d)}${arc(d, -d, -d)}v${-(h - d - a)}${arc(a, a, -a)}z`;
};

const draw = (table, kind) => {
  const it = read(table);
  if (!it) return;
  const box = make("figure", { className: "own-chart" });
  if (it.title) make("figcaption", { textContent: it.title }, box);
  table.after(box);
  const room = Math.floor(box.clientWidth);
  if (room < 120) return void box.remove();
  pen.font = `12px ${getComputedStyle(box).fontFamily}`;
  const most = Math.max(...it.values, 0), least = Math.min(...it.values, 0);
  const n = it.labels.length, many = it.series.length > 1;
  const names = it.series.map((one) => wide(one.name));
  const widest = Math.max(...it.labels.map(wide));
  const texts = it.series.map((one) => one.all.map((cell) => cell.text ?? ""));
  const spots = [];
  const canvas = svg("svg", { role: "img", "aria-label": it.title || it.series.map((one) => one.name).join(", ") });
  const label = (x, y, text, more) => svg("text", { x, y, text, ...more }, canvas);
  const rule = (x1, y1, x2, y2, colour = "var(--line)") => svg("line", { x1, y1, x2, y2, stroke: colour, "stroke-width": 1 }, canvas);
  const said = (value, top) => it.before + short(value, top, it.k, it.tongue) + it.after;
  let keys = many, high;

  const upright = () => {
    // Where every bar has its number there is no need for an axis.
    const each = !many && Math.max(...texts[0].map(wide)) + 6 <= (room - 4) / n;
    const steps = ticks(least, most, 4);
    const [low, top] = each ? [least, most || 1] : [steps[0], steps.at(-1)];
    const foot = each && least < 0 ? HIGH - 18 : HIGH;
    const left = each ? 0 : Math.max(...steps.map((step) => wide(said(step, top)))) + 10;
    const gap = (room - left) / n;
    if (widest + 8 > gap && widest > 24) return false;
    high = HIGH + 30;
    const y = (value) => 16 + (foot - 16) * (1 - (value - low) / (top - low));
    if (!each) for (const step of steps) {
      rule(left, y(step), room, y(step));
      label(left - 8, y(step) + 4, said(step, top), { "text-anchor": "end" });
    }
    const thick = Math.max(2, Math.min(many ? 28 : n < 5 ? 56 : 40, (gap * 0.72) / it.series.length - (many ? 2 : 0)));
    const group = it.series.length * (thick + 2) - 2;
    const skip = Math.ceil((widest + 8) / gap);
    it.labels.forEach((name, i) => {
      const middle = left + gap * (i + 0.5);
      it.series.forEach((one, k) => {
        const value = one.all[i].value;
        if (value === null) return;
        const at = Math.round(middle - group / 2 + k * (thick + 2)), end = y(value), base = y(0);
        const tall = Math.max(Math.abs(end - base), 1);
        svg("path", { d: bar(at, Math.min(end, base), Math.round(thick), tall, value < 0 ? "foot" : "top"), fill: one.colour }, canvas);
        if (each) label(middle, value < 0 ? end + 14 : end - 6, texts[k][i], { "text-anchor": "middle", class: "said" });
      });
      if (i % skip === 0) label(middle, high - 6, name, { "text-anchor": "middle" });
      spots.push([left + gap * i, 0, gap, HIGH + 8]);
    });
    rule(left, y(0), room, y(0), "var(--dim)");
    return true;
  };

  const lying = () => {
    const left = Math.min(widest, room * 0.36) + 10;
    const side = Math.max(...texts.flat().map(wide)) + 8;
    const minus = least < 0 ? side : 0;
    const thick = many ? 14 : 18, row = it.series.length * (thick + 2) + (many ? 14 : 12);
    const x = (value) => left + minus + ((room - left - side - minus) * (value - least)) / (most - least || 1);
    high = n * row;
    it.labels.forEach((name, i) => {
      const y = i * row + (many ? 6 : 5);
      label(0, y + (it.series.length * (thick + 2) - 2) / 2 + 4, cut(name, left - 10));
      it.series.forEach((one, k) => {
        const value = one.all[i].value;
        if (value === null) return;
        const at = y + k * (thick + 2), long = Math.max(Math.abs(x(value) - x(0)), 1);
        svg("path", { d: bar(Math.min(x(value), x(0)), at, long, thick, value < 0 ? "left" : "right"), fill: one.colour }, canvas);
        label(value < 0 ? x(value) - 6 : x(value) + 6, at + thick / 2 + 4, texts[k][i], { class: "said", "text-anchor": value < 0 ? "end" : "start" });
      });
      spots.push([0, i * row, room, row]);
    });
    if (least < 0) rule(x(0), 0, x(0), high, "var(--dim)");
    return true;
  };

  const lines = () => {
    const flat = Math.min(...it.values) > Math.max(...it.values) * 0.6 && Math.min(...it.values) > 0;
    const steps = ticks(flat ? Math.min(...it.values) : least, Math.max(...it.values), 4);
    const low = steps[0], top = steps.at(-1);
    const left = Math.max(...steps.map((step) => wide(said(step, top)))) + 10;
    const y = (value) => 8 + (HIGH - 8) * (1 - (value - low) / (top - low || 1));
    const ends = it.series.map((one) => one.all.findLast((cell) => cell.value !== null).value).map(y).sort((a, b) => a - b);
    const apart = ends.every((end, i) => !i || end - ends[i - 1] >= LINE);
    // Named at their ends the lines need no list of names.
    const named = many && apart && Math.max(...names) + 14 < room * 0.24 && it.series.every((one) => one.all.at(-1).value !== null);
    keys = many && !named;
    const right = named ? Math.max(...names) + 14 : Math.min(wide(it.labels.at(-1)) / 2, 24) + 4;
    const step = (room - left - right - 8) / Math.max(n - 1, 1);
    const x = (i) => left + 8 + (n === 1 ? (room - left - right) / 2 : i * step);
    high = HIGH + 28;
    for (const at of steps) {
      rule(left, y(at), room - (named ? right - 8 : 0), y(at));
      label(left - 8, y(at) + 4, said(at, top), { "text-anchor": "end" });
    }
    const skip = Math.max(1, Math.ceil((widest + 14) / Math.max(step, 0.1)));
    it.labels.forEach((name, i) => {
      if (i % skip === 0) label(x(i), high - 6, name, { "text-anchor": n > 1 && i === 0 && wide(name) / 2 > left + 8 ? "start" : "middle" });
      spots.push([x(i) - step / 2, 0, step || room, HIGH + 8, x(i)]);
    });
    it.series.forEach((one) => {
      let path = "", pen = "M", from = null, last = null;
      one.all.forEach(({ value }, i) => {
        if (value === null) return void (pen = "M");
        path += `${pen}${x(i).toFixed(1)} ${y(value).toFixed(1)}`;
        pen = "L";
        from ??= i;
        last = i;
      });
      const whole = one.all.slice(from, last + 1).every((cell) => cell.value !== null);
      if (!many && whole && last > from) svg("path", { d: `${path}L${x(last)} ${y(low)}L${x(from)} ${y(low)}z`, fill: one.colour, "fill-opacity": 0.1 }, canvas);
      svg("path", { d: path, fill: "none", stroke: one.colour, "stroke-width": 2, "stroke-linejoin": "round", "stroke-linecap": "round" }, canvas);
      one.all.forEach(({ value }, i) => {
        if (value === null || (n > 14 && i !== last)) return;
        svg("circle", { cx: x(i), cy: y(value), r: 4.5, fill: one.colour, stroke: "var(--bg)", "stroke-width": 2 }, canvas);
      });
      if (named) label(x(last) + 12, y(one.all[last].value) + 4, one.name, { class: "said" });
    });
    return true;
  };

  if (kind === "lines") lines();
  else if (!upright()) {
    canvas.replaceChildren();
    spots.length = 0;
    lying();
  }
  if (keys) {
    const list = make("div", { className: "keys" }, box);
    for (const one of it.series) make("span", { textContent: one.name }, list).style.setProperty("--its", one.colour);
  }
  for (const [key, value] of Object.entries({ viewBox: `0 0 ${room} ${high}`, width: room, height: high })) canvas.setAttribute(key, value);
  box.append(canvas);
  if (kind === "lines" || many) hover(box, canvas, it, spots, texts, high);
  return box;
};

// What stands under the pointer, in the words of the table.
const hover = (box, canvas, it, spots, texts, high) => {
  const tip = make("div", { className: "tip", hidden: true }, box);
  const mark = svg("line", { y1: 0, y2: HIGH, stroke: "var(--dim)", "stroke-width": 1, visibility: "hidden" });
  canvas.prepend(mark);
  let shown = -1;
  const leaves = () => {
    shown = -1;
    tip.hidden = true;
    mark.setAttribute("visibility", "hidden");
  };
  canvas.onpointerleave = leaves;
  canvas.onpointermove = (e) => {
    const at = canvas.getBoundingClientRect(), by = at.width / canvas.viewBox.baseVal.width || 1;
    const [x, y] = [(e.clientX - at.left) / by, (e.clientY - at.top) / by];
    const now = spots.findIndex(([left, top, w, h]) => x >= left && x < left + w && y >= top && y < top + h);
    if (now < 0) return leaves();
    if (now !== shown) {
      shown = now;
      tip.replaceChildren(make("b", { textContent: it.labels[now] }));
      it.series.forEach((one, k) => {
        if (one.all[now].value === null) return;
        const row = make("div", {}, tip), name = make("span", {}, row);
        make("i", {}, name).style.setProperty("--its", one.colour);
        name.append(one.name);
        make("span", { textContent: texts[k][now] }, row);
      });
      tip.hidden = false;
      const line = spots[now][4];
      if (line !== undefined) {
        mark.setAttribute("x1", line);
        mark.setAttribute("x2", line);
        mark.setAttribute("visibility", "visible");
      }
    }
    const own = box.getBoundingClientRect();
    const left = e.clientX - own.left, over = left + 16 + tip.offsetWidth > own.width;
    tip.style.transform = `translate(${Math.max(0, over ? left - 16 - tip.offsetWidth : left + 16)}px, ${Math.max(0, e.clientY - own.top - tip.offsetHeight - 12)}px)`;
  };
};

const charts = new WeakMap();
const chart = (table) => {
  const kind = table.dataset.chart;
  const state = `${kind} ${table.parentElement?.clientWidth} ${words(table)}`;
  const had = charts.get(table);
  if (had?.state === state && (!had.box || had.box.isConnected)) return;
  had?.box?.remove();
  let box;
  try {
    table.removeAttribute("data-drawn");
    box = ["bars", "lines"].includes(kind) ? draw(table, kind) : null;
  } catch {
    all(".own-chart", table.parentElement).filter((one) => one.previousElementSibling === table).forEach((one) => one.remove());
  }
  table.toggleAttribute("data-drawn", !!box);
  charts.set(table, { state, box });
};

// ---- room and ground -----------------------------------------------------------------------------

let rooms = new WeakMap();
const roomy = (table) => {
  const around = getComputedStyle(table.parentElement);
  const room = table.parentElement.clientWidth - parseFloat(around.paddingLeft) - parseFloat(around.paddingRight);
  // Measured only for another width or other words: whoever reads on its right stays there.
  const state = `${room} ${table.textContent.length}`;
  if (room <= 0 || rooms.get(table) === state) return;
  rooms.set(table, state);
  const at = table.scrollLeft;
  table.removeAttribute("data-wide");
  if (table.offsetWidth <= room + 1) return;
  table.dataset.wide = "";
  // It scrolls now, so no short word has to break any more.
  if (table.rows.length <= 400) {
    for (const row of table.rows) for (const cell of row.cells) cell.toggleAttribute("data-short", words(cell).length <= 24);
  }
  table.scrollLeft = at;
};

const light = ([r, g, b]) => {
  const part = (c) => ((c /= 255) <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4);
  return 0.2126 * part(r) + 0.7152 * part(g) + 0.0722 * part(b);
};
// The colours a style names, but for those one looks through.
const colours = (text) => [...text.matchAll(/rgba?\(([^)]+)\)/g)].map((m) => m[1].split(/[ ,/]+/).map(Number)).filter(([, , , a = 1]) => a > 0.5);
const reads = (a, b) => (Math.max(a, b) + 0.05) / (Math.min(a, b) + 0.05);

const plain = (colour) => ((pen.fillStyle = colour), pen.fillStyle);
let theme;
const themes = (colour) => {
  const its = getComputedStyle(root);
  theme ??= ["bg", "card", "active", "accent", "good", "warn", "bad"].map((name) => plain(its.getPropertyValue(`--${name}`)));
  return theme.includes(plain(`rgb(${colour.slice(0, 3)})`));
};

// Text the page gives no colour has the theme's: on a ground of the page's own it takes the colours
// that are read there.
const owns = new Map();
const ground = (el) => {
  const style = getComputedStyle(el);
  const own = colours(style.backgroundColor);
  const under = own.length ? own : colours(style.backgroundImage);
  if (!under.length) return;
  const it = under.map(light).reduce((a, b) => a + b) / under.length;
  const now = style.colorScheme.includes("light") ? "light" : "dark";
  const text = light(colours(style.color)[0] ?? [128, 128, 128]);
  const clear = it > 0.45 ? "light" : it < 0.12 ? "dark" : reads(it, text) < 3 ? (it > 0.18 ? "light" : "dark") : now;
  if (clear !== now) el.dataset.ground = clear;
  // The theme's own ground changes with it on paper, and the page's does not.
  else if (!under.every(themes)) owns.set(el, clear);
};

// ---- when ----------------------------------------------------------------------------------------

let seen = new WeakSet();
const settle = () => {
  all("table[data-chart]").forEach(chart);
  all("table:not([data-drawn])").slice(0, 200).forEach(roomy);
};
const look = () => {
  all(".tabs").forEach(tabs);
  all("table:not([data-chart])").slice(0, 200).forEach(align);
  settle();
  const grounds = [root, ...all("body, body *").slice(0, 3000)].filter((el) => !seen.has(el) && !el.ownerSVGElement);
  grounds.forEach((el) => (seen.add(el), ground(el)));
};

let waits = 0, width = 0;
const soon = () => {
  waits ||= setTimeout(() => {
    waits = 0;
    look();
    watch.takeRecords();
  }, 60);
};
const watch = new MutationObserver(soon);
// The app gives an open page another look by writing over its sheet.
const sheet = new MutationObserver(() => {
  theme = undefined;
  seen = new WeakSet();
  rooms = new WeakMap();
  owns.clear();
  all("[data-ground]").forEach((el) => el.removeAttribute("data-ground"));
  look();
  watch.takeRecords();
});
document.addEventListener("DOMContentLoaded", () => {
  look();
  watch.observe(document.body, { childList: true, subtree: true, characterData: true });
  watch.takeRecords();
  sheet.observe(document.querySelector("style"), { childList: true });
  new ResizeObserver(() => {
    if (width !== (width = root.clientWidth)) requestAnimationFrame(settle);
  }).observe(root);
});
document.fonts?.ready.then(() => {
  rooms = new WeakMap();
  settle();
});
// In a picture and on paper nothing is folded away: what was hidden has no width until then.
new MutationObserver(settle).observe(root, { attributes: true, attributeFilter: ["data-still"] });
let folded = [];
let at = 0;
addEventListener("beforeprint", () => {
  at = scrollY;
  owns.forEach((ground, el) => (el.dataset.ground = ground));
  (folded = all("details:not([open])")).forEach((one) => (one.open = true));
  root.dataset.still = "";
  settle();
});
addEventListener("afterprint", () => {
  owns.forEach((_, el) => el.removeAttribute("data-ground"));
  folded.splice(0).forEach((one) => (one.open = false));
  root.removeAttribute("data-still");
  scrollTo({ top: at, behavior: "instant" });
});
})();
