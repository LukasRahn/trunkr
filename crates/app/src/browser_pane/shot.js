// Makes a page ready for its picture, from a world of the app's own, and says how much of it there
// is: `high` in CSS pixels, `right` for what goes on beyond its right edge (so many columns of a
// table, 0 for anything else), `empty` where nothing shows. A page can have its own say in all of
// it: it is the page's word.
(async () => {
  const page = document.documentElement;
  const rest = (ms) => new Promise((done) => setTimeout(done, ms));
  // It gets its whole width, and what is folded away for a click stands there.
  page.dataset.still = "";
  const style = document.createElement("style");
  style.textContent = "*{scrollbar-width:none!important;caret-color:transparent!important}";
  document.head?.append(style);
  await Promise.race([document.fonts.ready, rest(1000)]);

  // What it draws as it loads is drawn once nothing changes any more; it has two seconds.
  const begun = performance.now();
  let last = begun;
  const watch = new MutationObserver(() => (last = performance.now()));
  watch.observe(document, { subtree: true, childList: true, attributes: true, characterData: true });
  while (performance.now() - last < 200 && performance.now() - begun < 2000) await rest(40);
  watch.disconnect();
  // What moves in is where it ends.
  for (const one of document.getAnimations()) {
    try {
      one.finish();
    } catch {}
  }
  // A field that takes the keys by itself scrolls to where it is, and shows a frame.
  document.activeElement?.blur();
  scrollTo({ top: 0, left: 0, behavior: "instant" });

  const all = [...(document.body?.querySelectorAll("*") ?? [])].slice(0, 3000);
  const drawn = (canvas) => {
    try {
      const pen = canvas.getContext("2d");
      if (!pen || !canvas.width || !canvas.height) return !pen;
      return pen.getImageData(0, 0, canvas.width, canvas.height).data.some(Boolean);
    } catch {
      return true;
    }
  };
  const seen = (el) => {
    const at = el.getBoundingClientRect();
    if (at.width < 1 || at.height < 1) return false;
    const its = getComputedStyle(el);
    if (its.visibility !== "visible" || its.opacity === "0") return false;
    if (el.localName === "canvas") return drawn(el);
    if (/^(img|svg|video|input|button|select|textarea|meter|progress|hr|iframe|audio)$/.test(el.localName)) return true;
    if ([...el.childNodes].some((node) => node.nodeType === 3 && node.data.trim())) return true;
    const ground = !/^rgba\(.*, 0\)$|^transparent$/.test(its.backgroundColor) || its.backgroundImage !== "none";
    const edge = ["Top", "Right", "Bottom", "Left"].some((side) => parseFloat(its[`border${side}Width`]) > 0);
    return ground || edge || its.boxShadow !== "none";
  };
  const bare = [...(document.body?.childNodes ?? [])].some((node) => node.nodeType === 3 && node.data.trim());

  const over = page.scrollWidth - page.clientWidth > 1;
  let right = over ? 0 : null;
  for (const el of all) {
    if (el.scrollWidth - el.clientWidth < 5 || !/auto|scroll/.test(getComputedStyle(el).overflowX)) continue;
    const edge = el.getBoundingClientRect().left + el.clientLeft + el.clientWidth;
    const cells = [...((el.matches("table") ? el : el.querySelector("table"))?.rows[0]?.cells ?? [])];
    right ||= cells.filter((cell) => cell.getBoundingClientRect().right > edge + 4).length;
    const fade = "linear-gradient(to left, transparent, #000 64px)";
    el.style.setProperty("mask-image", fade, "important");
    el.style.setProperty("-webkit-mask-image", fade, "important");
  }
  if (over) {
    // Nothing of the page itself: what stands on its edge goes into the ground there.
    const clear = /^rgba\(.*, 0\)$|^transparent$/;
    const grounds = [document.body, page].filter(Boolean).map((el) => getComputedStyle(el).backgroundColor);
    const ground = grounds.find((colour) => !clear.test(colour)) ?? "Canvas";
    const edge = document.createElement("div");
    const at = "all:initial;position:fixed;top:0;right:0;bottom:0;width:64px;z-index:2147483647;";
    edge.style.cssText = `${at}background:linear-gradient(to right,transparent,${ground})`;
    page.append(edge);
  }
  const high = page.scrollHeight > page.clientHeight ? page.scrollHeight : page.getBoundingClientRect().height;
  return JSON.stringify({ high: Math.ceil(high), right, empty: !bare && !all.some(seen) });
})()
