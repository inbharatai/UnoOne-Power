#![deny(unsafe_code)]

use std::io;

fn main() {
    if !is_appcontainer_process() {
        // Keep stdout empty: only the framed protocol is allowed to reach the
        // parent. A direct invocation must not process the supplied module.
        std::process::exit(78);
    }

    let result =
        unoone_smartvm_runtime::serve_one(&mut io::stdin().lock(), &mut io::stdout().lock());
    if result.is_err() {
        std::process::exit(70);
    }
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn is_appcontainer_process() -> bool {
    use std::ptr::null_mut;
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::Security::{GetTokenInformation, TokenIsAppContainer, TOKEN_QUERY};
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    unsafe {
        let mut token = null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 || token.is_null() {
            return false;
        }
        let mut is_appcontainer = 0_i32;
        let mut returned = 0_u32;
        let ok = GetTokenInformation(
            token,
            TokenIsAppContainer,
            &mut is_appcontainer as *mut i32 as *mut _,
            std::mem::size_of::<i32>() as u32,
            &mut returned,
        );
        CloseHandle(token);
        ok != 0 && returned >= std::mem::size_of::<i32>() as u32 && is_appcontainer != 0
    }
}

#[cfg(not(windows))]
fn is_appcontainer_process() -> bool {
    false
}
