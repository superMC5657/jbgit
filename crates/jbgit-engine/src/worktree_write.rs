//! Platform-specific protection for worktree writes.
#[cfg(windows)]
use std::fs;
use std::fs::File;
use std::io::{self, Write};
use std::path::{Component, Path};

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        "Unsafe worktree path or file type",
    )
}

pub(crate) fn validate(relative: &Path) -> io::Result<()> {
    if relative.file_name().is_none()
        || relative.components().any(|part| {
            let Component::Normal(name) = part else {
                return true;
            };
            name.eq_ignore_ascii_case(".git")
                || (cfg!(windows) && name.as_encoded_bytes().contains(&b':'))
        })
    {
        return Err(invalid());
    }
    Ok(())
}

/// A missing parent is harmless when accepting a deletion. A redirect is
/// always an error, even if its destination happens to be missing.
pub(crate) fn save_conflict(root: &Path, relative: &Path, bytes: Option<&[u8]>) -> io::Result<()> {
    validate(relative)?;
    match save_checked(root, relative, bytes) {
        Err(e) if bytes.is_none() && e.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

fn write_checked(mut file: File, bytes: &[u8]) -> io::Result<()> {
    let meta = file.metadata()?;
    if !meta.is_file() || crate::stage::is_link_or_reparse_point(&meta) {
        return Err(invalid());
    }
    check_link_count(&file)?;
    // Inspect the opened object before truncating; never reopen by name.
    file.set_len(0)?;
    file.write_all(bytes)
}

#[cfg(unix)]
fn save_checked(root: &Path, relative: &Path, bytes: Option<&[u8]>) -> io::Result<()> {
    use rustix::fs::{AtFlags, FileType, Mode, OFlags, mkdirat, openat, statat, unlinkat};
    use rustix::io::Errno;
    let flags = OFlags::CLOEXEC | OFlags::NOFOLLOW;
    let mut dir = File::open(root)?;
    for name in relative.parent().ok_or_else(invalid)?.iter() {
        let open = || {
            openat(
                &dir,
                name,
                flags | OFlags::DIRECTORY | OFlags::RDONLY,
                Mode::empty(),
            )
        };
        let child = match open() {
            Err(Errno::NOENT) if bytes.is_some() => {
                mkdirat(&dir, name, Mode::from_raw_mode(0o777))?;
                open()?
            }
            result => result?,
        };
        dir = child.into();
    }
    let name = relative.file_name().ok_or_else(invalid)?;
    match statat(&dir, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(st) if FileType::from_raw_mode(st.st_mode) != FileType::RegularFile => {
            return Err(invalid());
        }
        Ok(_) | Err(Errno::NOENT) => {}
        Err(e) => return Err(e.into()),
    }
    if let Some(bytes) = bytes {
        let fd = openat(
            &dir,
            name,
            flags | OFlags::WRONLY | OFlags::CREATE | OFlags::NONBLOCK,
            Mode::from_raw_mode(0o666),
        )?;
        write_checked(fd.into(), bytes)
    } else {
        unlinkat(&dir, name, AtFlags::empty())?;
        Ok(())
    }
}

#[cfg(windows)]
pub(crate) fn pin_parents(root: &Path, relative: &Path, create: bool) -> io::Result<Vec<File>> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
        FILE_SHARE_READ, FILE_SHARE_WRITE,
    };
    let mut held = Vec::new();
    let mut path = root.to_owned();
    for name in relative.parent().ok_or_else(invalid)?.iter() {
        path.push(name);
        // Deny delete sharing so validated directories cannot be renamed
        // into a junction while the leaf is being opened or removed.
        let open = || {
            File::options()
                .access_mode(FILE_READ_ATTRIBUTES)
                .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
                .open(&path)
        };
        let dir = match open() {
            Err(e) if create && e.kind() == io::ErrorKind::NotFound => {
                fs::create_dir(&path)?;
                open()?
            }
            result => result?,
        };
        let meta = dir.metadata()?;
        if !meta.is_dir() || crate::stage::is_link_or_reparse_point(&meta) {
            return Err(invalid());
        }
        held.push(dir);
    }
    Ok(held)
}

