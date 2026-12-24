//! Which password of the OS keystore a data folder's secrets are under, off Windows. The item had
//! the app's former name once: an install that still has only that one gets a second one of the
//! same bytes under today's name, and the old one stays. An item is never written over and never
//! deleted, and a keystore that does not answer (locked, denied, none there) ends the question for
//! this run with nothing created: a second password beside an unseen first one would leave every
//! secret sealed under a lost key.
//!
//! What a data folder is sealed under is told by its [`CHECK_FILE`], a known text sealed with the
//! password in use: where the two items differ, the one that opens it is the right one.

use crate::{SecretsError, Zeroizing};

/// In the data folder: [`CHECK_TEXT`] sealed with the password in use.
#[cfg_attr(windows, allow(dead_code))]
pub(crate) const CHECK_FILE: &str = "keystore-check";
#[cfg_attr(windows, allow(dead_code))]
pub(crate) const CHECK_TEXT: &str = "the password this folder's secrets are sealed with";

type Password = Zeroizing<String>;

/// The keystore's two items. A read answers `None` when none shows: a locked keystore may hide it.
pub(crate) trait Items {
    /// The password under today's name.
    fn new_item(&self) -> Result<Option<Password>, SecretsError>;
    /// The one under the former name.
    fn old_item(&self) -> Result<Option<Password>, SecretsError>;
    /// Opens where an item is made, which may prompt; from then on a read shows all there is.
    fn unlock(&self) -> Result<(), SecretsError>;
    /// Stores `password` under today's name unless something is there already, and answers what the
    /// keystore then reads back.
    fn create(&self, password: Password) -> Result<Password, SecretsError>;
}

/// The password to use. `opens`: whether one opens the data folder's check, which none does where
/// there is no check. `create`: the item under today's name may be made, with `fresh` where there
/// is none at all; else that is `NoKey`.
pub(crate) fn choose(
    items: &dyn Items,
    opens: &dyn Fn(&str) -> bool,
    create: bool,
    fresh: impl FnOnce() -> Password,
) -> Result<Password, SecretsError> {
    if let Some(there) = stored(items, opens, create)? {
        return Ok(there);
    }
    if !create {
        return Err(SecretsError::NoKey);
    }
    // One that only a locked keystore hid is found now, not made a second time.
    items.unlock()?;
    match stored(items, opens, create)? {
        Some(there) => Ok(there),
        None => items.create(fresh()),
    }
}

