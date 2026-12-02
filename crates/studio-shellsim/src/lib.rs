//! Shell script simulation: step through a `sh` / `bash` / `zsh` or
//! PowerShell script **without letting it change anything**.
//!
//! # Why simulate
//! A script runs straight on the operating system: one debug run of a deploy
//! script can delete files, restart services or push data to a server. The
//! simulator walks the script itself, like the SQL simulator (`studio-sqlsim`) does for PL/SQL:
//!
//! * control flow, variables, functions, expansions and the shell builtins
//!   (`echo`, `test`, `cd`, `read`, `Write-Host`, `Test-Path`…) run here;
//! * **read-only commands run for real** (`ls`, `cat`, `grep`, `find`,
//!   `git status`, `Get-ChildItem`, `Get-Content`…) where the script would
//!   run — this machine, a Remote Host over SSH, or a Docker container — so
//!   `if` / `case` take the branch they would really take;
//! * **commands that change something never run** (`rm`, `mv`, `cp`,
//!   `mkdir`, `systemctl restart`, `docker run`, `kubectl apply`,
//!   `curl -X POST`, `Remove-Item`, `Set-Content`…): they are previewed
//!   ("would delete 3 files: …") and their effect is kept in a simulated
//!   file system ([`vfs`]), so a later `[ -f x ]` or `cat x` sees it;
//! * a command kernway does not know counts as one that changes something.
//!
//! # Parts
//! * [`target`]: where read-only commands run (local / SSH / Docker);
//! * [`classify`]: which commands only read;
//! * [`vfs`]: the simulated writes;
//! * [`core`]: what both interpreters share (values, events, stepping);
//! * [`sh`]: the POSIX sh / bash / zsh interpreter;
//! * [`ps`]: the PowerShell interpreter;
//! * [`adapter`]: the in-process debug adapter (breakpoints, step,
//!   variables, the Events window);
//! * [`real`]: **Debug (runs for real)** for bash, with the same adapter.

pub mod adapter;
pub mod classify;
pub mod core;
pub mod ps;
pub mod real;
pub mod real_ps;
pub mod sh;
pub mod target;
pub mod vfs;

/// Which language a script is written in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dialect {
    /// POSIX sh, bash, zsh, dash, ksh: one interpreter, bash's rules.
    Sh,
    PowerShell,
}

impl Dialect {
    /// From the launch configuration's `shell`, else the file's extension,
    /// else its `#!` line.
    pub fn detect(shell: Option<&str>, path: &std::path::Path, text: &str) -> Dialect {
        if let Some(s) = shell {
            let s = s.to_ascii_lowercase();
            return if s.contains("pwsh") || s.contains("powershell") || s == "ps" { Dialect::PowerShell } else { Dialect::Sh };
        }
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
        if matches!(ext.as_str(), "ps1" | "psm1" | "psd1") {
            return Dialect::PowerShell;
        }
        let first = text.lines().next().unwrap_or("");
        if first.starts_with("#!") && (first.contains("pwsh") || first.contains("powershell")) {
            return Dialect::PowerShell;
        }
        Dialect::Sh
    }
}
