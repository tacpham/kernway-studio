//! The PowerShell interpreter of the shell simulator.
//!
//! * [`parse`] turns the script into an [`ast`];
//! * [`engine`] walks it: variables, scopes, functions, pipelines, errors,
//!   the debugger hooks (breakpoints, stepping, frames, the console);
//! * [`cmds`] runs commands: the cmdlets done inside the simulator
//!   (`Write-Host`, `Where-Object`, `Test-Path`…), simulated writes
//!   (`Set-Content`, `Remove-Item`… into the [`vfs`](crate::vfs)),
//!   read-only cmdlets run for real through `pwsh` on the target, and
//!   native programs (`git`, `ls`…);
//! * [`value`] holds PowerShell's rules for values; [`regex`] is the
//!   pattern engine behind `-match` / `-replace` / `-split`.

pub mod ast;
pub mod cmds;
pub mod engine;
pub mod members;
pub mod parse;
pub mod regex;
pub mod value;

#[cfg(test)]
mod tests;
