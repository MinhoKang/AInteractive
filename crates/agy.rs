use std::{
    env,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
};

fn is_executable_file(path: &Path) -> bool {
    path.metadata()
        .is_ok_and(|m| m.is_file() && (m.permissions().mode() & 0o111 != 0))
}

pub(crate) fn find_agy_binary() -> Option<PathBuf> {
    if let Some(paths) = env::var_os("PATH") {
        for dir in env::split_paths(&paths) {
            if !dir.is_absolute() {
                continue;
            }
            let candidate = dir.join("agy");
            if is_executable_file(&candidate) {
                return Some(candidate);
            }
        }
    }
    if let Some(home) = env::home_dir()
        && home.is_absolute()
    {
        let candidate = home.join(".local/bin/agy");
        if is_executable_file(&candidate) {
            return Some(candidate);
        }
    }
    None
}
