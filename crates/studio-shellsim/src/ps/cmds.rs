//! Running commands: how a command name is resolved, and what each kind does.
//!
//! In order:
//! 1. **functions** of the script;
//! 2. **script files** (`./lib.ps1`, `. ./lib.ps1`): interpreted here too;
//! 3. **cmdlets done inside the simulator** ([`BUILTINS`]): output, input,
//!    the location, paths, pipeline cmdlets, variables, JSON…, and the
//!    **simulated writes** that keep their effect in the [`Vfs`](crate::vfs::Vfs)
//!    (`Set-Content`, `New-Item`, `Remove-Item`, `Copy-Item`…);
//! 4. **other cmdlets**: [`classify::ps`] decides. Read-only ones run for
//!    real through `pwsh` on the target (their output comes back as JSON);
//!    any other is previewed only ([`Event::Write`]);
//! 5. **native programs** (`git`, `ls`, `./build.sh`): [`classify::sh`]
//!    decides the same way; reads run through the target's `sh`.

use super::ast::{Arg, CmdName, Command, Redir};
use super::engine::{EArg, ErrMode, Flow, Ps, R, items_keep_null};
use super::members::{extension, leaf, parent};
use super::value::{self as v, collapse, field, host_lines, items, ps_literal, to_str, truthy};
use crate::classify::{self, Kind};
use crate::core::{Event, Val, clip};
use crate::target::{ps_quote, quote};
use crate::vfs::{Entry, absolute};

/// Cmdlets the simulator does itself (canonical names, lower-case).
const BUILTINS: &[&str] = &[
    "write-host", "write-output", "write-verbose", "write-debug", "write-warning", "write-information", "write-error", "read-host", "start-sleep", "set-location", "push-location", "pop-location", "get-location",
    "test-path", "get-content", "join-path", "split-path", "foreach-object", "where-object", "select-object", "sort-object", "measure-object", "group-object", "new-object", "set-variable", "new-variable",
    "get-variable", "remove-variable", "clear-variable", "out-null", "out-string", "out-host", "out-default", "format-table", "format-list", "format-wide", "convertto-json", "convertfrom-json",
    "invoke-expression", "invoke-command", "add-member", "set-strictmode", "clear-host", "write-progress", "set-psdebug", "import-module", "add-type", "tee-object", "get-childitem", "get-item", "set-content",
    "add-content", "clear-content", "out-file", "new-item", "remove-item", "copy-item", "move-item", "rename-item", "exit",
];

/// PowerShell's approved verbs: `Verb-Noun` with one of these is a cmdlet;
/// anything else with a `-` (`apt-get`, `docker-compose`) is a program.
const VERBS: &[&str] = &[
    "add", "approve", "assert", "backup", "block", "build", "checkpoint", "clear", "close", "compare", "complete", "compress", "confirm", "connect", "convert", "convertfrom", "convertto", "copy", "debug",
    "deny", "deploy", "disable", "disconnect", "dismount", "edit", "enable", "enter", "exit", "expand", "export", "find", "foreach", "format", "get", "grant", "group", "hide", "import", "initialize",
    "install", "invoke", "join", "limit", "lock", "measure", "merge", "mount", "move", "new", "open", "optimize", "out", "ping", "pop", "protect", "publish", "push", "read", "receive", "redo", "register",
    "remove", "rename", "repair", "request", "reset", "resize", "resolve", "restart", "restore", "resume", "revoke", "save", "search", "select", "send", "set", "show", "skip", "sort", "split", "start", "step",
    "stop", "submit", "suspend", "switch", "sync", "tee", "test", "trace", "unblock", "undo", "uninstall", "unlock", "unprotect", "unpublish", "unregister", "update", "use", "wait", "watch", "where", "write",
];

/// Aliases on every platform.
const ALIASES: &[(&str, &str)] = &[
    ("gci", "Get-ChildItem"), ("dir", "Get-ChildItem"), ("gc", "Get-Content"), ("type", "Get-Content"), ("cd", "Set-Location"), ("chdir", "Set-Location"), ("sl", "Set-Location"), ("pwd", "Get-Location"),
    ("gl", "Get-Location"), ("pushd", "Push-Location"), ("popd", "Pop-Location"), ("echo", "Write-Output"), ("write", "Write-Output"), ("?", "Where-Object"), ("where", "Where-Object"), ("%", "ForEach-Object"),
    ("foreach", "ForEach-Object"), ("select", "Select-Object"), ("measure", "Measure-Object"), ("group", "Group-Object"), ("ft", "Format-Table"), ("fl", "Format-List"), ("fw", "Format-Wide"),
    ("del", "Remove-Item"), ("erase", "Remove-Item"), ("rd", "Remove-Item"), ("ri", "Remove-Item"), ("copy", "Copy-Item"), ("cpi", "Copy-Item"), ("move", "Move-Item"), ("mi", "Move-Item"),
    ("ren", "Rename-Item"), ("rni", "Rename-Item"), ("ni", "New-Item"), ("clc", "Clear-Content"), ("iex", "Invoke-Expression"), ("icm", "Invoke-Command"), ("iwr", "Invoke-WebRequest"),
    ("irm", "Invoke-RestMethod"), ("sv", "Set-Variable"), ("set", "Set-Variable"), ("gv", "Get-Variable"), ("rv", "Remove-Variable"), ("gi", "Get-Item"), ("gp", "Get-ItemProperty"), ("gps", "Get-Process"),
    ("gsv", "Get-Service"), ("gcm", "Get-Command"), ("gm", "Get-Member"), ("sls", "Select-String"), ("cls", "Clear-Host"), ("clear", "Clear-Host"), ("h", "Get-History"), ("history", "Get-History"),
    ("oh", "Out-Host"), ("ogv", "Out-GridView"), ("epal", "Export-Alias"), ("ipmo", "Import-Module"), ("saps", "Start-Process"), ("spps", "Stop-Process"), ("sasv", "Start-Service"), ("spsv", "Stop-Service"),
    // Start-Sleep, never the native `sleep`: a simulation does not wait.
    ("sleep", "Start-Sleep"),
];

/// Aliases only on Windows (on macOS / Linux these names are the native programs).
const WINDOWS_ALIASES: &[(&str, &str)] = &[
    ("ls", "Get-ChildItem"), ("cat", "Get-Content"), ("cp", "Copy-Item"), ("mv", "Move-Item"), ("rm", "Remove-Item"), ("rmdir", "Remove-Item"), ("ps", "Get-Process"), ("kill", "Stop-Process"),
    ("sort", "Sort-Object"), ("tee", "Tee-Object"), ("diff", "Compare-Object"), ("ac", "Add-Content"), ("start", "Start-Process"), ("man", "Get-Help"), ("mount", "New-PSDrive"),
];

/// Parameters every cmdlet takes.
const COMMON_VALUES: &[&str] = &["erroraction", "ea=erroraction", "errorvariable", "ev=errorvariable", "warningaction", "wa=warningaction", "warningvariable", "outvariable", "ov=outvariable", "informationaction", "ia=informationaction", "informationvariable", "pipelinevariable", "outbuffer"];
const COMMON_SWITCHES: &[&str] = &["verbose", "vb=verbose", "debug", "db=debug", "whatif", "confirm"];

/// Arguments bound to a cmdlet's parameters.
#[derive(Default, Debug)]
pub(super) struct Bound {
    named: Vec<(String, Val)>,
    pos: Vec<Val>,
}

impl Bound {
    fn get(&self, n: &str) -> Option<&Val> {
        self.named.iter().find(|(k, _)| k == n).map(|(_, v)| v)
    }

    fn has(&self, n: &str) -> bool {
        self.get(n).is_some_and(truthy)
    }

    fn str(&self, n: &str) -> Option<String> {
        self.get(n).map(to_str)
    }

    /// A named value, else the positional one at `k`.
    fn named_or_pos(&self, n: &str, k: usize) -> Option<Val> {
        self.get(n).cloned().or_else(|| self.pos.get(k).cloned())
    }
}

/// Bind `args` (`values`: parameters that take a value, `switches`: flags;
/// entries are `name` or `alias=name`).
fn bind(args: Vec<EArg>, values: &[&str], switches: &[&str]) -> Bound {
    let resolve = |n: &str| -> (String, bool) {
        let n = n.to_ascii_lowercase();
        let all = values.iter().chain(COMMON_VALUES).map(|e| (*e, false)).chain(switches.iter().chain(COMMON_SWITCHES).map(|e| (*e, true)));
        let entries: Vec<(&str, &str, bool)> = all.map(|(e, sw)| match e.split_once('=') {
            Some((a, c)) => (a, c, sw),
            None => (e, e, sw),
        }).collect();
        if let Some((_, c, sw)) = entries.iter().find(|(a, _, _)| *a == n) {
            return (c.to_string(), *sw);
        }
        let hits: Vec<&(&str, &str, bool)> = entries.iter().filter(|(a, _, _)| a.starts_with(n.as_str())).collect();
        let mut canon: Vec<&str> = hits.iter().map(|(_, c, _)| *c).collect();
        canon.dedup();
        if canon.len() == 1 {
            return (canon[0].to_string(), hits[0].2);
        }
        (n, false)
    };
    let mut b = Bound::default();
    let mut it = args.into_iter().peekable();
    while let Some(a) = it.next() {
        match a {
            EArg::Val(v) => b.pos.push(v),
            EArg::Name(n, val) => {
                let (canon, switch) = resolve(&n);
                let v = match val {
                    Some(v) => v,
                    None if switch => Val::Bool(true),
                    None => match it.next_if(|a| matches!(a, EArg::Val(_))) {
                        Some(EArg::Val(v)) => v,
                        _ => Val::Bool(true),
                    },
                };
                b.named.push((canon, v));
            }
        }
    }
    b
}

/// What runs on the target for a read-only cmdlet: the call, its output
/// flattened (objects → their simple properties) and errors collected, all
/// as one JSON line. (`Runner::pwsh` hands it to pwsh in one line.)
const WRAP: &str = r#"$ErrorActionPreference = 'Continue'
$__kwErr = [System.Collections.Generic.List[string]]::new()
$__kwOut = [System.Collections.Generic.List[object]]::new()
function __kwFlat($o) {
  if ($null -eq $o -or $o -is [string] -or $o -is [bool] -or $o -is [int] -or $o -is [long] -or $o -is [double] -or $o -is [decimal] -or $o -is [datetime]) { return ,$o }
  if ($o -is [ValueType] -or $o -is [version] -or $o -is [uri]) { return ,"$o" }
  $t = $o.GetType().FullName
  if ($t -eq 'System.Management.Automation.PSCustomObject' -or $o -is [System.Collections.IDictionary]) { return ,$o }
  if ($o -is [System.Collections.IList]) { return ,@($o | ForEach-Object { __kwFlat $_ }) }
  $h = [ordered]@{}
  foreach ($p in $o.PSObject.Properties) {
    try { $v = $p.Value } catch { $v = $null }
    if ($null -eq $v -or $v -is [string] -or $v -is [bool] -or $v -is [int] -or $v -is [long] -or $v -is [double] -or $v -is [datetime]) { $h[$p.Name] = $v }
    else { $h[$p.Name] = "$v" }
  }
  return ,[pscustomobject]$h
}
try {
  & { __CALL__ } 2>&1 | ForEach-Object {
    if ($_ -is [System.Management.Automation.ErrorRecord]) { $__kwErr.Add($_.ToString()) } else { $__kwOut.Add((__kwFlat $_)) }
  }
} catch { $__kwErr.Add($_.ToString()) }
[Console]::Out.Write((ConvertTo-Json -InputObject ([ordered]@{ out = @($__kwOut); err = @($__kwErr) }) -Depth 6 -Compress))
"#;

