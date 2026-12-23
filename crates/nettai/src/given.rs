//! What the player gives the app and takes from it, through the system's dialogs (tayne's `files`): files chosen or
//! dropped, as paths the app's files are read at, and a file of the app's shown.
//!
//! On the desktop the paths are the player's own; on a phone, copies in the app's temporary folder. A browser's files
//! have no path, so they are read into the page's tree (nettai-files), each lot in a folder of its own.

pub use platform::{files, folder, show};

#[cfg(not(target_arch = "wasm32"))]
mod platform {
    use std::io;
    use std::path::{Path, PathBuf};
    use tayne::files::{File, Folder};

    pub async fn files(files: Vec<File>) -> io::Result<Vec<PathBuf>> {
        Ok(files.iter().filter_map(File::path).map(Path::to_path_buf).collect())
    }

    pub async fn folder(folder: Folder) -> io::Result<PathBuf> {
        folder.path.ok_or_else(|| io::ErrorKind::NotFound.into())
    }

    /// A replay's file, shown in the system's file manager.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    pub fn show(path: &Path) -> io::Result<()> {
        use std::process::Command;
        let mut command = if cfg!(target_os = "macos") {
            let mut c = Command::new("open");
            c.arg("-R").arg(path);
            c
        } else if cfg!(target_os = "windows") {
            let mut select = std::ffi::OsString::from("/select,");
            select.push(path);
            let mut c = Command::new("explorer");
            c.arg(select);
            c
        } else {
            // (No one way to point at a file: its folder.)
            let mut c = Command::new("xdg-open");
            c.arg(path.parent().unwrap_or(path));
            c
        };
        command.spawn().map(drop)
    }

    /// A replay's file, a copy of it handed over (the share sheet, or the save dialog).
    #[cfg(any(target_os = "ios", target_os = "android"))]
    pub fn show(path: &Path) -> io::Result<()> {
        let copy = tayne::files::outgoing(&path.file_name().unwrap_or_default().to_string_lossy())?;
        std::fs::copy(path, &copy)?;
        tayne::files::hand_over(&copy);
        Ok(())
    }
}

#[cfg(target_arch = "wasm32")]
mod platform {
    use std::io;
    use std::path::{Component, Path, PathBuf};
    use std::sync::atomic::{AtomicU32, Ordering};
    use tayne::files::{File, Folder};

    pub async fn files(files: Vec<File>) -> io::Result<Vec<PathBuf>> {
        keep(&lot(), files).await
    }

    pub async fn folder(folder: Folder) -> io::Result<PathBuf> {
        let dir = lot().join(within(&folder.name));
        nettai_files::create_dir_all(&dir)?;
        keep(&dir, folder.files).await?;
        Ok(dir)
    }

    /// A replay's file, downloaded.
    pub fn show(path: &Path) -> io::Result<()> {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        tayne::files::send(&name, &nettai_files::read(path)?)
    }

    /// A folder of the page's tree for one lot of files.
    fn lot() -> PathBuf {
        static LOTS: AtomicU32 = AtomicU32::new(1);
        PathBuf::from("/picked").join(LOTS.fetch_add(1, Ordering::Relaxed).to_string())
    }

    /// A path within what was given, as one within the lot's folder alone: no `..` or root takes it out.
    fn within(path: &str) -> PathBuf {
        Path::new(path).components().filter(|c| matches!(c, Component::Normal(_))).collect()
    }

    async fn keep(dir: &Path, files: Vec<File>) -> io::Result<Vec<PathBuf>> {
        let mut kept = Vec::new();
        for file in files {
            let path = dir.join(within(file.within()));
            nettai_files::preload(&path, file.read().await?);
            kept.push(path);
        }
        Ok(kept)
    }
}
