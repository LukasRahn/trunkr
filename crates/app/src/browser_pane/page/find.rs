//! "Find on page" by the engine: every match marked, one of them shown, and how many there are.

use std::cell::RefCell;
use std::rc::Rc;

use webview2_com::Microsoft::Web::WebView2::Win32::*;
use webview2_com::{
    FindActiveMatchIndexChangedEventHandler, FindMatchCountChangedEventHandler,
    FindStartCompletedHandler,
};
use windows::core::{HSTRING, Interface};

use crate::browser_pane::guard::{Guard, PageEvent};

pub(super) struct Finder {
    find: ICoreWebView2Find,
    env: ICoreWebView2Environment15,
    /// What it looks for; empty: nothing.
    text: RefCell<String>,
}

impl Finder {
    /// `None` with a runtime that does not have it yet.
    pub fn new(
        env: &ICoreWebView2Environment,
        webview: &ICoreWebView2,
        guard: &Rc<Guard>,
    ) -> Option<Finder> {
        let env = env.cast().ok()?;
        let find = unsafe { webview.cast::<ICoreWebView2_28>().ok()?.Find().ok()? };
        let tell = guard.clone();
        let count = move |find: Option<ICoreWebView2Find>| {
            if let Some(find) = find {
                let (mut at, mut of) = (0, 0);
                unsafe {
                    find.ActiveMatchIndex(&mut at)?;
                    find.MatchCount(&mut of)?;
                }
                let whole = |n: i32| usize::try_from(n).unwrap_or_default();
                tell.send(PageEvent::Found { at: whole(at), of: whole(of) });
            }
            Ok(())
        };
        let (matches, active) = (count.clone(), count);
        let matches =
            FindMatchCountChangedEventHandler::create(Box::new(move |find, _| matches(find)));
        let active =
            FindActiveMatchIndexChangedEventHandler::create(Box::new(move |find, _| active(find)));
        let mut token = 0;
        unsafe {
            find.add_MatchCountChanged(&matches, &mut token).ok()?;
            find.add_ActiveMatchIndexChanged(&active, &mut token).ok()?;
        }
        Some(Finder { find, env, text: RefCell::default() })
    }

    /// The next match of `text`, or the one before; the first of another text.
    pub fn find(&self, text: &str, forward: bool) -> windows::core::Result<()> {
        unsafe {
            if *self.text.borrow() == text {
                return if forward { self.find.FindNext() } else { self.find.FindPrevious() };
            }
            let options = self.env.CreateFindOptions()?;
            options.SetFindTerm(&HSTRING::from(text))?;
            options.SetIsCaseSensitive(false)?;
            options.SetShouldMatchWord(false)?;
            options.SetShouldHighlightAllMatches(true)?;
            options.SetSuppressDefaultFindDialog(true)?;
            self.end()?;
            *self.text.borrow_mut() = text.to_owned();
            let begun = FindStartCompletedHandler::create(Box::new(|_| Ok(())));
            self.find.Start(&options, &begun)
        }
    }

    pub fn end(&self) -> windows::core::Result<()> {
        if self.text.take().is_empty() {
            return Ok(());
        }
        unsafe { self.find.Stop() }
    }
}