impl Ps {
    // ---- helpers ----

    /// A path made absolute against the simulated current folder (`~` = home).
    pub(super) fn abs(&self, p: &str) -> String {
        let p = if p == "~" {
            self.home()
        } else if let Some(r) = p.strip_prefix("~/").or_else(|| p.strip_prefix("~\\")) {
            format!("{}/{r}", self.home())
        } else {
            p.to_string()
        };
        absolute(&self.cwd, &p)
    }

    /// A command that changes something: not run; shown with what it would do.
    pub(super) fn simulated(&mut self, command: String, effect: String) {
        self.writes += 1;
        let at = self.loc();
        let place = self.place();
        self.event(Event::Write { at, command, effect, place });
        self.ok = true;
    }

    pub(super) fn skipped(&mut self, what: String) {
        let at = self.loc();
        self.event(Event::Skipped { at, what });
    }

    fn ran_event(&mut self, command: String, output: String, code: i32, note: String) {
        self.ran += 1;
        let at = self.loc();
        let place = self.place();
        self.event(Event::Ran { at, command, output, code, place, note });
    }

    /// Run PowerShell code on the target through [`WRAP`]: (output, errors).
    pub(super) fn run_pwsh(&mut self, call: &str) -> R<(Vec<Val>, Vec<String>)> {
        let script = WRAP.replace("__CALL__", call);
        let place = self.place();
        let out = self.runner.pwsh(&script, &self.cwd, &self.env).map_err(|e| self.rt(format!("could not run PowerShell ({}) on {place}: {e}", self.runner.pwsh)))?;
        let Some(k) = out.stdout.find("{\"out\":") else {
            let why = if out.stderr.trim().is_empty() { out.stdout.clone() } else { out.stderr.clone() };
            return Err(self.rt(format!("PowerShell on {place} gave no result: {}", clip(why.trim(), 400))));
        };
        let json = out.stdout[k..].split('\u{1b}').next().unwrap_or("").trim();
        let j: serde_json::Value = serde_json::from_str(json).map_err(|e| self.rt(format!("unreadable result from PowerShell on {place}: {e}")))?;
        let vals = j["out"].as_array().map(|a| a.iter().map(v::from_json).collect()).unwrap_or_default();
        let errs = j["err"].as_array().map(|a| a.iter().map(|e| e.as_str().unwrap_or("").to_string()).collect()).unwrap_or_default();
        Ok((vals, errs))
    }

    /// One value computed for real on the target (`[datetime]::Now`): only for read-only code.
    pub(super) fn real_value(&mut self, code: &str) -> R<Val> {
        let (vals, _) = self.run_pwsh(code)?;
        Ok(collapse(vals))
    }

    /// Is there a file (`Some(false)`) or folder (`Some(true)`) at `abs`? The simulation first.
    pub(super) fn exists(&mut self, abs: &str) -> R<Option<bool>> {
        match self.vfs.get(abs) {
            Some(Entry::File(_)) => return Ok(Some(false)),
            Some(Entry::Dir) => return Ok(Some(true)),
            Some(Entry::Deleted) => return Ok(None),
            None => {}
        }
        if self.runner.is_local() {
            return Ok(std::fs::metadata(abs).ok().map(|m| m.is_dir()));
        }
        let q = ps_quote(abs);
        let r = self.real_value(&format!("if (Test-Path -LiteralPath {q} -PathType Container) {{ 'd' }} elseif (Test-Path -LiteralPath {q}) {{ 'f' }} else {{ 'n' }}"))?;
        Ok(match to_str(&r).as_str() {
            "d" => Some(true),
            "f" => Some(false),
            _ => None,
        })
    }

    /// A file's text: the simulated one, else the real one (None: no such file).
    pub(super) fn read_file(&mut self, abs: &str) -> R<Option<String>> {
        match self.vfs.get(abs) {
            Some(Entry::File(t)) => return Ok(Some(t.clone())),
            Some(_) => return Ok(None),
            None => {}
        }
        if self.runner.is_local() {
            return Ok(match std::fs::metadata(abs) {
                Ok(m) if m.is_file() => std::fs::read(abs).ok().map(|b| String::from_utf8_lossy(&b).into_owned()),
                _ => None,
            });
        }
        let (vals, errs) = self.run_pwsh(&format!("Get-Content -Raw -LiteralPath {}", ps_quote(abs)))?;
        Ok(if errs.is_empty() { Some(to_str(&collapse(vals))) } else { None })
    }

    /// The entries of a folder (name, is a folder), real ones with the simulated changes on top.
    pub(super) fn list_dir(&mut self, dir: &str) -> R<Vec<(String, bool)>> {
        let mut list: Vec<(String, bool)> = match self.vfs.get(dir) {
            Some(Entry::Deleted) | Some(Entry::File(_)) => return Ok(vec![]),
            _ if self.runner.is_local() => std::fs::read_dir(dir).map(|rd| rd.flatten().map(|e| (e.file_name().to_string_lossy().into_owned(), e.file_type().map(|t| t.is_dir()).unwrap_or(false))).collect()).unwrap_or_default(),
            _ => {
                let (vals, _) = self.run_pwsh(&format!("Get-ChildItem -LiteralPath {} -Force | ForEach-Object {{ [pscustomobject]@{{ n = $_.Name; d = $_.PSIsContainer }} }}", ps_quote(dir)))?;
                vals.iter().filter_map(|x| match x {
                    Val::Map(m) => Some((field(m, "n").map(to_str).unwrap_or_default(), field(m, "d").is_some_and(truthy))),
                    _ => None,
                }).collect()
            }
        };
        for (name, e) in self.vfs.children(dir) {
            list.retain(|(n, _)| *n != name);
            match e {
                Entry::File(_) => list.push((name, false)),
                Entry::Dir => list.push((name, true)),
                Entry::Deleted => {}
            }
        }
        list.sort();
        Ok(list)
    }

    /// Paths matching `abs` (wildcards in the last part only).
    fn glob(&mut self, abs: &str) -> R<Vec<(String, bool)>> {
        let name = leaf(abs);
        if !v::has_wildcard(name) {
            return Ok(self.exists(abs)?.map(|d| vec![(abs.to_string(), d)]).unwrap_or_default());
        }
        let dir = parent(abs);
        let dir = if dir.is_empty() { self.cwd.clone() } else { dir };
        let pat = name.to_string();
        Ok(self.list_dir(&dir)?.into_iter().filter(|(n, _)| v::like(n, &pat, false)).map(|(n, d)| (format!("{}/{n}", dir.trim_end_matches('/')), d)).collect())
    }

    /// Write a file in the simulation (the parent folder must exist).
    pub(super) fn write_file(&mut self, command: &str, abs: &str, text: String, append: bool) -> R<()> {
        let par = parent(abs);
        if !par.is_empty() && self.exists(&par)? != Some(true) {
            return self.soft_error(&format!("Could not find a part of the path '{abs}'."), "System.IO.DirectoryNotFoundException");
        }
        if self.exists(abs)? == Some(true) {
            return self.soft_error(&format!("Access to the path '{abs}' is denied (it is a folder)."), "System.UnauthorizedAccessException");
        }
        let (lines, bytes) = (text.lines().count(), text.len());
        if append && self.vfs.get(abs).is_none() {
            let real = self.read_file(abs)?.unwrap_or_default();
            self.vfs.append_to_real(abs, real, &text);
        } else {
            self.vfs.write(abs, text, append);
        }
        let effect = format!("{} {lines} line(s) ({bytes} bytes) {} {abs}", if append { "append" } else { "write" }, if append { "to" } else { "into" });
        self.simulated(command.to_string(), effect);
        Ok(())
    }

    pub(super) fn write_err_file(&mut self, abs: &str, msg: &str, append: bool) {
        let append = append || self.vfs.get(abs).is_some();
        if append && self.vfs.get(abs).is_none() {
            self.vfs.append_to_real(abs, String::new(), &format!("{msg}\n"));
        } else {
            self.vfs.write(abs, format!("{msg}\n"), append);
        }
        self.simulated(format!("2> {abs}"), format!("write an error message into {abs}"));
    }

    // ---- commands ----

    fn eval_args(&mut self, args: &[Arg]) -> R<Vec<EArg>> {
        let mut out = vec![];
        for a in args {
            match a {
                Arg::Param(n, None) => out.push(EArg::Name(n.clone(), None)),
                Arg::Param(n, Some(e)) => {
                    let v = self.eval(e)?;
                    out.push(EArg::Name(n.clone(), Some(v)));
                }
                Arg::Value(e) => {
                    let v = self.eval(e)?;
                    out.push(EArg::Val(v));
                }
                Arg::Splat(name) => match self.lookup(name) {
                    Some(Val::Map(m)) => out.extend(m.into_iter().filter(|(k, _)| !k.starts_with('#')).map(|(k, v)| EArg::Name(k, Some(v)))),
                    Some(Val::List(l)) => out.extend(l.into_iter().map(EArg::Val)),
                    Some(v) => out.push(EArg::Val(v)),
                    None => {}
                },
            }
        }
        Ok(out)
    }

    /// Where the error stream of a command goes, from its redirections.
    fn err_target(&mut self, redirs: &[Redir]) -> R<ErrMode> {
        let mut mode = ErrMode::Host;
        for r in redirs.iter().filter(|r| r.stream == 2 || r.stream == 0) {
            mode = match &r.target {
                None => ErrMode::Merge,
                Some(t) => match self.eval(t)? {
                    Val::Null => ErrMode::Null,
                    p => ErrMode::File(self.abs(&to_str(&p)), r.append),
                },
            };
        }
        Ok(mode)
    }

    /// `> file` / `>> file` / `> $null` on the output.
    pub(super) fn redirect_out(&mut self, out: Vec<Val>, redirs: &[Redir]) -> R<Vec<Val>> {
        let mut out = out;
        for r in redirs.iter().filter(|r| r.stream == 1 || r.stream == 0) {
            let Some(t) = &r.target else { continue };
            let tv = self.eval(t)?;
            if tv == Val::Null {
                out = vec![];
                continue;
            }
            let abs = self.abs(&to_str(&tv));
            let lines = host_lines(&out);
            let text = if lines.is_empty() { String::new() } else { format!("{}\n", lines.join("\n")) };
            self.write_file(&format!("{} {}", if r.append { ">>" } else { ">" }, to_str(&tv)), &abs, text, r.append)?;
            out = vec![];
        }
        Ok(out)
    }

