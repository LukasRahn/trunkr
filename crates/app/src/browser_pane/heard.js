// Hears what goes wrong in a page, from a world of the app's own: it gets the page's events, not
// its variables, so the page can neither see nor call it. It tells nobody; the app reads its lines
// when an agent asks for them (`webkit.rs`).
(function () {
  "use strict";
  const LINES = 100;
  const heard = (globalThis.trunkrHeard = []);

  const say = (what, place) => {
    heard.push(`error: ${what}`.trim().slice(0, 1000) + (place ? ` (${place})`.slice(0, 1000) : ""));
    if (heard.length > LINES) heard.shift();
  };
  const text = (thrown) => {
    try {
      const message = thrown?.message;
      return message === undefined ? String(thrown) : `${thrown.name}: ${message}`;
    } catch {
      return "";
    }
  };

  // Caught on its way down: the event of a file that did not load comes up no further.
  addEventListener(
    "error",
    (e) => {
      const from = e.target;
      if (from?.localName) {
        say(`Failed to load <${from.localName}>`, from.currentSrc || from.src || from.href);
      } else {
        say(e.message || "Uncaught error", e.filename && `${e.filename}:${e.lineno}:${e.colno}`);
      }
    },
    true,
  );
  addEventListener("unhandledrejection", (e) => say(`Uncaught (in promise) ${text(e.reason)}`), true);
})();
