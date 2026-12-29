// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Files and folders not everybody on the machine can open.
//!
//! Linux and macOS keep that with each file, as its mode. On Windows a new
//! file or folder may be opened by whoever may open the folder it is made
//! in, so there the server's data is as private as the place it was given,
//! as it always was.

use std::fs::{DirBuilder, File, Metadata, OpenOptions};
use std::io;
use std::path::Path;

#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _, PermissionsExt as _};

#[cfg_attr(not(unix), allow(unused_mut, unused_variables))]
fn make(dir: &Path, mode: u32, above: bool) -> io::Result<()> {
    let mut builder = DirBuilder::new();
    #[cfg(unix)]
    builder.mode(mode);
    builder.recursive(above).create(dir)
}

/// Makes a folder only its owner can open, and those above it. One that is
/// there is left as it is.
pub fn private_folder(dir: &Path) -> io::Result<()> {
    make(dir, 0o700, true)
}

/// Makes a folder only its owner can open. One that is there, or a folder
/// above it that isn't, is an error.
pub fn new_private_folder(dir: &Path) -> io::Result<()> {
    make(dir, 0o700, false)
}

/// Makes a folder its owner can change and the owner's group can read, and
/// those above it. One that is there is left as it is.
pub fn group_folder(dir: &Path) -> io::Result<()> {
    make(dir, 0o750, true)
}

#[cfg_attr(not(unix), allow(unused_variables))]
fn open(options: &mut OpenOptions, path: &Path, mode: u32) -> io::Result<File> {
    #[cfg(unix)]
    options.mode(mode);
    options.open(path)
}

/// Makes a file only its owner can open, to write to and read back. One
/// that is there is an error.
pub fn new_private(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true).write(true).create_new(true);
    open(&mut options, path, 0o600)
}

/// Opens a file to write it anew, making it one only its owner can open
/// when it isn't there.
pub fn private_anew(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(true);
    open(&mut options, path, 0o600)
}

/// Opens a file to write a program to, which anybody may then run.
pub fn program_anew(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(true);
    open(&mut options, path, 0o755)
}

/// Makes what was written to a file safe on the disk, once it was closed.
pub fn sync(path: &Path) -> io::Result<()> {
    // Windows does so only for somebody who may write the file.
    let mut options = OpenOptions::new();
    options.read(true).write(cfg!(windows));
    options.open(path)?.sync_all()
}

/// Who may open a file, as a Unix mode. Windows knows only files that can't
/// be written, and says as much in the same words as Go does.
pub fn mode(of: &Metadata) -> u32 {
    #[cfg(unix)]
    return of.permissions().mode() & 0o7777;
    #[cfg(not(unix))]
    match (of.is_dir(), of.permissions().readonly()) {
        (true, false) => 0o777,
        (true, true) => 0o555,
        (false, false) => 0o666,
        (false, true) => 0o444,
    }
}

/// Lets only those a Unix mode names open a file. Windows takes of it only
/// whether the file can be written.
pub fn set_mode(file: &File, mode: u32) -> io::Result<()> {
    let mut to = file.metadata()?.permissions();
    #[cfg(unix)]
    to.set_mode(mode);
    #[cfg(not(unix))]
    {
        let readonly = mode & 0o200 == 0;
        if to.readonly() == readonly {
            return Ok(()); // which a file opened only to read may be told
        }
        to.set_readonly(readonly);
    }
    file.set_permissions(to)
}

/// The mode of a file that others than its owner can open. `None` when it
/// is the owner's alone, and on Windows, where a mode doesn't tell.
pub fn open_to_others(of: &Metadata) -> Option<u32> {
    let mode = mode(of) & 0o777;
    (cfg!(unix) && mode & 0o077 != 0).then_some(mode)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use std::io::{Read as _, Seek as _, Write as _};
    use std::path::PathBuf;

    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Folder {
            let dir = std::env::temp_dir().join(format!("mimir-os-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Folder(dir)
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn mode_of(path: &Path) -> u32 {
        mode(&std::fs::metadata(path).unwrap())
    }

    /// `unix` where files have modes, else `windows`.
    fn either(unix: u32, windows: u32) -> u32 {
        if cfg!(unix) {
            unix
        } else {
            windows
        }
    }

    #[test]
    fn folders_are_private() {
        let at = Folder::new("folders");
        let deep = at.0.join("a/b");
        assert!(new_private_folder(&deep).is_err());
        private_folder(&deep).unwrap();
        private_folder(&deep).unwrap();
        assert!(new_private_folder(&deep).is_err());
        new_private_folder(&deep.join("c")).unwrap();
        group_folder(&at.0.join("shared/x")).unwrap();
        for (path, want) in [("a", 0o700), ("a/b/c", 0o700), ("shared/x", 0o750)] {
            assert_eq!(mode_of(&at.0.join(path)), either(want, 0o777), "{path}");
        }
    }

    #[test]
    fn files_are_private() {
        let at = Folder::new("files");
        let path = at.0.join("secret");
        let mut file = new_private(&path).unwrap();
        file.write_all(b"longer").unwrap();
        file.rewind().unwrap();
        let mut back = String::new();
        file.read_to_string(&mut back).unwrap();
        assert_eq!(back, "longer");
        assert!(new_private(&path).is_err());
        private_anew(&path).unwrap().write_all(b"short").unwrap();
        sync(&path).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"short");
        assert_eq!(mode_of(&path), either(0o600, 0o666));
        assert_eq!(open_to_others(&std::fs::metadata(&path).unwrap()), None);

        set_mode(&file, 0o440).unwrap();
        assert_eq!(mode_of(&path), either(0o440, 0o444));
        let shared = open_to_others(&std::fs::metadata(&path).unwrap());
        assert_eq!(shared, cfg!(unix).then_some(0o440));
        set_mode(&file, 0o600).unwrap();
        assert!(private_anew(&path).is_ok());

        let program = at.0.join("program");
        drop(program_anew(&program).unwrap());
        assert_eq!(mode_of(&program) & 0o700, either(0o700, 0o600));
    }
}
