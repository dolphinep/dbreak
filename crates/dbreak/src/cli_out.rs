//! What DBreak says when there is no window: `--help`, `--update`, a wrong
//! argument, a window that could not open.
//!
//! On Windows DBreak is a window app: started from Explorer or typed in a
//! console it has no stdout / stderr, and the text would be lost. It is then
//! shown in a message box. A pipe or a file (`dbreak --help > help.txt`, an
//! MCP client) gets the text as on the other systems.

/// Lines for stdout or stderr. Dropping it shows the message box, if any.
pub(crate) struct CliOut {
    stdout: bool,
    unseen: String,
}

impl CliOut {
    pub(crate) fn stdout() -> Self {
        Self {
            stdout: true,
            unseen: String::new(),
        }
    }

    pub(crate) fn stderr() -> Self {
        Self {
            stdout: false,
            unseen: String::new(),
        }
    }

    #[expect(clippy::print_stdout, reason = "--help belongs on stdout")]
    pub(crate) fn line(&mut self, text: &str) {
        if !connected(self.stdout) {
            self.unseen.push_str(text);
            self.unseen.push('\n');
        } else if self.stdout {
            println!("{text}");
        } else {
            eprintln!("{text}");
        }
    }
}

impl Drop for CliOut {
    fn drop(&mut self) {
        if !self.unseen.is_empty() {
            rfd::MessageDialog::new()
                .set_title("DBreak")
                .set_description(self.unseen.trim_end())
                .show();
        }
    }
}

/// Whether the stream leads anywhere.
#[cfg(windows)]
fn connected(stdout: bool) -> bool {
    use std::os::windows::io::AsRawHandle as _;
    let h = if stdout {
        std::io::stdout().as_raw_handle()
    } else {
        std::io::stderr().as_raw_handle()
    };
    !h.is_null()
}

#[cfg(not(windows))]
fn connected(_stdout: bool) -> bool {
    true
}
