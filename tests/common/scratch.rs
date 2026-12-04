//! Where tests keep their files: one folder for each test program in the system's temp folder, removed when the
//! program ends, whether its tests passed or failed. `HC_KEEP_TEST_DIRS=1` keeps it. A test that fails says where
//! it is.
//!
//! There is one folder for the whole program, not one for each test. The first harness a program makes holds the
//! key file every later test uses (`services::home`), so a test's folder cannot be removed when that test ends.
#![allow(dead_code)]

use std::path::{Path, PathBuf};

static ROOT: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

/// This program's folder, made at the first call.
pub fn root() -> &'static Path {
    ROOT.get_or_init(|| {
        let root = std::env::temp_dir().join(format!("cms-harness-test-{:016x}", rand::random::<u64>()));
        std::fs::create_dir_all(&root).unwrap();
        let keep = std::env::var("HC_KEEP_TEST_DIRS").is_ok_and(|v| v == "1");
        if !keep {
            extern "C" {
                fn atexit(f: extern "C" fn()) -> std::os::raw::c_int;
            }
            extern "C" fn remove() {
                if let Some(root) = ROOT.get() {
                    let _ = std::fs::remove_dir_all(root);
                }
            }
            // SAFETY: `remove` is a function of this program, so it is still there when the program ends.
            unsafe { atexit(remove) };
        }
        if !std::thread::panicking() {
            let shown = root.clone();
            let before = std::panic::take_hook();
            std::panic::set_hook(Box::new(move |info| {
                let what = if keep { "kept" } else { "removed when the tests end; HC_KEEP_TEST_DIRS=1 keeps it" };
                eprintln!("the tests' folder: {} ({what})", shown.display());
                before(info);
            }));
        }
        root
    })
}

/// A new empty folder under `root()`.
pub fn dir() -> PathBuf {
    let dir = root().join(format!("{:016x}", rand::random::<u64>()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A child process. When this is dropped, the process is killed and waited for, so it is gone before the folder it
/// works in is removed.
pub struct Running(pub std::process::Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl std::ops::Deref for Running {
    type Target = std::process::Child;
    fn deref(&self) -> &std::process::Child {
        &self.0
    }
}

impl std::ops::DerefMut for Running {
    fn deref_mut(&mut self) -> &mut std::process::Child {
        &mut self.0
    }
}
