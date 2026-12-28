//! What differs between Unix and Windows.

use std::borrow::Cow;
use std::fs::{DirBuilder, OpenOptions};
use std::io;
use std::path::Path;
use std::sync::LazyLock;

use regex::{Captures, Regex};

/// Creates files and folders that only their owner can open. On Windows they inherit the access list of the folder
/// around them, and a user's profile is closed to other users.
pub(crate) trait Private {
    fn private(&mut self) -> &mut Self;
}

impl Private for OpenOptions {
    fn private(&mut self) -> &mut Self {
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(self, 0o600);
        self
    }
}

impl Private for DirBuilder {
    fn private(&mut self) -> &mut Self {
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(self, 0o700);
        self
    }
}

/// Closes an existing file or folder to everyone but its owner.
#[cfg_attr(windows, expect(unused_variables))]
pub(crate) fn make_private(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = std::fs::metadata(path)?.permissions();
        if permissions.mode() & 0o077 != 0 {
            permissions.set_mode(permissions.mode() & 0o700);
            std::fs::set_permissions(path, permissions)?;
        }
    }
    Ok(())
}

/// The path with `/` between its components, which Windows and the shells there accept too. On Unix a backslash is part
/// of a name and stays.
pub(crate) fn slashes(path: &str) -> Cow<'_, str> {
    if cfg!(windows) && path.contains('\\') { path.replace('\\', "/").into() } else { path.into() }
}

/// A path, or a command with paths in it, as Git Bash and the permission rules of Claude Code spell them:
/// `/c/Users/me` for `C:\Users\me`. Unchanged on Unix.
pub(crate) fn posix(text: &str) -> Cow<'_, str> {
    static DRIVE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b([A-Za-z]):/").expect("a valid pattern"));
    if !cfg!(windows) {
        return text.into();
    }
    let text = slashes(text);
    let spelled = DRIVE.replace_all(&text, |found: &Captures| format!("/{}/", found[1].to_ascii_lowercase()));
    spelled.into_owned().into()
}

/// Whether the terminal understands colour codes. An older Windows console has to be told to.
pub(crate) fn has_colors() -> bool {
    #[cfg(windows)]
    return crossterm::ansi_support::supports_ansi();
    #[cfg(not(windows))]
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_change_on_windows_only() {
        let path = r"C:\Users\me\.ztk";
        let wanted = if cfg!(windows) { ["C:/Users/me/.ztk", "/c/Users/me/.ztk"] } else { [path, path] };
        assert_eq!([slashes(path), posix(path)], wanted);
        assert_eq!([slashes("/home/me"), posix("/home/me")], ["/home/me", "/home/me"]);
        let command = "cd D:/w && curl https://x.y/z";
        let wanted = if cfg!(windows) { "cd /d/w && curl https://x.y/z" } else { command };
        assert_eq!(posix(command), wanted);
    }
}