    pub(super) fn command(&mut self, c: &Command, input: Option<Vec<Val>>) -> R<Vec<Val>> {
        let args = self.eval_args(&c.args)?;
        let mode = self.err_target(&c.redirs)?;
        let ea = erroraction(&args);
        let saved = (std::mem::replace(&mut self.err_mode, mode), std::mem::take(&mut self.merged), std::mem::replace(&mut self.ea, ea));
        let r = (|| -> R<Vec<Val>> {
            match &c.name {
                CmdName::Word(w) => self.dispatch(w, c.dot, args, input),
                CmdName::Expr(e) => {
                    let val = self.eval(e)?;
                    match self.get_block(&val) {
                        Some(b) => self.call("<ScriptBlock>", &b, args, input, c.dot, None),
                        None => {
                            let name = to_str(&val);
                            self.dispatch(&name, c.dot, args, input)
                        }
                    }
                }
            }
        })();
        let merged = std::mem::replace(&mut self.merged, saved.1);
        self.err_mode = saved.0;
        self.ea = saved.2;
        let mut out = r?;
        // `Add-Member -InputObject $o …` changes `$o`.
        if self.member_added.is_some()
            && let Some(target) = input_var(&c.args)
            && let Some(obj) = self.member_added.take()
        {
            self.set_var(target, obj);
        }
        out.extend(merged);
        self.redirect_out(out, &c.redirs)
    }

