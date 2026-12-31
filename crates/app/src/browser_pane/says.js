// The app's part in a page an agent wrote, once that is open in a pane. It runs in a world of its own:
// it shares the page's elements, not its variables, so the page can neither read nor call it. The app
// hears nothing but the value it ends with, always a text:
//   "hear"  the next thing the user does here for the app, once they do: an answer they click on
//           (`data-say`), a click on a note's pin, Esc; "null" once somebody else asks
//   "took"  marks the button with number `arg` as the one that was taken
//   "now"   how far the page is scrolled, how wide it is, and whether the user wrote something on it
//   "place" scrolls to `arg`, and ends once that is drawn
//   "look"  gives the page the style sheet `arg`
// Only a click the engine calls the user's counts. What a page can make up (`submit`, `change`) is not
// listened to for an answer.
(function (act, arg) {
  "use strict";
  const MOST = 1000;
  const QUEUE = 20;
  const kept = (globalThis.trunkrSays ??= { queue: [], buttons: new Map(), count: 0, wrote: false });
  // By the prototypes: a form's fields can be called as its own properties are.
  const attr = (el, name) => Element.prototype.getAttribute.call(el, name);
  const has = (el, name) => Element.prototype.hasAttribute.call(el, name);
  const of = (kind, name, el) => Object.getOwnPropertyDescriptor(kind.prototype, name).get.call(el);
  const rest = (ms) => new Promise((done) => setTimeout(done, ms));

  if (act === "took") {
    for (const el of document.querySelectorAll("[data-taken]")) el.removeAttribute("data-taken");
    kept.buttons.get(arg)?.setAttribute("data-taken", "");
    return "null";
  }
  if (act === "now") {
    return JSON.stringify({ place: [scrollX, scrollY], wide: innerWidth, wrote: kept.wrote });
  }
  if (act === "place") {
    const frame = () => Promise.race([new Promise((done) => requestAnimationFrame(done)), rest(100)]);
    return (async () => {
      // What the page draws by itself may not be there yet, and with it the height.
      for (let n = 0; n < 10; n += 1) {
        scrollTo({ left: arg[0], top: arg[1], behavior: "instant" });
        await frame();
        if (Math.abs(scrollY - arg[1]) < 2) break;
        await rest(30);
      }
      await frame();
      return "null";
    })();
  }
  if (act === "look") {
    const sheet = document.querySelector("style");
    if (sheet && sheet.textContent !== arg) sheet.textContent = arg;
    return "null";
  }
  if (act !== "hear") return "null";

  const tell = (what) => {
    const text = JSON.stringify(what);
    if (kept.tell) return kept.tell(text);
    if (kept.queue.length < QUEUE) kept.queue.push(text);
  };
  kept.say = tell;

  // The named fields of a form as the user filled them in; a password stays where it is.
  const fieldsOf = (form) => {
    const all = new Map();
    for (const field of [...of(HTMLFormElement, "elements", form)].slice(0, 200)) {
      const name = attr(field, "name");
      const kind = (field.type ?? "").toLowerCase();
      if (!name || field.disabled) continue;
      if (/^(password|hidden|file|submit|button|reset|image|fieldset|output)$/.test(kind)) continue;
      let value;
      if (kind === "checkbox" || kind === "radio") {
        if (!field.checked) continue;
        value = has(field, "value") ? field.value : "yes";
      } else if (kind.startsWith("select")) {
        value = [...field.selectedOptions].map((one) => one.value || one.textContent).join(" + ");
      } else {
        value = field.value;
      }
      value = String(value ?? "").slice(0, MOST);
      if (value) all.set(name, all.has(name) ? `${all.get(name)} + ${value}`.slice(0, MOST) : value);
    }
    return [...all];
  };
  const wordsOf = (el, button) =>
    (attr(el, "data-say")?.trim() || button.innerText || button.value || "").slice(0, MOST);

  const answerOf = (e) => {
    const from = e.composedPath()[0];
    const el = from instanceof Element ? from : from?.parentElement;
    const own = el?.closest("[data-say]");
    if (own && !(own instanceof HTMLFormElement)) {
      if (own.disabled || own.closest("[inert]")) return;
      return { button: own, say: wordsOf(own, own), fields: [] };
    }
    // Of a form it is the button that sends it, by a click or by the Enter in one of its fields.
    const button = el?.closest("button, input");
    if (!button || !/^(submit|image)$/.test(button.type) || button.disabled) return;
    const form = button.form;
    if (!form || !has(form, "data-say")) return;
    const check = HTMLFormElement.prototype.checkValidity;
    if (!has(form, "novalidate") && !button.formNoValidate && !check.call(form)) return;
    return { button, say: wordsOf(form, button), fields: fieldsOf(form) };
  };

  if (!kept.on) {
    kept.on = true;
    addEventListener(
      "click",
      (e) => {
        if (!e.isTrusted || e.button !== 0) return;
        let answer;
        try {
          answer = answerOf(e);
        } catch {
          // An element that cannot be read says nothing.
        }
        if (!answer) return;
        const number = (kept.count += 1);
        kept.buttons.set(number, answer.button);
        for (const old of kept.buttons.keys()) if (old <= number - QUEUE) kept.buttons.delete(old);
        // What they wrote goes along, so another version may come.
        if (answer.fields.length) kept.wrote = false;
        tell({ say: answer.say, fields: answer.fields, button: number, mouse: e.detail > 0 });
      },
      true,
    );
    // An answer goes to the app, so the page stays where it is.
    addEventListener("submit", (e) => {
      const its = e.target instanceof HTMLFormElement && has(e.target, "data-say");
      if (its || (e.submitter && has(e.submitter, "data-say"))) e.preventDefault();
    }, true);
    addEventListener("input", (e) => e.isTrusted && (kept.wrote = true), true);
    addEventListener("keydown", (e) => {
      const bare = !e.ctrlKey && !e.altKey && !e.shiftKey && !e.metaKey && !e.isComposing;
      if (e.key !== "Escape" || !e.isTrusted || e.repeat || !bare || e.defaultPrevented) return;
      // It closes what is open on the page first.
      let open = document.fullscreenElement ?? document.querySelector("dialog[open]");
      try {
        open ??= document.querySelector('[popover]:not([popover="manual"]):popover-open');
      } catch {
        // An older engine has none of those.
      }
      if (!open) tell({ escape: true });
    });
  }
  kept.tell?.("null");
  return new Promise((resolve) => {
    const next = kept.queue.shift();
    if (next) return resolve(next);
    kept.tell = (text) => {
      kept.tell = null;
      resolve(text);
    };
  });
})