#[cfg(windows)]
fn save_checked(root: &Path, relative: &Path, bytes: Option<&[u8]>) -> io::Result<()> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ};
    let _held = pin_parents(root, relative, bytes.is_some())?;
    let path = root.join(relative);
    if let Some(bytes) = bytes {
        let file = File::options()
            .write(true)
            .create(true)
            .truncate(false)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .share_mode(FILE_SHARE_READ)
            .open(path)?;
        write_checked(file, bytes)
    } else {
        let meta = fs::symlink_metadata(&path)?;
        if !meta.is_file() || crate::stage::is_link_or_reparse_point(&meta) {
            return Err(invalid());
        }
        fs::remove_file(path)
    }
}

/// Replacing one name of a multiply linked file would silently break the
/// relationship to its other names. Refuse that operation.
pub(crate) fn check_link_count(file: &File) -> io::Result<()> {
    #[cfg(unix)]
    let count = {
        use std::os::unix::fs::MetadataExt;
        file.metadata()?.nlink()
    };
    #[cfg(windows)]
    let count = {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
        };
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: file owns the handle and info is valid writable storage.
        if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
            return Err(io::Error::last_os_error());
        }
        info.nNumberOfLinks
    };
    if count != 1 {
        return Err(io::Error::other(
            "Cannot safely replace a multiply linked worktree file",
        ));
    }
    Ok(())
}

#[cfg(unix)]
pub(crate) fn preserve_metadata(original: &Path, target: &File) -> io::Result<()> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let source = File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(original)?;
    let from = source.metadata()?;
    let to = target.metadata()?;
    if from.nlink() != 1
        || from.uid() != to.uid()
        || from.gid() != to.gid()
        || from.mode() & 0o6000 != 0
    {
        return Err(io::Error::other(
            "Cannot safely preserve worktree file ownership or special permissions",
        ));
    }
    #[cfg(target_os = "macos")]
    {
        use std::os::fd::AsRawFd;
        // SAFETY: both descriptors are open and copyfile accepts a null state.
        if unsafe {
            libc::fcopyfile(
                source.as_raw_fd(),
                target.as_raw_fd(),
                std::ptr::null_mut(),
                libc::COPYFILE_ACL | libc::COPYFILE_XATTR,
            )
        } != 0
        {
            return Err(io::Error::last_os_error());
        }
    }
    #[cfg(target_os = "linux")]
    copy_attributes(&source, target)?;
    target.set_permissions(from.permissions())
}

#[cfg(target_os = "linux")]
fn copy_attributes(source: &File, target: &File) -> io::Result<()> {
    use rustix::fs::{
        XattrFlags, fgetxattr, fgetxattr_query, flistxattr, flistxattr_query, fsetxattr,
    };
    use std::os::unix::ffi::OsStrExt;
    let len = match flistxattr_query(source) {
        Ok(0) | Err(rustix::io::Errno::NOTSUP) => return Ok(()),
        Ok(n) => n,
        Err(e) => return Err(e.into()),
    };
    let mut names = vec![0; len];
    let n = flistxattr(source, &mut names[..])?;
    for raw in names[..n].split(|&b| b == 0).filter(|s| !s.is_empty()) {
        let name = std::ffi::OsStr::from_bytes(raw);
        let mut value = vec![0; fgetxattr_query(source, name)?.max(1)];
        let size = fgetxattr(source, name, &mut value[..])?;
        // Preserve POSIX ACLs as well as user attributes. Never best-effort
        // strip attributes we cannot reproduce.
        fsetxattr(target, name, &value[..size], XattrFlags::empty())?;
    }
    Ok(())
}
