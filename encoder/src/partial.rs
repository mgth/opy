// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright 2026 The OPY format authors

//! An output file: written under a name of its own, then published whole.

use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};

/// Names tried before giving up.
const ATTEMPTS: u32 = 1000;

/// Does `make` with names next to `output`, until one of them is free.
fn with_free_name<T>(
    output: &Path,
    program: &str,
    mut make: impl FnMut(&Path) -> io::Result<T>,
) -> io::Result<(PathBuf, T)> {
    for attempt in 0..ATTEMPTS {
        let name = format!("{program}-{}-{attempt}.partial", std::process::id());
        let path = output.with_file_name(name);
        match make(&path) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            made => return made.map(|made| (path, made)),
        }
    }
    Err(io::Error::other("no free name for a temporary file"))
}

/// A temporary file that this run created. It is removed when dropped, unless
/// it has taken the name of the output.
pub struct Partial {
    path: PathBuf,
    output: PathBuf,
    /// Whether the output may replace a file.
    replace: bool,
    renamed: bool,
}

impl Partial {
    /// Creates a new file next to `output`; its name begins with that of the
    /// program. Nothing that exists is opened. What could not be published at the
    /// end is refused now: a folder, or without `replace` a name that is taken.
    pub fn begin(output: &Path, replace: bool, program: &str) -> Result<(Partial, File), String> {
        let last = output.as_os_str().as_encoded_bytes().last();
        if last.is_some_and(|&byte| std::path::is_separator(char::from(byte))) {
            return Err(format!("{} names a folder, not a file", output.display()));
        }
        // Also true of a link that leads nowhere. This only saves the work: the
        // publication itself refuses to replace.
        match output.symlink_metadata() {
            Ok(found) if replace && found.is_dir() => {
                return Err(format!("{} is a folder", output.display()))
            }
            Ok(_) if !replace => return Err(taken(output)),
            Err(e) if e.kind() != io::ErrorKind::NotFound => {
                return Err(format!("{}: {e}", output.display()))
            }
            _ => {}
        }
        let failed = |e: io::Error| format!("{}: {e}", output.display());
        let (path, file) =
            with_free_name(output, program, |path| File::create_new(path)).map_err(failed)?;
        let partial = Partial {
            path,
            output: output.to_path_buf(),
            replace,
            renamed: false,
        };
        if !replace {
            partial.check_links(program).map_err(|e| {
                format!(
                    "{}: no hard link can be made here ({e}), so the file cannot be written \
                     without risk of replacing another; --force writes it, and replaces",
                    output.display()
                )
            })?;
        }
        Ok((partial, file))
    }

    /// Whether [`Partial::end`] can work without replacing.
    fn check_links(&self, program: &str) -> io::Result<()> {
        let link = |link: &Path| fs::hard_link(&self.path, link);
        let (link, ()) = with_free_name(&self.output, program, link)?;
        fs::remove_file(link)
    }

    /// Gives the file the name of the output, in one step. Unless it may replace,
    /// this fails if anything has that name, even a link that leads nowhere.
    pub fn end(mut self) -> Result<(), String> {
        let done = if self.replace {
            fs::rename(&self.path, &self.output)
        } else {
            // A new link never replaces; the temporary name goes on drop.
            fs::hard_link(&self.path, &self.output)
        };
        self.renamed = self.replace && done.is_ok();
        done.map_err(|e| match e.kind() {
            io::ErrorKind::AlreadyExists if !self.replace => taken(&self.output),
            _ => format!("{}: {e}", self.output.display()),
        })
    }
}

fn taken(output: &Path) -> String {
    format!("{} exists (use --force to replace it)", output.display())
}

impl Drop for Partial {
    fn drop(&mut self) {
        if !self.renamed {
            let _ = fs::remove_file(&self.path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A folder of its own for each test.
    fn folder(name: &str) -> PathBuf {
        let name = format!("opy-output-{}-{name}", std::process::id());
        let path = std::env::temp_dir().join(name);
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        path
    }

    fn entries(folder: &Path) -> usize {
        fs::read_dir(folder).unwrap().count()
    }

    #[test]
    fn an_output_that_appears_is_not_replaced() {
        let folder = folder("appears");
        let output = folder.join("x.opy");
        let begin = |replace| Partial::begin(&output, replace, "opy-test");
        let (partial, _) = begin(false).unwrap();
        // Another program writes the output in the meantime.
        fs::write(&output, "theirs").unwrap();
        assert!(partial.end().unwrap_err().contains("exists"));
        assert_eq!(fs::read(&output).unwrap(), b"theirs");
        assert_eq!(entries(&folder), 1);

        assert!(begin(false).is_err());
        begin(true).unwrap().0.end().unwrap();
        assert_eq!(fs::read(&output).unwrap(), b"");
        assert_eq!(entries(&folder), 1);
        fs::remove_dir_all(folder).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_link_to_nowhere_is_not_replaced() {
        let folder = folder("dangling");
        let output = folder.join("x.opy");
        let (partial, _) = Partial::begin(&output, false, "opy-test").unwrap();
        std::os::unix::fs::symlink("nowhere", &output).unwrap();
        assert!(partial.end().is_err());
        assert!(output.is_symlink());
        assert_eq!(entries(&folder), 1);
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn each_temporary_file_is_new() {
        let folder = folder("new");
        let output = folder.join("x.opy");
        let taken = folder.join(format!("opy-test-{}-0.partial", std::process::id()));
        fs::write(&taken, "theirs").unwrap();
        let (first, _) = Partial::begin(&output, false, "opy-test").unwrap();
        let (second, _) = Partial::begin(&output, false, "opy-test").unwrap();
        assert!(first.path != taken && second.path != taken && first.path != second.path);
        drop((first, second));
        assert_eq!(fs::read(&taken).unwrap(), b"theirs");
        assert_eq!(entries(&folder), 1);
        fs::remove_dir_all(folder).unwrap();
    }
}
