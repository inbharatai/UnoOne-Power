//! Resolve standard folders once per operation, independently of model and route.
//! Location is not permission. Callers still validate roots and grants before use.
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Folder {
    Desktop,
    Documents,
    Downloads,
}

impl Folder {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Desktop => "Desktop",
            Self::Documents => "Documents",
            Self::Downloads => "Downloads",
        }
    }

    pub(super) fn resolve(
        self,
        known: Option<PathBuf>,
        home: impl FnOnce() -> Option<PathBuf>,
    ) -> Option<PathBuf> {
        #[cfg(windows)]
        {
            // The scoped lab environment changes USERPROFILE. Even Windows
            // can expand a default known folder under this temporary root.
            // Check the mapping even if a shadow directory already exists.
            let profile = std::env::var_os("USERPROFILE").map(PathBuf::from);
            let selected = match (profile, home()) {
                (Some(scoped), Some(actual)) if scoped != actual => {
                    self.select_scoped(known, || self.configured(), &scoped, &actual)?
                }
                _ => known?,
            };
            existing_directory(selected)
        }
        #[cfg(not(windows))]
        {
            let _ = home;
            existing_directory(known?)
        }
    }

    #[cfg(any(windows, test))]
    fn select_scoped(
        self,
        known: Option<PathBuf>,
        configured: impl FnOnce() -> Option<PathBuf>,
        scoped: &Path,
        actual: &Path,
    ) -> Option<PathBuf> {
        // An existing explicit redirect (e.g. OneDrive) wins. Only recover
        // an exact default mapping. A missing redirect must stay unavailable.
        let default = scoped.join(self.label());
        let matches_default =
            |path: &Path| path.as_os_str().eq_ignore_ascii_case(default.as_os_str());
        if let Some(path) = known.as_ref() {
            if !matches_default(path) {
                return known;
            }
        }
        if !scoped.is_absolute()
            || !actual.is_absolute()
            || scoped == actual
            || scoped.parent().is_none()
            || actual.parent().is_none()
        {
            return None;
        }
        if !matches_default(&known.or_else(configured)?) {
            return None;
        }
        Some(actual.join(self.label()))
    }

    #[cfg(windows)]
    fn configured(self) -> Option<PathBuf> {
        use std::os::windows::ffi::OsStringExt;
        use windows::Win32::{
            System::Com::CoTaskMemFree,
            UI::Shell::{
                FOLDERID_Desktop, FOLDERID_Documents, FOLDERID_Downloads, SHGetKnownFolderPath,
                KF_FLAG_DONT_VERIFY,
            },
        };
        let id = match self {
            Self::Desktop => FOLDERID_Desktop,
            Self::Documents => FOLDERID_Documents,
            Self::Downloads => FOLDERID_Downloads,
        };
        // SAFETY: SHGetKnownFolderPath returns a COM-allocated NUL-terminated
        // path. Copy it before releasing it. No directory is created here.
        unsafe {
            let raw = SHGetKnownFolderPath(&id, KF_FLAG_DONT_VERIFY, None).ok()?;
            let path = std::ffi::OsString::from_wide(raw.as_wide());
            CoTaskMemFree(Some(raw.0.cast()));
            Some(path.into())
        }
    }
}

fn existing_directory(path: PathBuf) -> Option<PathBuf> {
    (path.is_absolute() && path.parent().is_some() && path.is_dir()).then_some(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scoped_default_recovers_all_folders_even_with_a_shadow_directory() {
        let base = std::env::temp_dir();
        let scoped = base.join("scoped");
        let owner = base.join("profile");
        for folder in [Folder::Desktop, Folder::Documents, Folder::Downloads] {
            let default = scoped.join(folder.label());
            let expected = Some(owner.join(folder.label()));
            assert_eq!(
                folder.select_scoped(None, || Some(default.clone()), &scoped, &owner),
                expected
            );
            assert_eq!(
                folder.select_scoped(Some(default), || panic!(), &scoped, &owner),
                expected
            );
            let lower = scoped.join(folder.label().to_ascii_lowercase());
            assert_eq!(
                folder.select_scoped(None, || Some(lower), &scoped, &owner),
                expected
            );
        }
    }

    #[test]
    fn scoped_redirects_are_never_guessed_or_replaced() {
        let base = std::env::temp_dir();
        let scoped = base.join("scoped");
        let owner = base.join("profile");
        for folder in [Folder::Desktop, Folder::Documents, Folder::Downloads] {
            let redirect = owner.join("OneDrive").join(folder.label());
            assert_eq!(
                folder.select_scoped(Some(redirect.clone()), || panic!(), &scoped, &owner),
                Some(redirect.clone())
            );
            for path in [
                redirect,
                scoped.join("other"),
                scoped.join("..").join(folder.label()),
            ] {
                assert_eq!(
                    folder.select_scoped(None, || Some(path), &scoped, &owner),
                    None
                );
            }
            assert_eq!(folder.select_scoped(None, || None, &scoped, &owner), None);
            assert_eq!(
                folder.select_scoped(None, || Some(scoped.join(folder.label())), &scoped, &scoped),
                None
            );
            assert_eq!(
                folder.select_scoped(
                    None,
                    || Some(scoped.join(folder.label())),
                    &scoped,
                    Path::new("relative")
                ),
                None
            );
        }
    }

    #[test]
    fn known_location_must_be_an_existing_absolute_directory() {
        let dir = std::env::temp_dir();
        assert_eq!(existing_directory(dir.clone()), Some(dir));
        let file = std::env::current_exe().unwrap();
        assert_eq!(existing_directory(file.clone()), None);
        assert_eq!(existing_directory(file.join("missing")), None);
        assert_eq!(existing_directory(".".into()), None);
    }
}
