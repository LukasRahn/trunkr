//! What the login an agent has outside Trunkr is called in every list of accounts: it belongs to this
//! computer, not to an account added in Settings. In the config it is no account at all.

/// Its name.
pub const OWN_LOGIN: &str = if cfg!(windows) {
    "This PC's login"
} else if cfg!(target_os = "macos") {
    "This Mac's login"
} else {
    "This computer's login"
};

/// An account's name inside a line: the login's own begins small there.
pub fn inside(name: &str) -> String {
    match name == OWN_LOGIN {
        true => name.replacen('T', "t", 1),
        false => name.to_owned(),
    }
}

/// Which login that is, for `agent` as the user reads its name.
pub fn which(agent: &str) -> String {
    format!("The login {agent} has outside Trunkr too")
}

/// Whether an account called `name` could be taken for it: by its name, and by the one it had
/// before.
pub fn is_like(name: &str) -> bool {
    let name = name.trim().to_lowercase();
    name == OWN_LOGIN.to_lowercase() || name == "system"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_account_takes_its_name() {
        assert!(is_like(OWN_LOGIN) && is_like(" this PC's LOGIN ") == cfg!(windows));
        assert!(is_like("System") && !is_like("Work") && !is_like(""));
        assert_eq!((inside("Team"), &inside(OWN_LOGIN)[..5]), ("Team".into(), "this "));
    }
}
