//! The local store's own reads and writes. Each name in a key is opened from the open
//! directory above it, never following a symlink, so nothing another writer puts in the
//! store's directory, at any moment, leads outside it.

use std::{
    fs::File,
    io::{Read, Write},
    os::fd::OwnedFd,
    sync::Arc,
};

use bytes::Bytes;
use rustix::{
    fs::{AtFlags, FileType, Mode, OFlags},
    io::Errno,
};

use crate::{Error, Key, Meta};

/// How a directory on the way to an object is opened.
const DIRECTORY: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

/// A failure of the local store, as `object_store` reports one.
pub(crate) fn failed(source: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> Error {
    Error::Store(object_store::Error::Generic {
        store: "local",
        source: source.into(),
    })
}

fn is_symlink(dir: &OwnedFd, name: &str) -> bool {
    is_of_type(dir, name, FileType::Symlink)
}

fn is_directory(dir: &OwnedFd, name: &str) -> bool {
    is_of_type(dir, name, FileType::Directory)
}

/// Whether `name` in `dir` is now of `file_type`, without following it.
fn is_of_type(dir: &OwnedFd, name: &str, file_type: FileType) -> bool {
    rustix::fs::statat(dir, name, AtFlags::SYMLINK_NOFOLLOW)
        .is_ok_and(|stat| FileType::from_raw_mode(stat.st_mode) == file_type)
}

/// Why `name` in `dir` could not be opened. The open has already refused it, so looking
/// again only chooses which error to answer.
fn refused(dir: &OwnedFd, name: &str, error: Errno) -> Error {
    if is_symlink(dir, name) {
        Error::BadKey
    } else {
        failed(error)
    }
}

/// The directory the store was opened on, held open, so that a rename or a symlink put
/// in its place later is not followed.
#[derive(Clone)]
pub(crate) struct Root(Arc<OwnedFd>);

/// The names `key` has on disk, which are the ones `object_store` gives it.
fn names(key: &Key) -> Vec<String> {
    key.path()
        .parts()
        .map(|part| part.as_ref().to_owned())
        .collect()
}

/// Run file work off the async threads, where there is a runtime to run it on.
async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, Error> + Send + 'static,
) -> Result<T, Error> {
    match tokio::runtime::Handle::try_current() {
        Ok(runtime) => runtime.spawn_blocking(work).await.map_err(failed)?,
        Err(_) => work(),
    }
}

impl Root {
    pub(crate) fn open(dir: &std::path::Path) -> Result<Self, Error> {
        let fd = rustix::fs::open(dir, DIRECTORY, Mode::empty()).map_err(failed)?;
        Ok(Self(Arc::new(fd)))
    }