    fn alias(&self, lower: &str) -> Option<&'static str> {
        ALIASES.iter().chain(if self.windows { WINDOWS_ALIASES } else { &[] }).find(|(a, _)| *a == lower).map(|(_, c)| *c)
    }

    fn dispatch(&mut self, name: &str, dot: bool, mut args: Vec<EArg>, input: Option<Vec<Val>>) -> R<Vec<Val>> {
        let lower = name.to_ascii_lowercase();
        if let Some(f) = self.funcs.get(&lower).cloned() {
            return self.call(&f.name, &f.body, args, input, dot, None);
        }
        if lower.ends_with(".ps1") {
            return self.run_file(name, args, input, dot);
        }
        if lower == "mkdir" || lower == "md" {
            args.push(EArg::Name("ItemType".into(), Some(Val::Str("Directory".into()))));
            return self.builtin("new-item", "New-Item", args, input);
        }
        let canon = self.alias(&lower).map(str::to_string).unwrap_or_else(|| name.to_string());
        let cl = canon.to_ascii_lowercase();
        if BUILTINS.contains(&cl.as_str()) {
            return self.builtin(&cl, &canon, args, input);
        }
        if is_cmdlet(&canon) {
            let shown = render_args(&args);
            return match classify::ps(&canon, &shown, &self.reads) {
                Kind::Read => self.real_cmdlet(&canon, &args, input),
                Kind::Write(effect) => {
                    self.simulated(format!("{canon}{}", ps_args(&args)), effect);
                    Ok(vec![])
                }
            };
        }
        self.native(name, args, input)
    }

    /// `./other.ps1 args` / `. ./lib.ps1`: interpreted like the script.
    fn run_file(&mut self, name: &str, args: Vec<EArg>, input: Option<Vec<Val>>, dot: bool) -> R<Vec<Val>> {
        let abs = self.abs(name);
        let Some(text) = self.read_file(&abs)? else {
            return Err(self.rt_typed(format!("The term '{name}' is not recognized as a name of a cmdlet, function, script file, or executable program."), "System.Management.Automation.CommandNotFoundException"));
        };
        let block = super::parse::parse(&text, 1).map_err(|e| self.rt(format!("{name}: {e}")))?;
        let block = std::sync::Arc::new(block);
        let shown = leaf(&abs).to_string();
        self.call(&shown, &block, args, input, dot, Some(std::path::PathBuf::from(&abs)))
    }

    /// A read-only cmdlet, run for real on the target.
    fn real_cmdlet(&mut self, name: &str, args: &[EArg], input: Option<Vec<Val>>) -> R<Vec<Val>> {
        let call = format!("{name}{}", ps_args(args));
        let code = match &input {
            Some(i) if !i.is_empty() => format!("@({}) | {call}", i.iter().map(|x| ps_literal(x, true)).collect::<Vec<_>>().join(", ")),
            _ => call.clone(),
        };
        let (vals, errs) = self.run_pwsh(&code)?;
        let mut summary = host_lines(&vals);
        if summary.len() > 40 {
            let more = summary.len() - 40;
            summary.truncate(40);
            summary.push(format!("… {more} more line(s)"));
        }
        let note = if input.as_ref().is_some_and(|i| !i.is_empty()) { format!("with {} pipeline input item(s) from the script", input.as_ref().map(|i| i.len()).unwrap_or(0)) } else { String::new() };
        let note = match (note.is_empty(), errs.first()) {
            (_, Some(e)) if note.is_empty() => clip(e, 300),
            (false, Some(e)) => format!("{note}; {}", clip(e, 300)),
            _ => note,
        };
        self.ran_event(call, summary.join("\n").trim().to_string(), if errs.is_empty() { 0 } else { 1 }, note);
        self.ok = true;
        for e in errs {
            self.soft_error(&e, "System.Management.Automation.RuntimeException")?;
        }
        Ok(vals)
    }

    /// A native program (`git`, `ls`, `./deploy.sh`).
    fn native(&mut self, name: &str, args: Vec<EArg>, input: Option<Vec<Val>>) -> R<Vec<Val>> {
        let mut argv = vec![name.to_string()];
        for a in &args {
            match a {
                EArg::Name(n, None) => argv.push(format!("-{n}")),
                EArg::Name(n, Some(x)) => argv.push(format!("-{n}:{}", to_str(x))),
                EArg::Val(Val::List(l)) => argv.extend(l.iter().map(to_str)),
                EArg::Val(x) => argv.push(to_str(x)),
            }
        }
        let line = argv.iter().map(|a| quote(a)).collect::<Vec<_>>().join(" ");
        match classify::sh(&argv, &self.reads) {
            Kind::Read => {
                let stdin = input.map(|i| {
                    let l = host_lines(&i);
                    if l.is_empty() { String::new() } else { format!("{}\n", l.join("\n")) }
                });
                let o = self.runner.sh(&line, &self.cwd, &self.env, stdin.as_deref().unwrap_or("")).map_err(|e| self.rt(format!("{name}: {e}")))?;
                if o.code == 127 && o.stdout.is_empty() {
                    self.ran_event(line, o.stderr.trim().to_string(), 127, "not found".into());
                    return Err(self.rt_typed(format!("The term '{name}' is not recognized as a name of a cmdlet, function, script file, or executable program."), "System.Management.Automation.CommandNotFoundException"));
                }
                let shown = if o.stderr.is_empty() { o.stdout.clone() } else { format!("{}{}", o.stdout, o.stderr) };
                self.ran_event(line, shown.trim_end().to_string(), o.code, String::new());
                self.last_exit = Some(o.code as i64);
                let mut out: Vec<Val> = o.stdout.lines().map(|l| Val::Str(l.to_string())).collect();
                if !o.stderr.is_empty() {
                    match self.err_mode.clone() {
                        ErrMode::Host => self.print(o.stderr.clone(), true),
                        ErrMode::Null => {}
                        ErrMode::Merge => out.extend(o.stderr.lines().map(|l| Val::Str(l.to_string()))),
                        ErrMode::File(p, append) => self.write_err_file(&p, o.stderr.trim_end(), append),
                    }
                }
                self.ok = o.code == 0;
                Ok(out)
            }
            Kind::Write(effect) => {
                self.native_effects(&argv);
                self.simulated(line, effect);
                self.last_exit = Some(0);
                Ok(vec![])
            }
        }
    }

    /// The file effects of the simple native writes (`mkdir`, `touch`, `rm`), in the simulation.
    fn native_effects(&mut self, argv: &[String]) {
        let cmd = argv[0].rsplit('/').next().unwrap_or(&argv[0]);
        let operands: Vec<String> = argv[1..].iter().filter(|a| !a.starts_with('-')).map(|a| self.abs(a)).collect();
        match cmd {
            "mkdir" => operands.iter().for_each(|p| self.vfs.mkdir(p)),
            "touch" => {
                for p in operands {
                    if self.exists(&p).ok().flatten().is_none() {
                        self.vfs.write(&p, String::new(), false);
                    }
                }
            }
            "rm" | "rmdir" | "unlink" => operands.iter().for_each(|p| self.vfs.delete(p)),
            _ => {}
        }
    }

    // ---- cmdlets done here ----

    fn builtin(&mut self, name: &str, shown: &str, args: Vec<EArg>, input: Option<Vec<Val>>) -> R<Vec<Val>> {
        let inp = || input.clone().unwrap_or_default();
        match name {
            "write-host" => {
                let b = bind(args, &["foregroundcolor", "fore=foregroundcolor", "fg=foregroundcolor", "backgroundcolor", "bg=backgroundcolor", "separator", "object"], &["nonewline"]);
                let mut vals = b.pos.clone();
                if let Some(o) = b.get("object") {
                    vals.insert(0, o.clone());
                }
                if vals.is_empty() {
                    vals = inp();
                }
                let sep = b.str("separator").unwrap_or_else(|| " ".into());
                let text = vals
                    .iter()
                    .map(|x| match x {
                        Val::List(l) => l.iter().map(to_str).collect::<Vec<_>>().join(&sep),
                        x => to_str(x),
                    })
                    .collect::<Vec<_>>()
                    .join(&sep);
                self.print(if b.has("nonewline") { text } else { format!("{text}\n") }, false);
                Ok(vec![])
            }
            "write-output" => {
                let b = bind(args, &["inputobject"], &["noenumerate"]);
                let mut out = inp();
                let vals: Vec<Val> = b.get("inputobject").cloned().into_iter().chain(b.pos.iter().cloned()).collect();
                for x in vals {
                    if b.has("noenumerate") {
                        out.push(x);
                    } else {
                        out.extend(items_keep_null(x));
                    }
                }
                Ok(out)
            }
            "write-verbose" | "write-debug" | "write-warning" | "write-information" => {
                let b = bind(args, &["message", "messagedata", "tags"], &[]);
                let msg = b.named_or_pos("message", 0).or_else(|| b.get("messagedata").cloned()).map(|x| to_str(&x)).unwrap_or_default();
                let (show, prefix) = match name {
                    "write-verbose" => (b.has("verbose") || self.pref("VerbosePreference", "silentlycontinue") == "continue", "VERBOSE: "),
                    "write-debug" => (b.has("debug") || self.pref("DebugPreference", "silentlycontinue") == "continue", "DEBUG: "),
                    "write-warning" => {
                        let a = b.str("warningaction").map(|s| s.to_ascii_lowercase()).unwrap_or_else(|| self.pref("WarningPreference", "continue"));
                        (!matches!(a.as_str(), "silentlycontinue" | "ignore"), "WARNING: ")
                    }
                    _ => {
                        let a = b.str("informationaction").map(|s| s.to_ascii_lowercase()).unwrap_or_else(|| self.pref("InformationPreference", "silentlycontinue"));
                        (a == "continue", "")
                    }
                };
                if show {
                    self.print(format!("{prefix}{msg}\n"), false);
                }
                Ok(vec![])
            }
            "write-error" => {
                let b = bind(args, &["message", "exception", "errorrecord", "category", "errorid", "targetobject", "recommendedaction", "categoryreason"], &[]);
                if let Some(rec) = b.get("errorrecord").filter(|r| v::is_error(r)).cloned() {
                    let msg = v::error_message(&rec);
                    self.soft_error(&msg, "Microsoft.PowerShell.Commands.WriteErrorException")?;
                    return Ok(vec![]);
                }
                let msg = b.named_or_pos("message", 0).or_else(|| b.get("exception").cloned()).map(|x| match &x {
                    Val::Map(m) => field(m, "Message").map(to_str).unwrap_or_else(|| to_str(&x)),
                    x => to_str(x),
                });
                let msg = msg.or_else(|| input.as_ref().map(|i| to_str(&collapse(i.clone())))).unwrap_or_default();
                self.soft_error(&msg, "Microsoft.PowerShell.Commands.WriteErrorException")?;
                Ok(vec![])
            }
            "read-host" => {
                let b = bind(args, &["prompt"], &["assecurestring", "maskinput"]);
                let prompt = b.named_or_pos("prompt", 0).map(|x| to_str(&x)).unwrap_or_default();
                let answer = self.input.pop_front();
                let shown = match &answer {
                    Some(a) if b.has("assecurestring") || b.has("maskinput") => "*".repeat(a.chars().count()),
                    Some(a) => a.clone(),
                    None => "(no input left: empty)".into(),
                };
                self.print(if prompt.is_empty() { format!("> {shown}\n") } else { format!("{prompt}: {shown}\n") }, false);
                Ok(vec![Val::Str(answer.unwrap_or_default())])
            }
            "start-sleep" => {
                let b = bind(args, &["seconds", "milliseconds", "duration"], &[]);
                let what = match (b.get("milliseconds"), b.named_or_pos("seconds", 0)) {
                    (Some(ms), _) => format!("slept {} ms (skipped)", to_str(ms)),
                    (None, Some(s)) => format!("slept {} s (skipped)", to_str(&s)),
                    _ => "slept (skipped)".into(),
                };
                self.skipped(what);
                Ok(vec![])
            }
            "set-location" | "push-location" => {
                let b = bind(args, &["path", "literalpath", "lp=literalpath", "stackname"], &["passthru"]);
                let p = b.get("literalpath").or(b.get("path")).cloned().or_else(|| b.pos.first().cloned()).map(|x| to_str(&x));
                let target = match p.as_deref() {
                    None | Some("") | Some("~") => self.home(),
                    Some(p) => self.abs(p),
                };
                match self.exists(&target)? {
                    Some(true) => {
                        if name == "push-location" {
                            let cur = self.cwd.clone();
                            self.dir_stack.push(cur);
                        }
                        self.cwd = target;
                        self.ok = true;
                    }
                    _ => self.soft_error(&format!("Cannot find path '{target}' because it does not exist."), "System.Management.Automation.ItemNotFoundException")?,
                }
                Ok(if b.has("passthru") { vec![Val::Str(self.cwd.clone())] } else { vec![] })
            }
            "pop-location" => {
                if let Some(d) = self.dir_stack.pop() {
                    self.cwd = d;
                }
                Ok(vec![])
            }
            "get-location" => Ok(vec![Val::Str(self.cwd.clone())]),
            "test-path" => {
                let b = bind(args, &["path", "literalpath", "lp=literalpath", "pathtype", "type=pathtype", "filter", "include", "exclude", "olderthan", "newerthan"], &["isvalid"]);
                let literal = b.get("literalpath").is_some();
                let mut paths: Vec<Val> = b.get("literalpath").or(b.get("path")).cloned().or_else(|| b.pos.first().cloned()).map(items).unwrap_or_else(inp);
                if paths.is_empty() {
                    paths = inp();
                }
                let ty = b.str("pathtype").unwrap_or_default().to_ascii_lowercase();
                let mut out = vec![];
                for p in paths {
                    let ps = to_str(&p);
                    if b.has("isvalid") {
                        out.push(Val::Bool(!ps.is_empty()));
                        continue;
                    }
                    if ps.is_empty() {
                        return Err(self.rt_typed("Cannot bind argument to parameter 'Path' because it is an empty string.", "System.Management.Automation.ParameterBindingException"));
                    }
                    let abs = self.abs(&ps);
                    let known = self.vfs.get(&abs).is_some();
                    let found: Vec<(String, bool)> = if !literal && v::has_wildcard(leaf(&abs)) { self.glob(&abs)? } else { self.exists(&abs)?.map(|d| vec![(abs.clone(), d)]).unwrap_or_default() };
                    let hit = found.iter().any(|(_, d)| match ty.as_str() {
                        "leaf" => !*d,
                        "container" => *d,
                        _ => true,
                    });
                    if !known {
                        self.ran_event(format!("Test-Path {}", ps_quote(&ps)), if hit { "True" } else { "False" }.into(), 0, String::new());
                    }
                    out.push(Val::Bool(hit));
                }
                Ok(out)
            }
            "get-content" => {
                let b = bind(args, &["path", "literalpath", "lp=literalpath", "totalcount", "head=totalcount", "first=totalcount", "tail", "last=tail", "encoding", "delimiter", "readcount", "filter", "include", "exclude"], &["raw", "force", "wait", "asbytestream"]);
                let paths: Vec<Val> = b.get("literalpath").or(b.get("path")).cloned().or_else(|| b.pos.first().cloned()).map(items).unwrap_or_default();
                let paths = if paths.is_empty() { inp() } else { paths };
                let head = b.get("totalcount").and_then(|x| v::to_int(x).ok());
                let tail = b.get("tail").and_then(|x| v::to_int(x).ok());
                if b.has("wait") {
                    self.skipped("Get-Content -Wait: not waiting for new lines (simulation)".into());
                }
                let mut out = vec![];
                for p in paths {
                    let ps = to_str(&p);
                    let abs = self.abs(&ps);
                    let targets: Vec<String> = if v::has_wildcard(leaf(&abs)) && b.get("literalpath").is_none() { self.glob(&abs)?.into_iter().filter(|(_, d)| !d).map(|(p, _)| p).collect() } else { vec![abs.clone()] };
                    if targets.is_empty() {
                        self.soft_error(&format!("Cannot find path '{abs}' because it does not exist."), "System.Management.Automation.ItemNotFoundException")?;
                    }
                    for t in targets {
                        let known = self.vfs.get(&t).is_some();
                        if self.exists(&t)? == Some(true) {
                            self.soft_error(&format!("Unable to get content because it is a directory: '{t}'."), "System.UnauthorizedAccessException")?;
                            continue;
                        }
                        match self.read_file(&t)? {
                            None => self.soft_error(&format!("Cannot find path '{t}' because it does not exist."), "System.Management.Automation.ItemNotFoundException")?,
                            Some(text) => {
                                if !known {
                                    let n = text.lines().count();
                                    self.ran_event(format!("Get-Content {}", ps_quote(&t)), clip(&text, 2000), 0, format!("{n} line(s)"));
                                }
                                if b.has("raw") {
                                    out.push(Val::Str(text));
                                    continue;
                                }
                                let mut lines: Vec<Val> = text.lines().map(|l| Val::Str(l.to_string())).collect();
                                if let Some(h) = head.filter(|h| *h >= 0) {
                                    lines.truncate(h as usize);
                                }
                                if let Some(t) = tail.filter(|t| *t >= 0) {
                                    let skip = lines.len().saturating_sub(t as usize);
                                    lines.drain(..skip);
                                }
                                out.extend(lines);
                            }
                        }
                    }
                }
                Ok(out)
            }
            "join-path" => {
                let b = bind(args, &["path", "childpath", "additionalchildpath"], &["resolve"]);
                let bases: Vec<Val> = b.named_or_pos("path", 0).map(items).unwrap_or_default();
                let mut rest: Vec<String> = vec![];
                if let Some(c) = b.get("childpath").cloned().or_else(|| b.pos.get(1).cloned()) {
                    rest.push(to_str(&c));
                }
                if let Some(a) = b.get("additionalchildpath") {
                    rest.extend(items(a.clone()).iter().map(to_str));
                }
                rest.extend(b.pos.iter().skip(2).flat_map(|x| items(x.clone())).map(|x| to_str(&x)));
                Ok(bases.iter().map(|p| Val::Str(rest.iter().fold(to_str(p), |acc, c| join_path(&acc, c)))).collect())
            }
            "split-path" => {
                let b = bind(args, &["path", "literalpath"], &["parent", "leaf", "leafbase", "extension", "qualifier", "noqualifier", "isabsolute", "resolve"]);
                let paths: Vec<Val> = b.get("literalpath").cloned().or_else(|| b.named_or_pos("path", 0)).map(items).unwrap_or_else(inp);
                Ok(paths
                    .iter()
                    .map(|p| {
                        let p = to_str(p);
                        let l = leaf(&p).to_string();
                        if b.has("leaf") {
                            Val::Str(l)
                        } else if b.has("leafbase") {
                            let e = extension(&l);
                            Val::Str(l[..l.len() - e.len()].to_string())
                        } else if b.has("extension") {
                            Val::Str(extension(&l))
                        } else if b.has("isabsolute") {
                            Val::Bool(p.starts_with('/') || p.starts_with('\\') || p.as_bytes().get(1) == Some(&b':'))
                        } else if b.has("qualifier") {
                            Val::Str(if p.as_bytes().get(1) == Some(&b':') { p[..2].to_string() } else { String::new() })
                        } else if b.has("noqualifier") {
                            Val::Str(if p.as_bytes().get(1) == Some(&b':') { p[2..].to_string() } else { p.clone() })
                        } else {
                            Val::Str(parent(&p))
                        }
                    })
                    .collect())
            }
            "foreach-object" => {
                let b = bind(args, &["process", "begin", "end", "membername", "argumentlist", "args=argumentlist", "inputobject", "parallel", "throttlelimit"], &[]);
                let blocks: Vec<Val> = b.pos.iter().filter(|x| v::is_block(x).is_some()).cloned().collect();
                let (begin, process, end) = match (b.get("process").or(b.get("parallel")).cloned(), blocks.len()) {
                    (Some(p), _) => (b.get("begin").cloned(), Some(p), b.get("end").cloned()),
                    (None, 1) => (b.get("begin").cloned(), Some(blocks[0].clone()), b.get("end").cloned()),
                    (None, 2) => (Some(blocks[0].clone()), Some(blocks[1].clone()), b.get("end").cloned()),
                    (None, n) if n >= 3 => (Some(blocks[0].clone()), Some(blocks[1].clone()), Some(blocks[2].clone())),
                    _ => (None, None, None),
                };
                let member = b.get("membername").cloned().or_else(|| b.pos.iter().find(|x| v::is_block(x).is_none()).cloned()).map(|x| to_str(&x));
                let input_items = match (b.get("inputobject").cloned(), input) {
                    (Some(io), _) => vec![io],
                    (None, Some(i)) => i,
                    (None, None) => vec![Val::Null],
                };
                let mut out = vec![];
                if let Some(bb) = begin.and_then(|x| self.get_block(&x)) {
                    out.extend(self.run_here(&bb, None, vec![])?);
                }
                if let Some(pb) = process.as_ref().and_then(|x| self.get_block(x)) {
                    for it in input_items {
                        match self.run_here(&pb, Some(it), vec![]) {
                            Ok(o) => out.extend(o),
                            Err(Flow::Continue(None)) => {}
                            Err(e) => return Err(e),
                        }
                    }
                } else if let Some(m) = member {
                    let margs: Vec<Val> = b.get("argumentlist").cloned().map(items).unwrap_or_default();
                    for it in input_items {
                        let r = self.member(&it, &m)?;
                        let r = if r == Val::Null {
                            let tmp = super::ast::Expr::Const(it.clone());
                            self.method(&tmp, &m, margs.clone()).unwrap_or(Val::Null)
                        } else {
                            r
                        };
                        out.extend(items_keep_null(r));
                    }
                }
                if let Some(eb) = end.and_then(|x| self.get_block(&x)) {
                    out.extend(self.run_here(&eb, None, vec![])?);
                }
                Ok(out)
            }
            "where-object" => self.where_object(args, input.unwrap_or_default()),
            "select-object" => {
                let b = bind(args, &["property", "first", "last", "skip", "skiplast", "expandproperty", "excludeproperty", "index", "inputobject"], &["unique", "wait"]);
                let mut list = match b.get("inputobject") {
                    Some(x) => items(x.clone()),
                    None => inp(),
                };
                let props: Vec<Val> = b.named_or_pos("property", 0).map(items).unwrap_or_default();
                if b.has("unique") {
                    let mut u: Vec<Val> = vec![];
                    for x in list {
                        if !u.contains(&x) {
                            u.push(x);
                        }
                    }
                    list = u;
                }
                if let Some(s) = b.get("skip").and_then(|x| v::to_int(x).ok()) {
                    list.drain(..(s.max(0) as usize).min(list.len()));
                }
                if let Some(s) = b.get("skiplast").and_then(|x| v::to_int(x).ok()) {
                    let keep = list.len().saturating_sub(s.max(0) as usize);
                    list.truncate(keep);
                }
                if let Some(ix) = b.get("index") {
                    let idx: Vec<i64> = items(ix.clone()).iter().filter_map(|x| v::to_int(x).ok()).collect();
                    list = idx.iter().filter_map(|k| list.get(*k as usize).cloned()).collect();
                }
                let first = b.get("first").and_then(|x| v::to_int(x).ok());
                let last = b.get("last").and_then(|x| v::to_int(x).ok());
                if first.is_some() || last.is_some() {
                    let mut keep = vec![];
                    if let Some(f) = first {
                        keep.extend(list.iter().take(f.max(0) as usize).cloned());
                    }
                    if let Some(l) = last {
                        let skip = list.len().saturating_sub(l.max(0) as usize);
                        keep.extend(list.iter().skip(skip).cloned());
                    }
                    list = keep;
                }
                if let Some(ep) = b.str("expandproperty") {
                    let mut out = vec![];
                    for x in &list {
                        out.extend(items(self.member(x, &ep)?));
                    }
                    return Ok(out);
                }
                if props.is_empty() {
                    return Ok(list);
                }
                let mut out = vec![];
                for x in &list {
                    out.push(self.select_props(x, &props)?);
                }
                Ok(out)
            }
            "sort-object" => {
                let b = bind(args, &["property", "culture", "top", "bottom", "inputobject"], &["descending", "unique", "casesensitive", "stable"]);
                let list = inp();
                let props: Vec<Val> = b.named_or_pos("property", 0).map(items).unwrap_or_default();
                let mut keyed = vec![];
                for x in list {
                    let mut k = vec![];
                    for p in &props {
                        k.push(self.prop_value(&x, p)?);
                    }
                    if props.is_empty() {
                        k.push(x.clone());
                    }
                    keyed.push((k, x));
                }
                keyed.sort_by(|a, b| a.0.iter().zip(&b.0).map(|(x, y)| v::sort_cmp(x, y)).find(|o| *o != std::cmp::Ordering::Equal).unwrap_or(std::cmp::Ordering::Equal));
                if b.has("descending") {
                    keyed.reverse();
                }
                if b.has("unique") {
                    keyed.dedup_by(|a, b| a.0.iter().zip(&b.0).all(|(x, y)| v::sort_cmp(x, y) == std::cmp::Ordering::Equal));
                }
                let mut out: Vec<Val> = keyed.into_iter().map(|(_, x)| x).collect();
                if let Some(t) = b.get("top").and_then(|x| v::to_int(x).ok()) {
                    out.truncate(t.max(0) as usize);
                }
                Ok(out)
            }
            "measure-object" => {
                let b = bind(args, &["property", "inputobject"], &["sum", "average", "maximum", "minimum", "line", "word", "character", "allstats", "standarddeviation", "ignorewhitespace"]);
                let list = match b.get("inputobject") {
                    Some(x) => items(x.clone()),
                    None => inp(),
                };
                let prop = b.named_or_pos("property", 0).map(|x| to_str(&x));
                if b.has("line") || b.has("word") || b.has("character") {
                    let text: Vec<String> = list.iter().map(to_str).collect();
                    let lines = text.iter().map(|t| t.lines().count().max(1)).sum::<usize>();
                    let words = text.iter().map(|t| t.split_whitespace().count()).sum::<usize>();
                    let chars = text.iter().map(|t| t.chars().count()).sum::<usize>();
                    return Ok(vec![Val::Map(vec![("Lines".into(), Val::Int(lines as i64)), ("Words".into(), Val::Int(words as i64)), ("Characters".into(), Val::Int(chars as i64)), ("Property".into(), Val::Null)])]);
                }
                let mut vals = vec![];
                for x in &list {
                    let val = match &prop {
                        Some(p) => self.member(x, p)?,
                        None => x.clone(),
                    };
                    if val != Val::Null {
                        vals.push(val);
                    }
                }
                let all = b.has("allstats");
                let nums: Vec<f64> = vals.iter().filter_map(|x| v::to_f64(x).ok()).collect();
                let stat = |on: bool, f: &dyn Fn() -> Val| if on || all { f() } else { Val::Null };
                let sum: f64 = nums.iter().sum();
                let count = if prop.is_some() { vals.len() } else { list.len() };
                let max = || vals.iter().cloned().max_by(v::sort_cmp).unwrap_or(Val::Null);
                let min = || vals.iter().cloned().min_by(v::sort_cmp).unwrap_or(Val::Null);
                Ok(vec![Val::Map(vec![
                    ("Count".into(), Val::Int(count as i64)),
                    ("Average".into(), stat(b.has("average"), &|| if nums.is_empty() { Val::Null } else { Val::Num(sum / nums.len() as f64) })),
                    ("Sum".into(), stat(b.has("sum"), &|| Val::Num(sum))),
                    ("Maximum".into(), stat(b.has("maximum"), &max)),
                    ("Minimum".into(), stat(b.has("minimum"), &min)),
                    ("Property".into(), prop.clone().map(Val::Str).unwrap_or(Val::Null)),
                ])])
            }
            "group-object" => {
                let b = bind(args, &["property", "inputobject"], &["noelement", "ashashtable", "asstring", "casesensitive"]);
                let props: Vec<Val> = b.named_or_pos("property", 0).map(items).unwrap_or_default();
                let mut groups: Vec<(String, Vec<Val>)> = vec![];
                for x in inp() {
                    let mut key = vec![];
                    for p in &props {
                        key.push(to_str(&self.prop_value(&x, p)?));
                    }
                    if props.is_empty() {
                        key.push(to_str(&x));
                    }
                    let k = key.join(", ");
                    match groups.iter_mut().find(|(g, _)| g.eq_ignore_ascii_case(&k)) {
                        Some((_, l)) => l.push(x),
                        None => groups.push((k, vec![x])),
                    }
                }
                if b.has("ashashtable") {
                    return Ok(vec![Val::Map(groups.into_iter().map(|(k, l)| (k, Val::List(l))).collect())]);
                }
                Ok(groups
                    .into_iter()
                    .map(|(k, l)| {
                        let mut m = vec![("Count".into(), Val::Int(l.len() as i64)), ("Name".into(), Val::Str(k))];
                        if !b.has("noelement") {
                            m.push(("Group".into(), Val::List(l)));
                        }
                        Val::Map(m)
                    })
                    .collect())
            }
            "new-object" => {
                let b = bind(args, &["typename", "argumentlist", "args=argumentlist", "property", "comobject"], &["strict"]);
                if let Some(c) = b.str("comobject") {
                    self.simulated(format!("New-Object -ComObject {c}"), format!("create the COM object {c} (not run)"));
                    return Ok(vec![]);
                }
                let t = b.named_or_pos("typename", 0).map(|x| to_str(&x)).unwrap_or_default();
                let cargs: Vec<Val> = b.get("argumentlist").cloned().map(items).unwrap_or_else(|| b.pos.iter().skip(1).cloned().collect());
                let ty = v::norm_type(&t);
                let mut obj = if matches!(ty.as_str(), "pscustomobject" | "object") { Val::Map(vec![]) } else { self.construct(&t, &ty, cargs)? };
                if let (Some(Val::Map(p)), Val::Map(m)) = (b.get("property"), &mut obj) {
                    for (k, x) in p {
                        v::set_field(m, k, x.clone());
                    }
                }
                Ok(if obj == Val::Null { vec![] } else { vec![obj] })
            }
            "set-variable" | "new-variable" => {
                let b = bind(args, &["name", "value", "scope", "option", "description", "visibility"], &["passthru", "force"]);
                let n = b.named_or_pos("name", 0).map(|x| to_str(&x)).unwrap_or_default();
                let val = b.get("value").cloned().or_else(|| b.pos.get(1).cloned()).or_else(|| input.clone().map(collapse)).unwrap_or(Val::Null);
                match b.str("scope").map(|s| s.to_ascii_lowercase()).as_deref() {
                    Some("script") | Some("global") => self.set_script(&n, val.clone()),
                    _ => self.set_local(&n, val.clone()),
                }
                Ok(if b.has("passthru") { vec![Val::Map(vec![("Name".into(), Val::Str(n)), ("Value".into(), val)])] } else { vec![] })
            }
            "get-variable" => {
                let b = bind(args, &["name", "scope", "include", "exclude"], &["valueonly"]);
                let names: Vec<String> = b.named_or_pos("name", 0).map(items).unwrap_or_default().iter().map(to_str).collect();
                let mut out = vec![];
                for n in names {
                    let hits: Vec<(String, Val)> = if v::has_wildcard(&n) {
                        let mut seen: Vec<(String, Val)> = vec![];
                        for s in self.scopes.iter().rev() {
                            for (k, x) in s {
                                if v::like(k, &n, false) && !seen.iter().any(|(e, _)| e.eq_ignore_ascii_case(k)) {
                                    seen.push((k.clone(), x.clone()));
                                }
                            }
                        }
                        seen
                    } else {
                        self.lookup(&n).map(|x| vec![(n.clone(), x)]).unwrap_or_default()
                    };
                    if hits.is_empty() && !v::has_wildcard(&n) {
                        self.soft_error(&format!("Cannot find a variable with the name '{n}'."), "System.Management.Automation.ItemNotFoundException")?;
                    }
                    for (k, x) in hits {
                        out.push(if b.has("valueonly") { x } else { Val::Map(vec![("Name".into(), Val::Str(k)), ("Value".into(), x)]) });
                    }
                }
                Ok(out)
            }
            "remove-variable" | "clear-variable" => {
                let b = bind(args, &["name", "scope", "include", "exclude"], &["force", "passthru"]);
                for n in b.named_or_pos("name", 0).map(items).unwrap_or_default().iter().map(to_str) {
                    if let Some(s) = self.scopes.iter_mut().rev().find(|s| s.iter().any(|(k, _)| k.eq_ignore_ascii_case(&n))) {
                        if name == "remove-variable" {
                            s.retain(|(k, _)| !k.eq_ignore_ascii_case(&n));
                        } else if let Some(e) = s.iter_mut().find(|(k, _)| k.eq_ignore_ascii_case(&n)) {
                            e.1 = Val::Null;
                        }
                    }
                }
                Ok(vec![])
            }
            "out-null" => Ok(vec![]),
            "out-string" => {
                let b = bind(args, &["inputobject", "width"], &["stream", "nonewline"]);
                let list = match b.get("inputobject") {
                    Some(x) => items(x.clone()),
                    None => inp(),
                };
                let lines = host_lines(&list);
                Ok(if b.has("stream") {
                    lines.into_iter().map(Val::Str).collect()
                } else if b.has("nonewline") {
                    vec![Val::Str(lines.concat())]
                } else {
                    vec![Val::Str(if lines.is_empty() { String::new() } else { format!("{}\n", lines.join("\n")) })]
                })
            }
            "out-host" | "out-default" => {
                let lines = host_lines(&inp());
                if !lines.is_empty() {
                    self.print(format!("{}\n", lines.join("\n")), false);
                }
                Ok(vec![])
            }
            "format-table" | "format-list" | "format-wide" => {
                let b = bind(args, &["property", "groupby", "view", "column"], &["autosize", "wrap", "hidetableheaders", "force"]);
                let list = inp();
                let props: Vec<Val> = b.named_or_pos("property", 0).map(items).unwrap_or_default();
                let mut rows = vec![];
                for x in &list {
                    rows.push(if props.is_empty() { x.clone() } else { self.select_props(x, &props)? });
                }
                let lines = if name == "format-list" {
                    let mut out = vec![];
                    for r in &rows {
                        match r {
                            Val::Map(m) => {
                                out.push(String::new());
                                let w = m.iter().filter(|(k, _)| !k.starts_with('#')).map(|(k, _)| k.chars().count()).max().unwrap_or(0);
                                for (k, x) in m.iter().filter(|(k, _)| !k.starts_with('#')) {
                                    out.push(format!("{k:<w$} : {}", to_str(x)));
                                }
                            }
                            x => out.push(to_str(x)),
                        }
                    }
                    out.push(String::new());
                    out
                } else if name == "format-table" {
                    let keys: Vec<String> = match rows.first() {
                        Some(Val::Map(m)) => m.iter().map(|(k, _)| k.clone()).filter(|k| !k.starts_with('#')).collect(),
                        _ => vec![],
                    };
                    if keys.is_empty() {
                        host_lines(&rows)
                    } else {
                        let cells: Vec<Vec<String>> = rows.iter().map(|r| keys.iter().map(|k| match r {
                            Val::Map(m) => to_str(field(m, k).unwrap_or(&Val::Null)),
                            x => to_str(x),
                        }).collect()).collect();
                        v::table(&keys, &cells)
                    }
                } else {
                    rows.iter().map(to_str).collect()
                };
                Ok(lines.into_iter().map(Val::Str).collect())
            }
            "convertto-json" => {
                let b = bind(args, &["inputobject", "depth", "escapehandling"], &["compress", "asarray", "enumsasstrings"]);
                let val = match b.named_or_pos("inputobject", 0) {
                    Some(x) => x,
                    None => {
                        let i = inp();
                        if i.len() == 1 && !b.has("asarray") { i.into_iter().next().unwrap() } else { Val::List(i) }
                    }
                };
                let val = if b.has("asarray") && !matches!(val, Val::List(_)) { Val::List(vec![val]) } else { val };
                let depth = b.get("depth").and_then(|x| v::to_int(x).ok()).unwrap_or(2).max(0) as usize;
                let j = json_depth(&val, depth);
                let s = if b.has("compress") { serde_json::to_string(&j) } else { serde_json::to_string_pretty(&j) };
                Ok(vec![Val::Str(s.unwrap_or_default())])
            }
            "convertfrom-json" => {
                let b = bind(args, &["inputobject", "depth"], &["ashashtable", "noenumerate"]);
                let text = match b.named_or_pos("inputobject", 0) {
                    Some(x) => items(x).iter().map(to_str).collect::<Vec<_>>().join("\n"),
                    None => inp().iter().map(to_str).collect::<Vec<_>>().join("\n"),
                };
                let j: serde_json::Value = serde_json::from_str(&text).map_err(|e| self.rt_typed(format!("Conversion from JSON failed with error: {e}"), "System.ArgumentException"))?;
                let val = v::from_json(&j);
                Ok(if b.has("noenumerate") { vec![val] } else { items_keep_null(val) })
            }
            "invoke-expression" => {
                let b = bind(args, &["command"], &[]);
                let code = b.named_or_pos("command", 0).map(|x| to_str(&x)).or_else(|| input.clone().map(|i| to_str(&collapse(i)))).unwrap_or_default();
                let block = super::parse::parse(&code, self.line).map_err(|e| self.rt(e))?;
                self.collect(|s| s.exec_block(&block.body))
            }
            "invoke-command" => {
                let b = bind(args, &["scriptblock", "argumentlist", "args=argumentlist", "computername", "cn=computername", "session", "inputobject", "credential", "filepath", "jobname", "hostname", "containerid", "vmname"], &["asjob", "nonewscope", "hidecomputername", "inDisconnectedSession", "enablenetworkaccess"]);
                let remote = ["computername", "session", "filepath", "hostname", "containerid", "vmname"].iter().find_map(|k| b.get(k).map(|x| (k, to_str(x))));
                if let Some((k, where_)) = remote {
                    self.simulated(format!("Invoke-Command -{k} {where_} …"), format!("run a script block remotely on {where_} (not run)"));
                    return Ok(vec![]);
                }
                let Some(sb) = b.named_or_pos("scriptblock", 0).and_then(|x| self.get_block(&x)) else { return Err(self.rt("Invoke-Command needs -ScriptBlock { … }")) };
                let cargs = b.get("argumentlist").cloned().map(items).unwrap_or_default().into_iter().map(EArg::Val).collect();
                let inp_items = b.get("inputobject").cloned().map(items).or(input);
                self.call("<ScriptBlock>", &sb, cargs, inp_items, b.has("nonewscope"), None)
            }
            "add-member" => {
                let b = bind(args, &["inputobject", "membertype", "type=membertype", "name", "value", "notepropertyname", "notepropertyvalue", "notepropertymembers", "secondvalue", "typename"], &["passthru", "force"]);
                let targets = match b.get("inputobject") {
                    Some(x) => vec![x.clone()],
                    None => inp(),
                };
                let mut members: Vec<(String, Val)> = match b.get("notepropertymembers") {
                    Some(Val::Map(m)) => m.iter().filter(|(k, _)| !k.starts_with('#')).cloned().collect(),
                    _ => vec![],
                };
                if members.is_empty() {
                    let mtype = b.str("membertype").unwrap_or_default().to_ascii_lowercase();
                    // `Add-Member NoteProperty Name Value` (positional member type first).
                    let mut pos = b.pos.clone();
                    if b.get("membertype").is_none() && pos.first().is_some_and(|x| to_str(x).to_ascii_lowercase().ends_with("property") || to_str(x).eq_ignore_ascii_case("scriptmethod")) {
                        pos.remove(0);
                    }
                    let name = b.get("notepropertyname").or(b.get("name")).cloned().or_else(|| pos.first().cloned()).map(|x| to_str(&x));
                    let value = b.get("notepropertyvalue").or(b.get("value")).cloned().or_else(|| pos.get(1).cloned()).unwrap_or(Val::Null);
                    match name {
                        Some(n) => members.push((n, value)),
                        None => return Err(self.rt_typed("Add-Member needs a member name (-NotePropertyName / -Name)", "System.Management.Automation.ParameterBindingException")),
                    }
                    let _ = mtype;
                }
                let mut out = vec![];
                for t in targets {
                    let Val::Map(mut m) = t else {
                        self.soft_error("Add-Member: the simulator adds members only to objects and hashtables.", "System.InvalidOperationException")?;
                        continue;
                    };
                    for (k, x) in &members {
                        if field(&m, k).is_some() && !b.has("force") {
                            self.soft_error(&format!("Cannot add a member with the name \"{k}\" because a member with that name already exists. To overwrite the member anyway, add the Force parameter to your command."), "System.InvalidOperationException")?;
                            continue;
                        }
                        v::set_field(&mut m, k, x.clone());
                    }
                    out.push(Val::Map(m));
                }
                self.member_added = out.last().cloned();
                Ok(if b.has("passthru") { out } else { vec![] })
            }
            "set-strictmode" | "clear-host" | "write-progress" | "set-psdebug" => Ok(vec![]),
            "import-module" | "add-type" => {
                let what = render_args(&args).join(" ");
                self.skipped(format!("{shown} {what}: not loaded in the simulation (its commands count as unknown and are not run)"));
                Ok(vec![])
            }
            "exit" => {
                let code = args.iter().find_map(|a| if let EArg::Val(x) = a { v::to_int(x).ok() } else { None }).unwrap_or(0);
                Err(Flow::Exit(code as i32))
            }
            "tee-object" => {
                let b = bind(args, &["filepath", "path=filepath", "literalpath", "variable", "inputobject", "encoding"], &["append"]);
                let list = inp();
                if let Some(n) = b.str("variable") {
                    self.set_local(&n, collapse(list.clone()));
                }
                if let Some(p) = b.get("filepath").or(b.get("literalpath")).map(to_str) {
                    let abs = self.abs(&p);
                    let lines = host_lines(&list);
                    self.write_file(&format!("Tee-Object -FilePath {p}"), &abs, format!("{}\n", lines.join("\n")), b.has("append"))?;
                }
                Ok(list)
            }
            "get-childitem" | "get-item" => {
                if self.vfs.is_empty() {
                    return self.real_cmdlet(shown, &args, input);
                }
                self.listing(name, shown, args, input)
            }
            "set-content" | "add-content" | "clear-content" => {
                let b = bind(args, &["path", "literalpath", "lp=literalpath", "value", "encoding", "delimiter", "stream", "filter", "include", "exclude"], &["nonewline", "force", "passthru", "asbytestream"]);
                let paths: Vec<Val> = b.get("literalpath").or(b.get("path")).cloned().or_else(|| b.pos.first().cloned()).map(items).unwrap_or_default();
                let values: Vec<Val> = match b.get("value") {
                    Some(x) => items_keep_null(x.clone()),
                    None if b.pos.len() > 1 => b.pos[1..].iter().flat_map(|x| items_keep_null(x.clone())).collect(),
                    None => inp(),
                };
                let text: String = if name == "clear-content" {
                    String::new()
                } else if b.has("nonewline") {
                    values.iter().map(to_str).collect()
                } else {
                    values.iter().map(|x| format!("{}\n", to_str(x))).collect()
                };
                if paths.is_empty() {
                    return Err(self.rt_typed(format!("{shown}: the -Path parameter is required"), "System.Management.Automation.ParameterBindingException"));
                }
                for p in paths {
                    let ps = to_str(&p);
                    let abs = self.abs(&ps);
                    if name == "clear-content" {
                        if self.exists(&abs)?.is_none() {
                            self.soft_error(&format!("Cannot find path '{abs}' because it does not exist."), "System.Management.Automation.ItemNotFoundException")?;
                            continue;
                        }
                        self.vfs.write(&abs, String::new(), false);
                        self.simulated(format!("Clear-Content {}", ps_quote(&ps)), format!("empty the file {abs}"));
                        continue;
                    }
                    self.write_file(&format!("{shown} {}", ps_quote(&ps)), &abs, text.clone(), name == "add-content")?;
                }
                Ok(vec![])
            }
            "out-file" => {
                let b = bind(args, &["filepath", "path=filepath", "literalpath", "lp=literalpath", "encoding", "width", "inputobject"], &["append", "noclobber", "nonewline", "force"]);
                let p = b.get("literalpath").or(b.get("filepath")).cloned().or_else(|| b.pos.first().cloned()).map(|x| to_str(&x)).unwrap_or_default();
                let list = match b.get("inputobject") {
                    Some(x) => items(x.clone()),
                    None => inp(),
                };
                let lines = host_lines(&list);
                let text = if b.has("nonewline") { lines.concat() } else if lines.is_empty() { String::new() } else { format!("{}\n", lines.join("\n")) };
                let abs = self.abs(&p);
                if b.has("noclobber") && self.exists(&abs)?.is_some() {
                    self.soft_error(&format!("The file '{abs}' already exists."), "System.IO.IOException")?;
                    return Ok(vec![]);
                }
                self.write_file(&format!("Out-File {}", ps_quote(&p)), &abs, text, b.has("append"))?;
                Ok(vec![])
            }
            "new-item" => {
                let b = bind(args, &["path", "name", "itemtype", "type=itemtype", "value", "target"], &["force"]);
                let ty = b.str("itemtype").unwrap_or_else(|| "File".into()).to_ascii_lowercase();
                let bases: Vec<String> = b.named_or_pos("path", 0).map(items).unwrap_or_default().iter().map(to_str).collect();
                let bases = if bases.is_empty() { vec![self.cwd.clone()] } else { bases };
                let mut out = vec![];
                for base in bases {
                    let p = match b.str("name") {
                        Some(n) => join_path(&base, &n),
                        None => base,
                    };
                    let abs = self.abs(&p);
                    let is_dir = matches!(ty.as_str(), "directory" | "dir" | "d" | "container");
                    if !matches!(ty.as_str(), "file" | "f" | "directory" | "dir" | "d" | "container") {
                        self.simulated(format!("New-Item -ItemType {ty} {}", ps_quote(&p)), format!("create the {ty} {abs}"));
                        continue;
                    }
                    if let Some(d) = self.exists(&abs)? {
                        if !b.has("force") || (d != is_dir) {
                            self.soft_error(&format!("An item with the specified name {abs} already exists."), "System.IO.IOException")?;
                            continue;
                        }
                        if d && is_dir {
                            // `New-Item -ItemType Directory -Force` on an existing folder: nothing to do.
                            out.push(item_map(&abs, true));
                            continue;
                        }
                    }
                    if is_dir {
                        self.vfs.mkdir(&abs);
                        self.simulated(format!("New-Item -ItemType Directory {}", ps_quote(&p)), format!("create the folder {abs}"));
                    } else {
                        let par = parent(&abs);
                        if !par.is_empty() && self.exists(&par)? != Some(true) && !b.has("force") {
                            self.soft_error(&format!("Could not find a part of the path '{abs}'."), "System.IO.DirectoryNotFoundException")?;
                            continue;
                        }
                        let text = b.get("value").map(to_str).unwrap_or_default();
                        self.vfs.write(&abs, text.clone(), false);
                        self.simulated(format!("New-Item {}", ps_quote(&p)), format!("create the file {abs} ({} bytes)", text.len()));
                    }
                    out.push(item_map(&abs, is_dir));
                }
                Ok(out)
            }
            "remove-item" => {
                let b = bind(args, &["path", "literalpath", "lp=literalpath", "filter", "include", "exclude", "stream"], &["recurse", "force"]);
                let literal = b.get("literalpath").is_some();
                let mut paths: Vec<Val> = b.get("literalpath").or(b.get("path")).cloned().map(items).unwrap_or_default();
                paths.extend(b.pos.iter().flat_map(|x| items(x.clone())));
                if paths.is_empty() {
                    paths = inp().into_iter().map(|x| match &x {
                        Val::Map(m) => field(m, "FullName").cloned().unwrap_or(x.clone()),
                        _ => x,
                    }).collect();
                }
                let mut gone = vec![];
                for p in paths {
                    let ps = to_str(&p);
                    let abs = self.abs(&ps);
                    let found = if !literal && v::has_wildcard(leaf(&abs)) { self.glob(&abs)? } else { self.exists(&abs)?.map(|d| vec![(abs.clone(), d)]).unwrap_or_default() };
                    if found.is_empty() {
                        if !v::has_wildcard(leaf(&abs)) || literal {
                            self.soft_error(&format!("Cannot find path '{abs}' because it does not exist."), "System.Management.Automation.ItemNotFoundException")?;
                        }
                        continue;
                    }
                    for (f, d) in found {
                        self.vfs.delete(&f);
                        gone.push(if d { format!("{f} (folder, with everything in it)") } else { f });
                    }
                }
                if !gone.is_empty() {
                    let cmd = format!("Remove-Item{}", ps_args(&[]));
                    let shown_args = gone.iter().map(|g| g.split(" (").next().unwrap_or(g).to_string()).map(|g| ps_quote(&g)).collect::<Vec<_>>().join(", ");
                    let flags = format!("{}{}", if b.has("recurse") { " -Recurse" } else { "" }, if b.has("force") { " -Force" } else { "" });
                    self.simulated(format!("{cmd} {shown_args}{flags}"), format!("delete {}", gone.join(", ")));
                }
                Ok(vec![])
            }
            "copy-item" | "move-item" | "rename-item" => {
                let b = bind(args, &["path", "literalpath", "lp=literalpath", "destination", "newname", "filter", "include", "exclude"], &["recurse", "force", "passthru", "container"]);
                let srcs: Vec<Val> = b.get("literalpath").or(b.get("path")).cloned().or_else(|| b.pos.first().cloned()).map(items).unwrap_or_else(inp);
                let second = b.get("destination").or(b.get("newname")).cloned().or_else(|| b.pos.get(1).cloned()).map(|x| to_str(&x));
                let Some(second) = second else { return Err(self.rt_typed(format!("{shown}: the destination is required"), "System.Management.Automation.ParameterBindingException")) };
                let mut done = vec![];
                for s in srcs {
                    let ps = to_str(&match &s {
                        Val::Map(m) => field(m, "FullName").cloned().unwrap_or(s.clone()),
                        _ => s.clone(),
                    });
                    let abs = self.abs(&ps);
                    let found = if v::has_wildcard(leaf(&abs)) { self.glob(&abs)? } else { self.exists(&abs)?.map(|d| vec![(abs.clone(), d)]).unwrap_or_default() };
                    if found.is_empty() {
                        self.soft_error(&format!("Cannot find path '{abs}' because it does not exist."), "System.Management.Automation.ItemNotFoundException")?;
                        continue;
                    }
                    for (src, is_dir) in found {
                        let target = if name == "rename-item" {
                            let par = parent(&src);
                            format!("{}/{second}", par.trim_end_matches('/'))
                        } else {
                            let d = self.abs(&second);
                            if self.exists(&d)? == Some(true) { format!("{}/{}", d.trim_end_matches('/'), leaf(&src)) } else { d }
                        };
                        if is_dir {
                            self.vfs.mkdir(&target);
                            // What the script itself put in the folder goes along.
                            let kids: Vec<(String, Entry)> = self.vfs.children(&src).into_iter().map(|(n, e)| (n, e.clone())).collect();
                            for (n, e) in kids {
                                let t = format!("{target}/{n}");
                                match e {
                                    Entry::File(text) => self.vfs.write(&t, text, false),
                                    Entry::Dir => self.vfs.mkdir(&t),
                                    Entry::Deleted => {}
                                }
                            }
                        } else {
                            let text = self.read_file(&src)?.unwrap_or_default();
                            self.vfs.write(&target, text, false);
                        }
                        if name != "copy-item" {
                            self.vfs.delete(&src);
                        }
                        done.push((src, target, is_dir));
                    }
                }
                if !done.is_empty() {
                    let verb = match name {
                        "copy-item" => "copy",
                        "move-item" => "move",
                        _ => "rename",
                    };
                    let effect = done.iter().map(|(s, t, d)| format!("{s} → {t}{}", if *d && verb == "copy" { " (folder; only what the script made inside is tracked)" } else { "" })).collect::<Vec<_>>().join(", ");
                    let cmd = format!("{shown} {} {}", done.iter().map(|(s, _, _)| ps_quote(s)).collect::<Vec<_>>().join(", "), ps_quote(&second));
                    self.simulated(cmd, format!("{verb} {effect}"));
                }
                Ok(vec![])
            }
            _ => Err(self.rt(format!("{shown} is not supported by the simulator"))),
        }
    }

    /// `Get-ChildItem` / `Get-Item` when the script changed files: the real
    /// listing with the simulated changes applied.
    fn listing(&mut self, name: &str, shown: &str, args: Vec<EArg>, input: Option<Vec<Val>>) -> R<Vec<Val>> {
        let b = bind(args.clone(), &["path", "literalpath", "lp=literalpath", "filter", "include", "exclude", "depth"], &["recurse", "force", "name", "directory", "file", "hidden"]);
        let p = b.get("literalpath").or(b.get("path")).cloned().or_else(|| b.pos.first().cloned()).map(|x| to_str(&x)).unwrap_or_else(|| ".".into());
        let abs = self.abs(&p);
        if name == "get-item" {
            return match self.vfs.get(&abs).cloned() {
                Some(Entry::Deleted) => {
                    self.soft_error(&format!("Cannot find path '{abs}' because it does not exist."), "System.Management.Automation.ItemNotFoundException")?;
                    Ok(vec![])
                }
                Some(e) => Ok(vec![item_map(&abs, e == Entry::Dir)]),
                None => self.real_cmdlet(shown, &args, input),
            };
        }
        if b.has("recurse") || v::has_wildcard(leaf(&abs)) {
            return self.real_cmdlet(shown, &args, input);
        }
        let known = self.vfs.get(&abs).cloned();
        let mut out = match known {
            Some(Entry::Deleted) => {
                self.soft_error(&format!("Cannot find path '{abs}' because it does not exist."), "System.Management.Automation.ItemNotFoundException")?;
                return Ok(vec![]);
            }
            Some(Entry::Dir) if self.exists_real(&abs) != Some(true) => vec![],
            _ => self.real_cmdlet(shown, &args, input)?,
        };
        // Drop what the script deleted, add what it created.
        out.retain(|x| match x {
            Val::Map(m) => field(m, "FullName").map(to_str).is_none_or(|f| self.vfs.get(&absolute("/", &f)) != Some(&Entry::Deleted)),
            Val::Str(s) => self.vfs.get(&format!("{}/{s}", abs.trim_end_matches('/'))) != Some(&Entry::Deleted),
            _ => true,
        });
        let filter = b.str("filter");
        for (n, e) in self.vfs.children(&abs) {
            let is_dir = *e == Entry::Dir;
            if *e == Entry::Deleted || (b.has("directory") && !is_dir) || (b.has("file") && is_dir) || filter.as_ref().is_some_and(|f| !v::like(&n, f, false)) {
                continue;
            }
            let full = format!("{}/{n}", abs.trim_end_matches('/'));
            let present = out.iter().any(|x| match x {
                Val::Map(m) => field(m, "FullName").map(to_str).is_some_and(|f| absolute("/", &f) == full),
                Val::Str(s) => *s == n,
                _ => false,
            });
            if !present {
                out.push(if b.has("name") { Val::Str(n) } else { item_map(&full, is_dir) });
            }
        }
        Ok(out)
    }

    fn exists_real(&mut self, abs: &str) -> Option<bool> {
        if self.runner.is_local() { std::fs::metadata(abs).ok().map(|m| m.is_dir()) } else { None }
    }

    /// `Where-Object { … }` and `Where-Object Name -eq 'x'`.
    fn where_object(&mut self, args: Vec<EArg>, list: Vec<Val>) -> R<Vec<Val>> {
        const OPS: &[&str] = &["eq", "ne", "gt", "ge", "lt", "le", "like", "notlike", "match", "notmatch", "contains", "notcontains", "in", "notin", "is", "isnot"];
        let mut block = None;
        let mut prop: Option<String> = None;
        let mut op: Option<(String, bool, Val)> = None;
        let mut it = args.into_iter().peekable();
        while let Some(a) = it.next() {
            match a {
                EArg::Val(x) if v::is_block(&x).is_some() => block = self.get_block(&x),
                EArg::Val(x) => {
                    if prop.is_none() {
                        prop = Some(to_str(&x));
                    } else if let Some(o) = op.as_mut() {
                        o.2 = x;
                    }
                }
                EArg::Name(n, val) => {
                    let low = n.to_ascii_lowercase();
                    if low == "filterscript" {
                        block = val.and_then(|x| self.get_block(&x)).or_else(|| match it.next_if(|a| matches!(a, EArg::Val(_))) {
                            Some(EArg::Val(x)) => self.get_block(&x),
                            _ => None,
                        });
                        continue;
                    }
                    if low == "property" {
                        prop = val.map(|x| to_str(&x)).or_else(|| match it.next_if(|a| matches!(a, EArg::Val(_))) {
                            Some(EArg::Val(x)) => Some(to_str(&x)),
                            _ => None,
                        });
                        continue;
                    }
                    if low == "value" {
                        if let (Some(o), Some(x)) = (op.as_mut(), val.or_else(|| match it.next_if(|a| matches!(a, EArg::Val(_))) {
                            Some(EArg::Val(x)) => Some(x),
                            _ => None,
                        })) {
                            o.2 = x;
                        }
                        continue;
                    }
                    let (base, cs) = if OPS.contains(&low.as_str()) {
                        (low.clone(), false)
                    } else if let Some(r) = low.strip_prefix('c').filter(|r| OPS.contains(r)) {
                        (r.to_string(), true)
                    } else if let Some(r) = low.strip_prefix('i').filter(|r| OPS.contains(r)) {
                        (r.to_string(), false)
                    } else {
                        if matches!(low.as_str(), "not") {
                            op = Some(("not".into(), false, Val::Null));
                        }
                        continue;
                    };
                    let value = val.or_else(|| match it.next_if(|a| matches!(a, EArg::Val(_))) {
                        Some(EArg::Val(x)) => Some(x),
                        _ => None,
                    });
                    op = Some((base, cs, value.unwrap_or(Val::Bool(true))));
                }
            }
        }
        let mut out = vec![];
        for x in list {
            let keep = if let Some(b) = &block {
                truthy(&collapse(self.run_here(b, Some(x.clone()), vec![])?))
            } else {
                let pv = match &prop {
                    Some(p) => self.member(&x, p)?,
                    None => x.clone(),
                };
                match &op {
                    Some((o, _, _)) if o == "not" => !truthy(&pv),
                    Some((o, cs, val)) => match o.as_str() {
                        "is" => v::is_type(&pv, &to_str(val)),
                        "isnot" => !v::is_type(&pv, &to_str(val)),
                        _ => truthy(&self.compare_op(o, *cs, pv, val.clone())?),
                    },
                    None => truthy(&pv),
                }
            };
            if keep {
                out.push(x);
            }
        }
        Ok(out)
    }

    /// The value of a property spec for an item: a name or a script block.
    fn prop_value(&mut self, item: &Val, p: &Val) -> R<Val> {
        if let Some(b) = self.get_block(p) {
            return Ok(collapse(self.run_here(&b, Some(item.clone()), vec![])?));
        }
        if let Val::Map(h) = p
            && let Some(e) = field(h, "Expression").or_else(|| field(h, "E"))
        {
            return self.prop_value(item, &e.clone());
        }
        self.member(item, &to_str(p))
    }

    /// `Select-Object a, b, @{ Name = 'c'; Expression = { … } }` on one item.
    fn select_props(&mut self, item: &Val, props: &[Val]) -> R<Val> {
        let mut m: Vec<(String, Val)> = vec![];
        for p in props {
            if let Val::Map(h) = p
                && v::is_block(p).is_none()
            {
                let name = ["Name", "N", "Label", "L"].iter().find_map(|k| field(h, k)).map(to_str).unwrap_or_else(|| "Expression".into());
                let val = self.prop_value(item, p)?;
                m.push((name, val));
                continue;
            }
            if let Some(b) = self.get_block(p) {
                let val = collapse(self.run_here(&b, Some(item.clone()), vec![])?);
                m.push((b.text.trim().to_string(), val));
                continue;
            }
            let n = to_str(p);
            if v::has_wildcard(&n) {
                if let Val::Map(src) = item {
                    for (k, x) in src.iter().filter(|(k, _)| !k.starts_with('#') && v::like(k, &n, false)) {
                        m.push((k.clone(), x.clone()));
                    }
                }
                continue;
            }
            let val = self.member(item, &n)?;
            m.push((n, val));
        }
        Ok(Val::Map(m))
    }
}

