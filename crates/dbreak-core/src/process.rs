//! Starting helper programs.

use std::process::Command;

/// Windows: no console window for a helper program (a window app would flash
/// one for each). Other systems: nothing to do.
pub fn no_window(c: &mut Command) -> &mut Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        c.creation_flags(CREATE_NO_WINDOW);
    }
    c
}