    /// The directory that holds the last of `names`, and that name. A missing directory
    /// on the way is made when `create` is set, and is `None` otherwise.
    fn parent<'a>(
        &self,
        names: &'a [String],
        create: bool,
    ) -> Result<Option<(OwnedFd, &'a str)>, Error> {
        let (last, directories) = names.split_last().ok_or(Error::BadKey)?;
        let mut at = self.0.try_clone().map_err(failed)?;
        for name in directories {
            if create {
                match rustix::fs::mkdirat(&at, name.as_str(), Mode::from_raw_mode(0o777)) {
                    Ok(()) | Err(Errno::EXIST) => {}
                    Err(error) => return Err(failed(error)),
                }
            }
            at = match rustix::fs::openat(&at, name.as_str(), DIRECTORY, Mode::empty()) {
                Ok(next) => next,
                Err(Errno::NOENT) if !create => return Ok(None),
                // An object stands where a directory would, so the key names none.
                Err(Errno::NOTDIR) if !create && !is_symlink(&at, name) => return Ok(None),
                Err(error) => return Err(refused(&at, name, error)),
            };
        }
        Ok(Some((at, last)))
    }

    /// The file `names` names, open to read, or `None` when there is none.
    fn file(&self, names: &[String]) -> Result<Option<(File, std::fs::Metadata)>, Error> {
        let Some((dir, name)) = self.parent(names, false)? else {
            return Ok(None);
        };
        // `NONBLOCK` so that a pipe put there cannot hold the open until someone writes.
        let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
        let file = match rustix::fs::openat(&dir, name, flags, Mode::empty()) {
            Ok(fd) => File::from(fd),
            Err(Errno::NOENT) => return Ok(None),
            Err(error) => return Err(refused(&dir, name, error)),
        };
        let meta = file.metadata().map_err(failed)?;
        if meta.is_dir() {
            Ok(None)
        } else if meta.is_file() {
            Ok(Some((file, meta)))
        } else {
            Err(failed("not a regular file"))
        }
    }

    pub(crate) async fn put(&self, key: &Key, bytes: Bytes) -> Result<(), Error> {
        let (root, names) = (self.clone(), names(key));
        blocking(move || {
            let (dir, name) = root.parent(&names, true)?.ok_or(Error::BadKey)?;
            if is_symlink(&dir, name) {
                return Err(Error::BadKey);
            }
            // Written beside the object in a short `#`-containing stage name, then renamed
            // over it, so it is whole or not there. Keeping the stage name short avoids
            // exceeding 255-byte path component limits on 254-/255-byte object names, while
            // `#` causes `object_store`'s local listing to skip any leftover stage file.
            let flags =
                OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
            let mut number = 1_u64;
            let (staged, fd) = loop {
                let staged = format!("#stage#{number}");
                match rustix::fs::openat(&dir, &staged, flags, Mode::from_raw_mode(0o666)) {
                    Ok(fd) => break (staged, fd),
                    Err(Errno::EXIST) => {
                        number = number.checked_add(1).ok_or_else(|| failed(Errno::EXIST))?;
                    }
                    Err(error) => return Err(failed(error)),
                }
            };
            let written = {
                let mut file = File::from(fd);
                // On the disk before the rename, or a power cut could leave the object's
                // name on an empty file, with the old object gone.
                file.write_all(&bytes)
                    .and_then(|()| file.sync_all())
                    .map_err(failed)
            }
            .and_then(|()| rustix::fs::renameat(&dir, &staged, &dir, name).map_err(failed));
            if written.is_err() {
                // The write's own error is the one to report.
                let _ = rustix::fs::unlinkat(&dir, &staged, AtFlags::empty());
            }
            written
        })
        .await
    }

    pub(crate) async fn get_limited(
        &self,
        key: &Key,
        max_bytes: u64,
    ) -> Result<Option<Bytes>, Error> {
        let (root, names) = (self.clone(), names(key));
        blocking(move || {
            let Some((file, meta)) = root.file(&names)? else {
                return Ok(None);
            };
            let size = meta.len();
            if size > max_bytes {
                return Err(Error::TooLarge { size });
            }
            // One byte past the limit shows an object that has grown since.
            let mut bytes = Vec::new();
            file.take(max_bytes.checked_add(1).unwrap_or(u64::MAX))
                .read_to_end(&mut bytes)
                .map_err(failed)?;
            let read = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
            if read > max_bytes {
                return Err(Error::TooLarge {
                    size: size.max(read),
                });
            }
            Ok(Some(Bytes::from(bytes)))
        })
        .await
    }

    pub(crate) async fn head(&self, key: &Key) -> Result<Option<Meta>, Error> {
        let (root, names) = (self.clone(), names(key));
        blocking(move || {
            let Some((_, meta)) = root.file(&names)? else {
                return Ok(None);
            };
            Ok(Some(Meta {
                size: meta.len(),
                modified: meta.modified().map_err(failed)?,
            }))
        })
        .await
    }

    pub(crate) async fn delete(&self, key: &Key) -> Result<(), Error> {
        let (root, names) = (self.clone(), names(key));
        blocking(move || {
            let Some((dir, name)) = root.parent(&names, false)? else {
                return Ok(());
            };
            // A symlink put here after this is removed itself, and not what it names.
            if is_symlink(&dir, name) {
                return Err(Error::BadKey);
            }
            match rustix::fs::unlinkat(&dir, name, AtFlags::empty()) {
                Ok(()) | Err(Errno::NOENT) => Ok(()),
                // A directory is not an object, so there is none to remove. Unlinking one
                // is `EISDIR` on Linux and `EPERM` on macOS.
                Err(Errno::ISDIR | Errno::PERM) if is_directory(&dir, name) => Ok(()),
                Err(error) => Err(failed(error)),
            }
        })
        .await
    }
}
