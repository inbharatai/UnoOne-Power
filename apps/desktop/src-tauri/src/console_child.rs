//! Every child process of a desktop app must never flash a console window.
//! llama-server, whisper, piper, nvidia-smi, wmic, tasklist, reg and
//! powershell are console programs; spawned without CREATE_NO_WINDOW each one
//! opens a visible black console on the desktop (owner-reported 2026-10-22:
//! "two black screens" at app start). All production spawn sites call into
//! here instead of setting creation flags ad hoc.

#[cfg(windows)]
pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// A GUI parent does not automatically give a console child its own visible
/// console.  Omitting CREATE_NO_WINDOW is therefore not enough for cmd.exe or
/// powershell.exe: they can be created successfully with no visible window.
/// Use this only for an explicitly user-requested visible console app.
#[cfg(windows)]
pub const CREATE_NEW_CONSOLE: u32 = 0x0000_0010;

#[cfg(windows)]
pub fn hide_console(command: &mut std::process::Command) -> &mut std::process::Command {
    use std::os::windows::process::CommandExt;
    command.creation_flags(CREATE_NO_WINDOW)
}

#[cfg(windows)]
pub fn show_console(command: &mut std::process::Command) -> &mut std::process::Command {
    use std::os::windows::process::CommandExt;
    command.creation_flags(CREATE_NEW_CONSOLE)
}

#[cfg(windows)]
pub fn hide_console_tokio(command: &mut tokio::process::Command) -> &mut tokio::process::Command {
    // tokio::process::Command's creation_flags is inherent on Windows —
    // importing CommandExt here is redundant (and rustc flags it).
    command.creation_flags(CREATE_NO_WINDOW)
}

#[cfg(not(windows))]
pub fn hide_console(_command: &mut std::process::Command) -> &mut std::process::Command {
    _command
}

#[cfg(not(windows))]
pub fn show_console(_command: &mut std::process::Command) -> &mut std::process::Command {
    _command
}

#[cfg(not(windows))]
pub fn hide_console_tokio(_command: &mut tokio::process::Command) -> &mut tokio::process::Command {
    _command
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn hide_console_spawn_still_works() {
        // get_creation_flags is nightly-only, so verify the flag by actually
        // running a trivial command the way hidden children run: it must
        // spawn and exit 0 with the flag set (no console on a desktop).
        let out = hide_console(std::process::Command::new("cmd.exe").args(["/c", "exit 0"]))
            .status()
            .expect("hidden child spawns");
        assert!(out.success());
    }
}