/// The variable given as `-InputObject $o`.
fn input_var(args: &[Arg]) -> Option<&super::ast::VarRef> {
    let mut it = args.iter().peekable();
    while let Some(a) = it.next() {
        match a {
            Arg::Param(n, Some(super::ast::Expr::Var(r))) if "inputobject".starts_with(&n.to_ascii_lowercase()) && n.len() >= 2 => return Some(r),
            Arg::Param(n, None) if "inputobject".starts_with(&n.to_ascii_lowercase()) && n.len() >= 2 => {
                if let Some(Arg::Value(super::ast::Expr::Var(r))) = it.peek() {
                    return Some(r);
                }
            }
            _ => {}
        }
    }
    None
}

/// `-ErrorAction X` among the arguments.
fn erroraction(args: &[EArg]) -> Option<String> {
    let mut it = args.iter().peekable();
    while let Some(a) = it.next() {
        if let EArg::Name(n, val) = a {
            let l = n.to_ascii_lowercase();
            if l == "ea" || (l.len() >= 6 && "erroraction".starts_with(&l)) {
                return match val {
                    Some(x) => Some(to_str(x)),
                    None => match it.peek() {
                        Some(EArg::Val(x)) => Some(to_str(x)),
                        _ => None,
                    },
                };
            }
        }
    }
    None
}

