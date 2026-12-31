//! A page as something to take along: a picture of all of it, or a PDF as its print sheet has it.
//! Either is made as the pictures in a chat are ([`super::shot`]), out of sight by an engine that
//! reaches nothing, though here the user asked for it. Only where [`shot::TAKES`].

use std::path::PathBuf;

use super::shot;

/// What [`make`] is asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Picture,
    Pdf,
}

/// The page of `file` as `kind`; the turn is over then. `None`: it could not be made. Whether a
/// picture ends before the page does stands beside it.
#[cfg(any(test, not(all(page, windows))))]
pub async fn make(
    _turn: shot::Turn,
    file: PathBuf,
    kind: Kind,
    cx: &mut gpui::AsyncWindowContext,
) -> Option<(Vec<u8>, bool)> {
    #[cfg(test)]
    return cx.update(|_, cx| tests::Fake::make(file, kind, cx)).ok()?;
    #[cfg(not(test))]
    {
        let _ = (file, kind, cx);
        None
    }
}

#[cfg(all(page, windows, not(test)))]
pub use real::make;

#[cfg(all(page, windows))]
pub(super) mod real {
    use async_channel::Receiver;
    use gpui::{Bounds, Pixels, point, px, size};

    use super::super::guard::PageEvent;
    use super::super::page::Page;
    use super::super::{physical, pick};
    use super::shot::{AWAY, DRAWN, FIRST, HAS_WIDTH, READY, Site, ask, measured, until};
    use super::*;

    /// How wide the page is laid out: as in a chat, or as wide as it needs where something of it
    /// goes on to the right then, up to the other. And so high at most. In CSS pixels.
    const WIDE: [f32; 2] = [780.0, 2048.0];
    const HIGHEST: f32 = 4096.0;
    /// So many pixels for one of CSS.
    const FINE: f64 = 2.0;
    /// What it draws as it loads is drawn, and its fonts are there. The page itself says what of it
    /// changes for paper.
    const STILL: &str = "(async () => {
        const rest = (ms) => new Promise((done) => setTimeout(done, ms));
        await Promise.race([document.fonts.ready, rest(1000)]);
        const begun = performance.now();
        let last = begun;
        const watch = new MutationObserver(() => (last = performance.now()));
        watch.observe(document, { subtree: true, childList: true, attributes: true, characterData: true });
        while (performance.now() - last < 200 && performance.now() - begun < 2000) await rest(40);
        watch.disconnect();
        for (const one of document.getAnimations()) try { one.finish(); } catch {}
        return '';
    })()";

    /// How much wider it would have to be to show what goes on to the right.
    const MORE: &str = "(() => {
        const page = document.documentElement;
        let more = page.scrollWidth - page.clientWidth;
        for (const el of [...document.querySelectorAll('body *')].slice(0, 3000)) {
            if (/auto|scroll/.test(getComputedStyle(el).overflowX)) more = Math.max(more, el.scrollWidth - el.clientWidth);
        }
        return String(Math.ceil(more));
    })()";
    /// The sheet keeps a page as narrow as one reads (`body` in `sheet.css`): here it gets all the
    /// room there is.
    const ROOM: &str = "(() => {
        const body = document.body, side = document.documentElement.clientWidth / 2 - 480;
        const its = parseFloat(getComputedStyle(body).paddingLeft);
        if (side > 16 && Math.abs(its - side) < 1) body.style.paddingInline = '16px';
        return '';
    })()";

    #[cfg(not(test))]
    pub async fn make(
        _turn: shot::Turn,
        file: PathBuf,
        kind: Kind,
        cx: &mut gpui::AsyncWindowContext,
    ) -> Option<(Vec<u8>, bool)> {
        use gpui::{AppContext as _, FutureExt as _};
        /// How long a page may take, once the engine is there.
        const WAIT: std::time::Duration = std::time::Duration::from_secs(25);
        let site = cx.background_spawn(async move { Site::of(&file) }).await?;
        let (page, events, scale) = cx.update(shot::open).ok()??;
        let clock = cx.background_executor().clone();
        let starts = shot::started(&events).with_timeout(shot::START, &clock).await;
        starts
            .inspect_err(|_| log::warn!("a page to take along: the engine did not start"))
            .ok()??;
        let made = steps(&page, &events, &site, kind, scale).with_timeout(WAIT, &clock).await;
        made.inspect_err(|_| log::warn!("a page to take along: it took too long")).ok()?
    }

    /// The way to it once the engine is there; `scale` is the window's.
    pub async fn steps(
        page: &Page,
        events: &Receiver<PageEvent>,
        site: &Site,
        kind: Kind,
        scale: f32,
    ) -> Option<(Vec<u8>, bool)> {
        let place = |wide: f32, high: f32| {
            let at: Bounds<Pixels> =
                Bounds::new(point(px(AWAY / scale), px(0.0)), size(px(wide), px(high)));
            page.place(Some((physical(at, scale), 1.0)), true, &[]);
        };
        let load = async |wide: f32| {
            place(wide, FIRST);
            page.navigate(&site.server.url_of(&site.name), site.server.zone());
            until(events, |e| matches!(e, PageEvent::Loaded(Ok(())))).await?;
            ask(page, &HAS_WIDTH.replace("WIDE", &wide.to_string())).await
        };
        page.mute(true);
        let (done, bytes) = pick::answer();
        if kind == Kind::Pdf {
            load(WIDE[0]).await?;
            ask(page, STILL).await?;
            page.pdf(done);
            return Some((bytes.await??, false));
        }
        let mut wide = WIDE[0];
        load(wide).await?;
        let (mut whole, mut around) = measured(&ask(page, READY).await?)?;
        if around.right.is_some() {
            // The page can have its own say in that, too.
            let more = ask(page, MORE).await?.parse().ok().filter(|more: &f32| more.is_finite());
            let more = more.unwrap_or_default();
            wide = (wide + more).clamp(wide, WIDE[1]).ceil();
            load(wide).await?;
            ask(page, ROOM).await?;
            (whole, around) = measured(&ask(page, READY).await?)?;
        }
        let high = whole.clamp(24.0, HIGHEST);
        place(wide, high);
        let more = ask(page, &DRAWN.replace("HIGH", &high.to_string())).await? == "more";
        page.whole(FINE / f64::from(scale), done);
        Some((bytes.await??, whole > HIGHEST || more || around.right.is_some()))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Makes them in a test: what was asked for, and whether it comes to anything.
    #[derive(Default)]
    pub(crate) struct Fake {
        pub asked: Vec<(PathBuf, Kind)>,
        pub fails: bool,
        pub cut: bool,
    }

    impl gpui::Global for Fake {}

    impl Fake {
        pub(super) fn make(
            file: PathBuf,
            kind: Kind,
            cx: &mut gpui::App,
        ) -> Option<(Vec<u8>, bool)> {
            let fake = cx.default_global::<Fake>();
            fake.asked.push((file, kind));
            let mut png = std::io::Cursor::new(Vec::new());
            let page = image::RgbImage::from_pixel(4, 4, image::Rgb([200, 30, 30]));
            page.write_to(&mut png, image::ImageFormat::Png).ok()?;
            let made = if kind == Kind::Pdf { b"%PDF-1".to_vec() } else { png.into_inner() };
            (!fake.fails).then_some((made, fake.cut))
        }
    }
}