/// The password among those there, copied to today's name where only the old item has it.
fn stored(
    items: &dyn Items,
    opens: &dyn Fn(&str) -> bool,
    create: bool,
) -> Result<Option<Password>, SecretsError> {
    if let Some(new) = items.new_item()? {
        // The usual start: the old item is not even asked for, which may prompt.
        if opens(&new) {
            return Ok(Some(new));
        }
        return Ok(Some(match items.old_item()? {
            Some(old) if old != new => old,
            _ => new,
        }));
    }
    let Some(old) = items.old_item()? else { return Ok(None) };
    if create {
        // The old item serves either way: the next start finds the copy, or tries again.
        match items.create(old.clone()) {
            Ok(copy) if copy == old => {}
            Ok(_) => {
                log::warn!("the keystore's new item holds another password: the old one stays")
            }
            Err(e) => log::warn!("the keystore's item was not copied to its new name: {e}"),
        }
    }
    Ok(Some(old))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    type Item = Result<Option<&'static str>, ()>;

    /// A keystore whose items are there, missing (`Ok(None)`) or refused (`Err`).
    struct Store {
        new: RefCell<Result<Option<String>, ()>>,
        old: Item,
        /// Something else gets in before the item is made; or the keystore takes none.
        create: Item,
        asked_old: Cell<bool>,
        created: Cell<usize>,
        /// Locked, it shows no item; `Err`: its unlock is refused.
        locked: Cell<Result<bool, ()>>,
    }

    fn store(new: Item, old: Item) -> Store {
        let new = RefCell::new(new.map(|p| p.map(Into::into)));
        let (asked_old, created) = (Cell::new(false), Cell::new(0));
        Store { new, old, create: Ok(None), asked_old, created, locked: Cell::new(Ok(false)) }
    }

    impl Items for Store {
        fn new_item(&self) -> Result<Option<Password>, SecretsError> {
            if self.locked.get() != Ok(false) {
                return Ok(None);
            }
            let new = self.new.borrow().clone();
            new.map(|p| p.map(Zeroizing::new)).map_err(|()| SecretsError::KeyUnreadable)
        }
        fn old_item(&self) -> Result<Option<Password>, SecretsError> {
            if self.locked.get() != Ok(false) {
                return Ok(None);
            }
            self.asked_old.set(true);
            let old = self.old.map(|p| p.map(|p| Zeroizing::new(p.to_owned())));
            old.map_err(|()| SecretsError::KeyUnreadable)
        }
        fn unlock(&self) -> Result<(), SecretsError> {
            self.locked.get().map_err(|()| SecretsError::NoKeystore)?;
            self.locked.set(Ok(false));
            Ok(())
        }
        fn create(&self, password: Password) -> Result<Password, SecretsError> {
            assert_eq!(self.locked.get(), Ok(false));
            assert_eq!(*self.new.borrow(), Ok(None), "an item was written over");
            let there = self.create.map_err(|()| SecretsError::NoKeystore)?;
            let stored = there.map_or_else(|| password.to_string(), Into::into);
            *self.new.borrow_mut() = Ok(Some(stored.clone()));
            self.created.set(self.created.get() + 1);
            Ok(Zeroizing::new(stored))
        }
    }

    /// The answer, with the check sealed under `check`.
    fn start(store: &Store, check: Option<&str>, create: bool) -> Result<String, SecretsError> {
        let opens = |p: &str| check == Some(p);
        choose(store, &opens, create, || Zeroizing::new("fresh".into())).map(|p| p.to_string())
    }

    #[test]
    fn a_new_computer_gets_one_item_and_a_read_makes_none() {
        let s = store(Ok(None), Ok(None));
        assert!(matches!(start(&s, None, false), Err(SecretsError::NoKey)));
        assert_eq!(s.created.get(), 0);
        assert_eq!(start(&s, None, true).unwrap(), "fresh");
        assert_eq!(start(&s, Some("fresh"), true).unwrap(), "fresh");
        assert_eq!(s.created.get(), 1);
    }

    #[test]
    fn an_older_installs_password_is_copied_once() {
        let s = store(Ok(None), Ok(Some("older")));
        // A read alone copies nothing.
        assert_eq!(start(&s, None, false).unwrap(), "older");
        assert_eq!(s.created.get(), 0);
        assert_eq!(start(&s, None, true).unwrap(), "older");
        assert_eq!(*s.new.borrow(), Ok(Some("older".into())));
        // From then on the new one alone is read, and the older app's item no longer asked for.
        s.asked_old.set(false);
        assert_eq!(start(&s, Some("older"), true).unwrap(), "older");
        assert!(!s.asked_old.get());
        assert_eq!(s.created.get(), 1);
    }

    #[test]
    fn a_copy_that_failed_or_differs_keeps_the_old_password_in_use() {
        let s = Store { create: Err(()), ..store(Ok(None), Ok(Some("older"))) };
        assert_eq!(start(&s, None, true).unwrap(), "older");
        assert_eq!(*s.new.borrow(), Ok(None));
        // Another program's got in first: it stays, and the next starts still take the old one,
        // with the check or without.
        let s = Store { create: Ok(Some("other")), ..store(Ok(None), Ok(Some("older"))) };
        assert_eq!(start(&s, None, true).unwrap(), "older");
        assert_eq!(*s.new.borrow(), Ok(Some("other".into())));
        assert_eq!(start(&s, Some("older"), true).unwrap(), "older");
        assert_eq!(start(&s, None, true).unwrap(), "older");
        assert_eq!(s.created.get(), 1);
    }

    #[test]
    fn of_two_items_the_one_that_opens_the_check_is_used() {
        let s = store(Ok(Some("newer")), Ok(Some("older")));
        assert_eq!(start(&s, Some("newer"), true).unwrap(), "newer");
        assert_eq!(start(&s, Some("older"), true).unwrap(), "older");
        assert_eq!(start(&s, None, true).unwrap(), "older");
        // A keyring made anew: the check opens with neither, and the one there is goes on.
        let s = store(Ok(Some("newer")), Ok(None));
        assert_eq!(start(&s, Some("lost"), true).unwrap(), "newer");
        assert_eq!(s.created.get(), 0);
    }

    #[test]
    fn a_locked_keystore_creates_nothing() {
        for (new, old) in [(Err(()), Ok(Some("older"))), (Ok(None), Err(())), (Err(()), Err(()))] {
            let s = store(new, old);
            assert!(start(&s, None, true).is_err() && start(&s, None, false).is_err());
            assert_eq!(s.created.get(), 0);
        }
        // One that hides its items while it is locked: what it has is taken once it is open.
        let s = store(Ok(None), Ok(Some("older")));
        s.locked.set(Ok(true));
        assert!(matches!(start(&s, None, false), Err(SecretsError::NoKey)));
        assert_eq!(start(&s, None, true).unwrap(), "older");
        let s = store(Ok(None), Ok(Some("older")));
        s.locked.set(Err(()));
        assert!(start(&s, None, true).is_err());
        assert_eq!(s.created.get(), 0);
        // Which of two it is cannot be told while one is not readable.
        assert!(start(&store(Ok(Some("newer")), Err(())), None, true).is_err());
    }
}
