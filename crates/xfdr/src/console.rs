//! The black window around a console program. Started by a double click, the
//! program shows a window of its own, and this one is only in the way.

#[cfg(windows)]
mod sys {
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::System::Console::{AllocConsole, FreeConsole, GetConsoleProcessList, GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE};

    fn sharers() -> u32 {
        let mut pids = [0u32; 2];
        // SAFETY: the buffer is valid for two elements.
        unsafe { GetConsoleProcessList(pids.as_mut_ptr(), 2) }
    }

    /// Started by a double click: the console belongs to this program alone
    /// and closes together with it.
    pub fn is_own() -> bool {
        sharers() == 1
    }

    /// Windows 11 gives none to a program started by a double click, see the
    /// manifest in `build.rs`. Pipes instead of a console mean another program.
    pub fn is_missing() -> bool {
        let none = |h| {
            // SAFETY: only asks for a handle.
            let h = unsafe { GetStdHandle(h) };
            h.is_null() || h == INVALID_HANDLE_VALUE
        };
        sharers() == 0 && [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE].into_iter().all(none)
    }

    /// There is something to say and nowhere to say it.
    pub fn need() {
        if is_missing() {
            // SAFETY: takes nothing; without a console nothing is printed.
            unsafe { AllocConsole() };
        }
    }

    pub fn drop_own() {
        if is_own() {
            // SAFETY: takes nothing; what is printed later goes nowhere.
            unsafe { FreeConsole() };
        }
    }
}

#[cfg(not(windows))]
mod sys {
    pub fn is_own() -> bool {
        false
    }

    pub fn is_missing() -> bool {
        false
    }

    pub fn need() {}
}

pub use sys::*;

/// Started from a desktop, not from a terminal.
pub fn from_desktop() -> bool {
    if cfg!(windows) {
        return is_own() || is_missing();
    }
    use std::io::IsTerminal;
    !(std::io::stdin().is_terminal() || std::io::stdout().is_terminal() || std::io::stderr().is_terminal()) && crate::web::can_show()
}
