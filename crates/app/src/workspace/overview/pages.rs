//! What a web page showed last, for its tile: taken as it loaded and as the user steps back from it.
//! In memory alone, and gone with the pane. An agent's page that was not on screen since the start has
//! the small picture of the list of pages instead.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{App, Context, FutureExt as _, RenderImage, Task};
use image::imageops::{self, FilterType};
use trunkr_core::layout::PaneId;

use crate::browser_pane::own_file;
use crate::page_tiles;
use crate::workspace::Workspace;

/// How wide a kept picture is at most, and how high for its width: a tile shows the top of a page.
const WIDE: u32 = 960;
const SHAPE: f32 = 0.6;
/// How long after its load a page is taken: it paints itself first.
const PAINTED: Duration = Duration::from_millis(900);
/// A page that gives none by then gives none.
const WAIT: Duration = Duration::from_secs(3);
/// How long the step back waits for the picture of what it steps back from.
pub(super) const PATIENCE: Duration = Duration::from_millis(180);

struct Kept {
    picture: Arc<RenderImage>,
    /// The page's address then: another page's picture is none of this one.
    url: String,
    at: Instant,
}

/// The pictures there are, and those that are being taken.
#[derive(Default)]
pub(in crate::workspace) struct Pictures {
    kept: HashMap<PaneId, Kept>,
    /// The page each was last asked of: one that gives none is not asked again and again.
    asked: HashMap<PaneId, (String, Task<()>)>,
}

impl Pictures {
    pub(super) fn of(&self, pane: PaneId, url: &str) -> Option<Arc<RenderImage>> {
        self.kept.get(&pane).filter(|kept| kept.url == url).map(|kept| kept.picture.clone())
    }
}

/// The top of `png` as gpui draws it, no wider than [`WIDE`].
fn drawn(png: &[u8]) -> Option<Arc<RenderImage>> {
    let picture = image::load_from_memory_with_format(png, image::ImageFormat::Png).ok()?;
    let mut picture = picture.into_rgba8();
    let (wide, high) = picture.dimensions();
    let shown = ((wide as f32 * SHAPE) as u32).clamp(1, high.max(1));
    picture = imageops::crop_imm(&picture, 0, 0, wide, shown).to_image();
    let high = shown;
    if wide > WIDE {
        let high = (u64::from(high) * u64::from(WIDE) / u64::from(wide)).max(1) as u32;
        picture = imageops::resize(&picture, WIDE, high, FilterType::Triangle);
    }
    picture.pixels_mut().for_each(|pixel| pixel.0.swap(0, 2));
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(picture)])))
}

impl Workspace {
    /// Browser pane `pane` changed: the page in it is taken once it has loaded, if it is not kept.
    pub(in crate::workspace) fn page_changed(&mut self, pane: PaneId, cx: &mut Context<Self>) {
        let url = self.page_address(pane, cx);
        let pictures = &self.overview.pictures;
        let known = pictures.kept.get(&pane).is_some_and(|kept| kept.url == url)
            || pictures.asked.get(&pane).is_some_and(|(asked, _)| *asked == url);
        let there = || self.browser_view_of(pane).is_some_and(|view| view.read(cx).is_to_see());
        if url.is_empty() || known || !there() {
            return;
        }
        let task = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PAINTED).await;
            match this.update(cx, |ws, cx| ws.picture_page(pane, cx)) {
                Ok(Some(taken)) => taken.await,
                // It is not on screen any more: it is asked once it is there again.
                Ok(None) => {
                    let _ = this.update(cx, |ws, _| ws.overview.pictures.asked.remove(&pane));
                }
                Err(_) => {}
            }
        });
        self.overview.pictures.asked.insert(pane, (url, task));
    }

    /// Takes the page in browser pane `pane` as it shows now. `None`: it is not on screen.
    pub(super) fn picture_page(
        &mut self,
        pane: PaneId,
        cx: &mut Context<Self>,
    ) -> Option<Task<()>> {
        let view = self.browser_view_of(pane)?;
        let shot = view.read(cx).picture_now()?;
        let url = self.page_address(pane, cx);
        Some(cx.spawn(async move |this, cx| {
            let png = shot.with_timeout(WAIT, cx.background_executor()).await;
            let Some(png) = png.ok().flatten().flatten() else { return };
            let picture = cx.background_executor().spawn(async move { drawn(&png) }).await;
            let _ = this.update(cx, |ws, cx| {
                // The pane is gone, or on another page by now.
                let Some(picture) = picture.filter(|_| ws.page_address(pane, cx) == url) else {
                    return;
                };
                let kept = Kept { picture, url, at: Instant::now() };
                let before = ws.overview.pictures.kept.insert(pane, kept);
                let_go(before, cx);
            });
        }))
    }

    /// The pictures of the pages on screen among `drawn`, taken now but for those that are of this
    /// moment. Empty: there is nothing to wait for.
    pub(super) fn take_pages(&mut self, cx: &mut Context<Self>) -> Vec<Task<()>> {
        let fresh = |ws: &Self, pane| {
            let kept = ws.overview.pictures.kept.get(&pane);
            kept.is_some_and(|kept| kept.at.elapsed() < Duration::from_millis(400))
        };
        let shown: Vec<PaneId> = self.on_screen.to_vec();
        let pages = shown.into_iter().filter(|&pane| self.is_browser(pane) && !fresh(self, pane));
        pages
            .collect::<Vec<_>>()
            .into_iter()
            .filter_map(|pane| self.picture_page(pane, cx))
            .collect()
    }

    /// An agent's page that was not on screen yet shows the picture the list of pages keeps of it.
    pub(super) fn stand_in_pages(&mut self, cx: &mut Context<Self>) {
        let Some(data) = crate::config::data_dir(cx) else { return };
        let panes = (0..self.tabs.count()).flat_map(|index| self.panes_in_tab(index));
        let kept = &self.overview.pictures.kept;
        let bare = panes.filter(|pane| self.is_browser(*pane) && !kept.contains_key(pane));
        let pages: Vec<(PaneId, String, String)> = bare
            .filter_map(|pane| {
                let url = self.page_address(pane, cx);
                let file = own_file(&url, cx)?;
                Some((pane, url, file))
            })
            .collect();
        if pages.is_empty() {
            return;
        }
        cx.spawn(async move |this, cx| {
            let read = cx.background_executor().spawn(async move {
                let its = pages.into_iter().filter_map(|(pane, url, file)| {
                    Some((pane, url, page_tiles::kept(&data, &file)?))
                });
                its.collect::<Vec<_>>()
            });
            let read = read.await;
            let _ = this.update(cx, |ws, cx| {
                for (pane, url, picture) in read {
                    // Its own may have come by now.
                    if ws.page_address(pane, cx) == url {
                        let kept = || Kept { picture, url, at: Instant::now() };
                        ws.overview.pictures.kept.entry(pane).or_insert_with(kept);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Those of panes that are closed go. Asked with every frame.
    pub(in crate::workspace) fn prune_pages(&mut self, cx: &mut Context<Self>) {
        let Pictures { kept, asked } = &self.overview.pictures;
        let gone = |pane: &&PaneId| !self.is_browser(**pane);
        let gone: Vec<PaneId> = kept.keys().chain(asked.keys()).filter(gone).copied().collect();
        for pane in gone {
            self.overview.pictures.asked.remove(&pane);
            let_go(self.overview.pictures.kept.remove(&pane), cx);
        }
    }
}

fn let_go(kept: Option<Kept>, cx: &mut App) {
    if let Some(Kept { picture, .. }) = kept {
        cx.defer(move |cx| cx.drop_image(picture, None));
    }
}