/// `Verb-Noun` with an approved verb.
fn is_cmdlet(name: &str) -> bool {
    let Some((verb, noun)) = name.split_once('-') else { return false };
    !noun.is_empty() && !name.contains(['/', '\\', '.']) && VERBS.contains(&verb.to_ascii_lowercase().as_str())
}

/// Arguments as text for [`classify::ps`].
fn render_args(args: &[EArg]) -> Vec<String> {
    let mut v = vec![];
    for a in args {
        match a {
            EArg::Name(n, None) => v.push(format!("-{n}")),
            EArg::Name(n, Some(x)) => {
                v.push(format!("-{n}"));
                v.push(to_str(x));
            }
            EArg::Val(x) => v.push(to_str(x)),
        }
    }
    v
}

/// Arguments as PowerShell source, for running a cmdlet for real.
fn ps_args(args: &[EArg]) -> String {
    args.iter()
        .map(|a| match a {
            EArg::Name(n, None) => format!(" -{n}"),
            EArg::Name(n, Some(x)) => format!(" -{n}:{}", ps_literal(x, false)),
            EArg::Val(x) => format!(" {}", ps_literal(x, false)),
        })
        .collect()
}

fn join_path(a: &str, b: &str) -> String {
    if a.is_empty() {
        return b.to_string();
    }
    let sep = if a.contains('\\') && !a.contains('/') { '\\' } else { '/' };
    format!("{}{sep}{}", a.trim_end_matches(['/', '\\']), b.trim_start_matches(['/', '\\']))
}

/// A file / folder object for something the simulation created.
fn item_map(abs: &str, dir: bool) -> Val {
    Val::Map(vec![
        ("Name".into(), Val::Str(leaf(abs).to_string())),
        ("FullName".into(), Val::Str(abs.to_string())),
        ("PSIsContainer".into(), Val::Bool(dir)),
        ("Mode".into(), Val::Str(if dir { "d----" } else { "-a---" }.into())),
        ("Simulated".into(), Val::Bool(true)),
    ])
}

/// JSON with PowerShell's `-Depth` (deeper objects become their text).
fn json_depth(val: &Val, depth: usize) -> serde_json::Value {
    match val {
        Val::Map(m) if v::is_block(val).is_none() => {
            if depth == 0 {
                return serde_json::Value::String(to_str(val));
            }
            serde_json::Value::Object(m.iter().filter(|(k, _)| !k.starts_with('#')).map(|(k, x)| (k.clone(), json_depth(x, depth - 1))).collect())
        }
        Val::List(l) => serde_json::Value::Array(l.iter().map(|x| json_depth(x, depth)).collect()),
        v => v::to_json(v),
    }
}
