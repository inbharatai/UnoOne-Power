//! Path selection for the shipped Windows launcher + implementation layout.
//! File presence is not authentication: keep the separate package integrity check.
use crate::Backend;
use std::path::{Path, PathBuf};

pub fn windows_launcher(root: &Path, requested: Backend) -> Option<PathBuf> {
    if requested == Backend::Metal {
        return None;
    }
    let dir = root.join(requested.as_str());
    let exe = dir.join("llama-server.exe");
    let dll = dir.join("llama-server-impl.dll");
    if !exe.is_file() || !dll.is_file() {
        return None;
    }
    let parent = root.canonicalize().ok()?;
    let resolved = dir.canonicalize().ok()?;
    if resolved.parent() != Some(parent.as_path())
        || !resolved
            .file_name()?
            .to_str()?
            .eq_ignore_ascii_case(requested.as_str())
    {
        return None;
    }
    for path in [&exe, &dll] {
        if path.symlink_metadata().ok()?.file_type().is_symlink()
            || path.canonicalize().ok()?.parent() != Some(resolved.as_path())
        {
            return None;
        }
    }
    Some(exe)
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    #[test]
    fn no_cross_backend_or_mismatched_pair() {
        let root = std::env::temp_dir().join(format!(
            "uno06-pair-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&root).unwrap();
        for d in ["CUDA", "CPU", "VULKAN"] {
            fs::create_dir(root.join(d)).unwrap();
        }
        for name in [
            "llama-server.exe",
            "CUDA/llama-server.exe",
            "CUDA/llama-server-impl.dll",
            "CPU/llama-server.exe",
            "CPU/llama-server-impl.dylib",
            "VULKAN/llama-server-impl.dll",
        ] {
            fs::write(root.join(name), b"fixture").unwrap();
        }
        assert_eq!(
            windows_launcher(&root, Backend::Cuda),
            Some(root.join("CUDA/llama-server.exe"))
        );
        for b in [Backend::Cpu, Backend::Vulkan, Backend::Metal] {
            assert!(windows_launcher(&root, b).is_none());
        }
        let dll = root.join("CPU/llama-server-impl.dll");
        fs::create_dir(&dll).unwrap();
        assert!(windows_launcher(&root, Backend::Cpu).is_none());
        fs::remove_dir(&dll).unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(root.join("CUDA/llama-server-impl.dll"), &dll).unwrap();
            assert!(windows_launcher(&root, Backend::Cpu).is_none());
            fs::remove_file(&dll).unwrap();
        }
        fs::write(&dll, b"local").unwrap();
        assert_eq!(
            windows_launcher(&root, Backend::Cpu),
            Some(root.join("CPU/llama-server.exe"))
        );
        fs::remove_dir_all(root).unwrap();
    }
}
