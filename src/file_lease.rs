//! Exclusive ownership of a sidecar while publishing or removing its payload.
use std::{
    fs::{self, File, TryLockError},
    io,
    path::{Path, PathBuf},
};

pub(crate) struct Lease {
    path: PathBuf,
    pub(crate) file: File,
    #[cfg(unix)]
    pub(crate) inherited: bool,
}

impl Lease {
    /// A busy file is live. Never use an unlinked descriptor as proof of ownership.
    pub(crate) fn acquire(path: &Path, create: bool) -> io::Result<Option<Self>> {
        let mut options = File::options();
        options.read(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options
                .mode(0o600)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        }
        loop {
            let (file, _inherited) = if create {
                match options.clone().create_new(true).open(path) {
                    Ok(file) => (file, false),
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                        match options.open(path) {
                            Ok(file) => (file, true),
                            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                            Err(error) => return Err(error),
                        }
                    }
                    Err(error) => return Err(error),
                }
            } else {
                (options.open(path)?, true)
            };
            let metadata = file.metadata()?;
            if !metadata.is_file() {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                // SAFETY: geteuid takes no arguments.
                if metadata.uid() != unsafe { libc::geteuid() } || metadata.nlink() > 1 {
                    return Err(io::ErrorKind::PermissionDenied.into());
                }
            }
            let busy = match file.try_lock() {
                Ok(()) => false,
                Err(TryLockError::WouldBlock) => true,
                Err(TryLockError::Error(error)) => return Err(error),
            };
            match current(&file, path) {
                Ok(true) => {
                    return Ok((!busy).then(|| Self {
                        path: path.to_owned(),
                        file,
                        #[cfg(unix)]
                        inherited: _inherited,
                    }));
                }
                Ok(false) => continue,
                Err(error) if create && error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error),
            }
        }
    }

    pub(crate) fn claim(path: &Path) -> io::Result<Self> {
        Self::acquire(path, true)?.ok_or(io::ErrorKind::AlreadyExists.into())
    }
}

fn current(file: &File, path: &Path) -> io::Result<bool> {
    let meta = path.symlink_metadata()?;
    if !meta.is_file() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let open = file.metadata()?;
        Ok((meta.dev(), meta.ino()) == (open.dev(), open.ino()))
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
        };
        fn id(file: &File) -> io::Result<(u32, u32, u32)> {
            let mut info = BY_HANDLE_FILE_INFORMATION::default();
            // SAFETY: both the borrowed handle and output buffer live through the call.
            if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok((
                info.dwVolumeSerialNumber,
                info.nFileIndexHigh,
                info.nFileIndexLow,
            ))
        }
        Ok(id(file)? == id(&File::open(path)?)?)
    }
    #[cfg(not(any(unix, windows)))]
    Err(io::ErrorKind::Unsupported.into())
}

impl Drop for Lease {
    fn drop(&mut self) {
        if matches!(current(&self.file, &self.path), Ok(true)) {
            let _ = fs::remove_file(&self.path);
        }
    }
}
