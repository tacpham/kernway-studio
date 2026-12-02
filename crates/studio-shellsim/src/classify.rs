//! Which commands only read (and may run for real during a simulation) and
//! which change something (never run: previewed).
//!
//! The lists are conservative. A command is a read only when kernway knows
//! it, with the options it was given, cannot change files, processes,
//! services or remote systems. Anything else, including any command kernway
//! does not know, is a write. A launch configuration can name more read-only
//! commands of its own (`readCommands`).

/// What running a command would do.
#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    /// Only reads: run it for real.
    Read,
    /// Changes something: do not run; this is what it would do.
    Write(String),
}

/// Plain read-only commands (any options).
const READ: &[&str] = &[
    "ls", "cat", "head", "tail", "grep", "egrep", "fgrep", "rg", "ag", "wc", "cut", "tr", "uniq", "nl", "rev", "tac", "column", "fold", "fmt", "paste", "join", "comm", "expand", "unexpand",
    "stat", "file", "du", "df", "find", "locate", "which", "whereis", "type", "basename", "dirname", "realpath", "readlink", "pwd", "md5sum", "md5", "sha1sum", "sha256sum", "sha512sum", "shasum", "cksum", "b2sum",
    "diff", "cmp", "seq", "expr", "bc", "factor", "jq", "yq", "xmllint", "base64", "od", "hexdump", "xxd", "strings", "iconv", "envsubst",
    "whoami", "id", "groups", "users", "who", "w", "last", "hostname", "uname", "uptime", "nproc", "free", "vmstat", "iostat", "lscpu", "lsblk", "lsof", "lsmod", "arch", "sw_vers", "getconf", "locale", "tty",
    "ps", "pgrep", "pidof", "top", "env", "printenv", "date", "cal", "getent", "host", "dig", "nslookup", "ping", "traceroute", "netstat", "ss", "ifconfig", "route", "mount", "sleep", "true", "false",
    "test", "[", "echo", "printf", "java", "javac", "node", "python3", "python", "ruby", "perl", "go", "cargo", "rustc", "mvn", "gradle", "dotnet", "npm", "pip", "pip3",
];

/// Commands whose first argument (subcommand) decides: (command, read-only subcommands).
const SUB: &[(&str, &[&str])] = &[
    ("git", &["status", "log", "diff", "show", "rev-parse", "describe", "ls-files", "ls-remote", "blame", "shortlog", "rev-list", "cat-file", "for-each-ref", "name-rev", "grep", "whatchanged", "reflog", "help", "version", "--version"]),
    ("docker", &["ps", "images", "inspect", "logs", "version", "info", "stats", "top", "port", "diff", "history", "search", "--version"]),
    ("kubectl", &["get", "describe", "logs", "top", "version", "explain", "api-resources", "api-versions", "cluster-info", "auth", "diff"]),
    ("systemctl", &["status", "is-active", "is-enabled", "is-failed", "list-units", "list-unit-files", "list-timers", "show", "cat", "--version"]),
    ("service", &["--status-all"]),
    ("journalctl", &[]),
    ("brew", &["list", "info", "search", "outdated", "deps", "config", "doctor", "--version", "--prefix"]),
    ("apt", &["list", "show", "search", "policy"]),
    ("apt-cache", &["show", "search", "policy", "depends", "rdepends"]),
    ("dpkg", &["-l", "-L", "-s", "--list", "--status", "--listfiles"]),
    ("rpm", &["-q", "-qa", "-qi", "-ql"]),
    ("helm", &["list", "status", "get", "history", "show", "template", "version", "search"]),
    ("aws", &[]),
    ("terraform", &["plan", "show", "output", "validate", "version", "fmt", "graph", "state"]),
    ("ip", &["addr", "a", "link", "route", "r", "neigh", "-br"]),
    ("npm", &["ls", "list", "view", "info", "outdated", "--version", "-v", "config"]),
    ("pip", &["list", "show", "freeze", "--version"]),
    ("pip3", &["list", "show", "freeze", "--version"]),
];

/// Commands that run another command (`sudo X`, `env X=1 X`…): classify X.
const WRAPPERS: &[&str] = &["nohup", "time", "nice", "timeout", "command", "builtin", "exec", "stdbuf", "ionice", "chronic", "unbuffer"];

/// Classify a command line (already expanded: `argv[0]` is the command).
pub fn sh(argv: &[String], extra_reads: &[String]) -> Kind {
    let Some(cmd0) = argv.first() else { return Kind::Read };
    let cmd = cmd0.rsplit('/').next().unwrap_or(cmd0);
    let args = &argv[1..];
    let line = argv.join(" ");
    let write = |what: String| Kind::Write(what);
    if extra_reads.iter().any(|r| r == cmd || *r == line || (r.ends_with('*') && line.starts_with(&r[..r.len() - 1]))) {
        return Kind::Read;
    }
    // Wrappers: the command they run.
    if WRAPPERS.contains(&cmd) {
        let skip = match cmd {
            "timeout" => args.iter().position(|a| !a.starts_with('-')).map(|i| i + 1).unwrap_or(args.len()),
            "nice" | "ionice" | "stdbuf" => args.iter().position(|a| !a.starts_with('-')).unwrap_or(args.len()),
            "command" | "builtin" if args.first().is_some_and(|a| a == "-v" || a == "-V") => return Kind::Read,
            _ => args.iter().position(|a| !a.starts_with('-')).unwrap_or(args.len()),
        };
        return sh(&args[skip.min(args.len())..], extra_reads);
    }
    if cmd == "env" {
        // `env` alone lists; `env A=1 cmd` runs cmd.
        let i = args.iter().position(|a| !a.contains('=') && !a.starts_with('-'));
        return match i {
            Some(i) => sh(&args[i..], extra_reads),
            None => Kind::Read,
        };
    }
    if cmd == "sudo" || cmd == "doas" || cmd == "su" {
        return write(format!("run as root: {}", args.join(" ")));
    }
    if cmd == "xargs" {
        let i = args.iter().position(|a| !a.starts_with('-')).unwrap_or(args.len());
        return match sh(&args[i..], extra_reads) {
            Kind::Read => Kind::Read,
            Kind::Write(w) => write(format!("for each input line: {w}")),
        };
    }
    // Options that turn a reader into a writer.
    match cmd {
        "sed" if args.iter().any(|a| a == "-i" || a.starts_with("-i") || a == "--in-place" || a.starts_with("--in-place")) => return write(format!("edit in place: {}", files(args))),
        "sed" => return Kind::Read,
        "awk" | "gawk" | "mawk" => {
            let prog = args.iter().find(|a| !a.starts_with('-')).map(String::as_str).unwrap_or("");
            return if prog.contains("system(") || prog.contains('>') && prog.contains("print") || prog.contains("| getline") && prog.contains('"') { write(format!("awk writing files or running commands: {}", args.join(" "))) } else { Kind::Read };
        }
        "find" => {
            if let Some(i) = args.iter().position(|a| matches!(a.as_str(), "-exec" | "-execdir" | "-ok" | "-okdir")) {
                let end = args[i + 1..].iter().position(|a| a == ";" || a == "+").map(|e| i + 1 + e).unwrap_or(args.len());
                return match sh(&args[i + 1..end], extra_reads) {
                    Kind::Read => Kind::Read,
                    Kind::Write(w) => write(format!("for each file found: {w}")),
                };
            }
            if args.iter().any(|a| a == "-delete" || a == "-fprint" || a == "-fprintf" || a == "-fls") {
                return write(format!("delete the files found: find {}", args.join(" ")));
            }
            return Kind::Read;
        }
        "sort" if args.iter().any(|a| a == "-o" || a.starts_with("--output")) => return write("sort into a file".into()),
        "date" if args.iter().any(|a| a == "-s" || a.starts_with("--set")) => return write("set the system clock".into()),
        "hostname" if args.iter().any(|a| !a.starts_with('-')) => return write(format!("rename the host to {}", args.join(" "))),
        "curl" => return curl(args),
        "wget" => {
            return if args.windows(2).any(|w| (w[0] == "-O" || w[0] == "--output-document") && w[1] == "-") || args.iter().any(|a| a == "-qO-" || a == "-O-") {
                if args.iter().any(|a| a.starts_with("--post") || a.starts_with("--method")) { write(format!("send an HTTP request: wget {}", args.join(" "))) } else { Kind::Read }
            } else {
                write(format!("download into a file: wget {}", args.join(" ")))
            };
        }
        "ifconfig" if args.len() > 1 => return write(format!("change a network interface: ifconfig {}", args.join(" "))),
        "mount" if !args.is_empty() => return write(format!("mount: {}", args.join(" "))),
        "crontab" if args.iter().any(|a| a == "-l") => return Kind::Read,
        "journalctl" if args.iter().any(|a| a.starts_with("--vacuum") || a == "--rotate" || a == "--flush") => return write("clean the journal".into()),
        "npm" | "pip" | "pip3" | "cargo" | "go" | "mvn" | "gradle" | "dotnet" | "python" | "python3" | "node" | "ruby" | "perl" | "java" | "javac" | "rustc" => {
            // Interpreters and build tools only as `--version` / `-v`.
            let version_only = args.len() == 1 && matches!(args[0].as_str(), "--version" | "-v" | "-V" | "version" | "-version");
            if version_only {
                return Kind::Read;
            }
            if let Some((_, subs)) = SUB.iter().find(|(c, _)| *c == cmd)
                && args.first().is_some_and(|a| subs.contains(&a.as_str()))
            {
                return Kind::Read;
            }
            return write(format!("run {line}"));
        }
        _ => {}
    }
    if let Some((_, subs)) = SUB.iter().find(|(c, _)| *c == cmd) {
        // `journalctl`, `aws` (no list): only its read options / `describe-*` / `list-*` / `get-*`.
        let sub = args.iter().find(|a| !a.starts_with('-') || subs.contains(&a.as_str())).map(String::as_str).unwrap_or("");
        let ok = match cmd {
            "journalctl" => true,
            "aws" => args.get(1).is_some_and(|a| a.starts_with("describe-") || a.starts_with("list-") || a.starts_with("get-")) || args.iter().any(|a| a == "--version"),
            "git" if sub == "branch" || sub == "tag" || sub == "remote" || sub == "stash" || sub == "config" => git_listing(sub, args),
            "docker" if sub == "compose" => args.get(1).is_some_and(|a| matches!(a.as_str(), "ps" | "logs" | "config" | "images" | "ls" | "top" | "version")),
            "docker" if sub == "container" || sub == "image" || sub == "network" || sub == "volume" => args.get(1).is_some_and(|a| matches!(a.as_str(), "ls" | "list" | "inspect" | "ps")),
            "kubectl" if sub == "config" => args.get(1).is_some_and(|a| a.starts_with("get-") || a == "view" || a == "current-context"),
            "kubectl" if sub == "rollout" => args.get(1).is_some_and(|a| a == "status" || a == "history"),
            _ => subs.contains(&sub),
        };
        return if ok { Kind::Read } else { write(describe(cmd, args)) };
    }
    if READ.contains(&cmd) {
        return Kind::Read;
    }
    write(describe(cmd, args))
}

/// `git branch` / `tag` / `remote` / `stash` / `config` only list or get.
fn git_listing(sub: &str, args: &[String]) -> bool {
    let rest: Vec<&str> = args.iter().skip_while(|a| a.as_str() != sub).skip(1).map(String::as_str).collect();
    match sub {
        "branch" | "tag" => rest.iter().all(|a| a.starts_with('-') && !matches!(*a, "-d" | "-D" | "-m" | "-M" | "-c" | "-C" | "--delete" | "--move" | "-f" | "--force" | "-u" | "--set-upstream-to" | "--unset-upstream" | "-a" | "-s" | "--edit-description")) || rest.first().is_some_and(|a| matches!(*a, "-l" | "--list" | "--show-current" | "--contains" | "--merged")),
        "remote" => rest.is_empty() || rest.first().is_some_and(|a| matches!(*a, "-v" | "show" | "get-url")),
        "stash" => rest.first().is_some_and(|a| matches!(*a, "list" | "show")),
        "config" => rest.iter().any(|a| matches!(*a, "--get" | "--get-all" | "--list" | "-l" | "--get-regexp")) || (rest.len() == 1 && !rest[0].starts_with('-')),
        _ => false,
    }
}

/// `curl`: a GET to stdout reads; a body, another method or `-o` file writes.
fn curl(args: &[String]) -> Kind {
    let mut i = 0;
    let mut url = String::new();
    while i < args.len() {
        let a = args[i].as_str();
        let next = args.get(i + 1).map(String::as_str).unwrap_or("");
        match a {
            "-X" | "--request" if !next.eq_ignore_ascii_case("GET") && !next.eq_ignore_ascii_case("HEAD") => return Kind::Write(format!("send an HTTP {next} request: curl {}", args.join(" "))),
            "-d" | "--data" | "--data-raw" | "--data-binary" | "--data-urlencode" | "-F" | "--form" | "-T" | "--upload-file" | "--json" => return Kind::Write(format!("send data over HTTP: curl {}", args.join(" "))),
            "-o" | "--output" if next != "-" && next != "/dev/null" => return Kind::Write(format!("download into {next}")),
            "-O" | "--remote-name" | "--remote-name-all" | "-J" => return Kind::Write("download into a file".into()),
            "-c" | "--cookie-jar" => return Kind::Write(format!("write cookies to {next}")),
            _ => {}
        }
        if a.starts_with("-X") && a.len() > 2 && !a[2..].eq_ignore_ascii_case("GET") && !a[2..].eq_ignore_ascii_case("HEAD") {
            return Kind::Write(format!("send an HTTP {} request", &a[2..]));
        }
        if !a.starts_with('-') && url.is_empty() {
            url = a.to_string();
        }
        i += 1;
    }
    Kind::Read
}

fn files(args: &[String]) -> String {
    args.iter().filter(|a| !a.starts_with('-')).cloned().collect::<Vec<_>>().join(" ")
}

/// What a writing command would do, in words.
pub fn describe(cmd: &str, args: &[String]) -> String {
    let f = files(args);
    let last = args.iter().rfind(|a| !a.starts_with('-')).cloned().unwrap_or_default();
    let all_but_last = || {
        let v: Vec<&String> = args.iter().filter(|a| !a.starts_with('-')).collect();
        v[..v.len().saturating_sub(1)].iter().map(|s| s.as_str()).collect::<Vec<_>>().join(" ")
    };
    match cmd {
        "rm" | "unlink" | "shred" => format!("delete {f}"),
        "rmdir" => format!("delete the folder {f}"),
        "mv" => format!("move {} → {last}", all_but_last()),
        "cp" | "install" => format!("copy {} → {last}", all_but_last()),
        "rsync" | "scp" => format!("copy {} → {last}", all_but_last()),
        "ln" => format!("create the link {last}"),
        "mkdir" => format!("create the folder {f}"),
        "touch" => format!("create / touch {f}"),
        "chmod" => format!("change the permissions of {f}"),
        "chown" | "chgrp" => format!("change the owner of {f}"),
        "tee" => format!("write to {f}"),
        "truncate" => format!("truncate {f}"),
        "kill" | "pkill" | "killall" => format!("send a signal: {cmd} {}", args.join(" ")),
        "systemctl" | "service" => format!("{cmd} {}", args.join(" ")),
        "shutdown" | "reboot" | "halt" | "poweroff" => format!("{cmd} the machine"),
        "ssh" => format!("run on another machine: ssh {}", args.join(" ")),
        "tar" | "zip" | "unzip" | "gzip" | "gunzip" | "bzip2" | "xz" | "7z" => format!("pack / unpack: {cmd} {}", args.join(" ")),
        "useradd" | "userdel" | "usermod" | "groupadd" | "passwd" | "chpasswd" => format!("change users: {cmd} {}", args.join(" ")),
        _ => format!("run {cmd} {}", args.join(" ")).trim_end().to_string(),
    }
}

/// PowerShell: classify a cmdlet by its verb (Get-, Test-… read; Set-,
/// Remove-… write). `args`: its arguments as written.
pub fn ps(cmdlet: &str, args: &[String], extra_reads: &[String]) -> Kind {
    let lower = cmdlet.to_ascii_lowercase();
    if extra_reads.iter().any(|r| r.eq_ignore_ascii_case(cmdlet)) {
        return Kind::Read;
    }
    // Aliases that read.
    let alias_read = ["ls", "dir", "gci", "cat", "gc", "type", "gi", "gp", "pwd", "gl", "select", "where", "?", "sort", "group", "measure", "ft", "fl", "fw", "gm", "gcm", "gps", "ps", "gsv", "gv", "cd", "sl", "echo", "write", "foreach", "%", "sls", "compare", "diff", "tee"];
    if alias_read.contains(&lower.as_str()) {
        return if lower == "tee" { Kind::Write(format!("write to {}", args.join(" "))) } else { Kind::Read };
    }
    let alias_write = [("rm", "Remove-Item"), ("del", "Remove-Item"), ("erase", "Remove-Item"), ("rd", "Remove-Item"), ("rmdir", "Remove-Item"), ("ri", "Remove-Item"), ("mv", "Move-Item"), ("move", "Move-Item"), ("mi", "Move-Item"), ("cp", "Copy-Item"), ("copy", "Copy-Item"), ("cpi", "Copy-Item"), ("ren", "Rename-Item"), ("rni", "Rename-Item"), ("ni", "New-Item"), ("md", "New-Item"), ("mkdir", "New-Item"), ("sc", "Set-Content"), ("ac", "Add-Content"), ("clc", "Clear-Content"), ("kill", "Stop-Process"), ("spps", "Stop-Process"), ("start", "Start-Process"), ("saps", "Start-Process"), ("iwr", "Invoke-WebRequest"), ("irm", "Invoke-RestMethod"), ("curl", "Invoke-WebRequest"), ("wget", "Invoke-WebRequest"), ("iex", "Invoke-Expression"), ("icm", "Invoke-Command"), ("sv", "Set-Variable"), ("si", "Set-Item"), ("sp", "Set-ItemProperty")];
    let name = alias_write.iter().find(|(a, _)| *a == lower).map(|(_, c)| c.to_string()).unwrap_or_else(|| cmdlet.to_string());
    let verb = name.split('-').next().unwrap_or("").to_ascii_lowercase();
    let noun = name.split_once('-').map(|(_, n)| n.to_string()).unwrap_or_default();
    let read_verbs = ["get", "test", "select", "where", "measure", "sort", "group", "format", "compare", "find", "resolve", "join", "split", "convertto", "convertfrom", "out", "show", "read", "search", "trace", "debug", "confirm", "foreach", "tee"];
    if verb == "out" && !matches!(noun.to_ascii_lowercase().as_str(), "string" | "host" | "null" | "default") {
        return Kind::Write(format!("{name} {}", args.join(" ")));
    }
    if verb == "invoke" {
        // GET-only web requests read.
        if matches!(noun.to_ascii_lowercase().as_str(), "webrequest" | "restmethod") {
            let method = args.windows(2).find(|w| w[0].eq_ignore_ascii_case("-Method")).map(|w| w[1].trim_matches(['\'', '"']).to_ascii_uppercase());
            let body = args.iter().any(|a| a.eq_ignore_ascii_case("-Body") || a.eq_ignore_ascii_case("-InFile") || a.eq_ignore_ascii_case("-OutFile"));
            if !body && method.as_deref().is_none_or(|m| m == "GET" || m == "HEAD") {
                return Kind::Read;
            }
            return Kind::Write(format!("send an HTTP request: {name} {}", args.join(" ")));
        }
        return Kind::Write(format!("{name} {}", args.join(" ")));
    }
    if read_verbs.contains(&verb.as_str()) && name.contains('-') {
        return Kind::Read;
    }
    let what = match (verb.as_str(), noun.to_ascii_lowercase().as_str()) {
        ("remove", "item") => format!("delete {}", ps_paths(args)),
        ("move", "item") => format!("move {}", args.join(" ")),
        ("copy", "item") => format!("copy {}", args.join(" ")),
        ("rename", "item") => format!("rename {}", args.join(" ")),
        ("new", "item") => format!("create {}", ps_paths(args)),
        ("set", "content") | ("add", "content") | ("clear", "content") => format!("write to {}", ps_paths(args)),
        ("stop", "process") => format!("stop the process {}", args.join(" ")),
        ("start", "process") => format!("start {}", args.join(" ")),
        ("restart", "service") | ("stop", "service") | ("start", "service") | ("set", "service") => format!("{verb} the service {}", args.join(" ")),
        _ => format!("{name} {}", args.join(" ")).trim_end().to_string(),
    };
    Kind::Write(what)
}

fn ps_paths(args: &[String]) -> String {
    let mut out = vec![];
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        if a.eq_ignore_ascii_case("-Path") || a.eq_ignore_ascii_case("-LiteralPath") {
            if let Some(v) = args.get(i + 1) {
                out.push(v.clone());
            }
            i += 2;
            continue;
        }
        if a.starts_with('-') {
            // A switch or a named value.
            i += if matches!(a.to_ascii_lowercase().as_str(), "-force" | "-recurse" | "-confirm" | "-whatif" | "-passthru") { 1 } else { 2 };
            continue;
        }
        out.push(a.clone());
        i += 1;
    }
    out.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn k(line: &str) -> Kind {
        sh(&line.split_whitespace().map(str::to_string).collect::<Vec<_>>(), &[])
    }

    #[test]
    fn readers_run_writers_do_not() {
        for r in ["ls -la /etc", "cat a b", "grep -r x .", "git status", "git log --oneline", "docker ps -a", "kubectl get pods", "systemctl status nginx", "find . -name *.log", "sed s/a/b/ f", "curl https://x", "curl -s -o /dev/null -w %{http_code} https://x", "git branch", "git config --get user.name", "env", "timeout 5 cat x", "awk {print $1} f", "xargs grep x", "npm --version"] {
            assert_eq!(k(r), Kind::Read, "{r}");
        }
        for (w, what) in [
            ("rm -rf /tmp/a b", "delete /tmp/a b"),
            ("mv a b c", "move a b → c"),
            ("mkdir -p out", "create the folder out"),
            ("systemctl restart nginx", "systemctl restart nginx"),
            ("sudo ls", "run as root: ls"),
            ("sed -i s/a/b/ f", "edit in place: s/a/b/ f"),
            ("find . -name *.tmp -delete", "delete the files found: find . -name *.tmp -delete"),
            ("find . -exec rm {} ;", "for each file found: delete {}"),
            ("curl -X POST https://x", "send an HTTP POST request: curl -X POST https://x"),
            ("curl -d a=1 https://x", "send data over HTTP: curl -d a=1 https://x"),
            ("git push origin main", "run git push origin main"),
            ("git branch -D old", "run git branch -D old"),
            ("docker run nginx", "run docker run nginx"),
            ("npm install", "run npm install"),
            ("mytool --deploy", "run mytool --deploy"),
            ("xargs rm", "for each input line: delete "),
        ] {
            assert_eq!(k(w), Kind::Write(what.to_string()), "{w}");
        }
        assert_eq!(sh(&["mytool".into(), "x".into()], &["mytool".into()]), Kind::Read, "named read-only by the configuration");
    }

    #[test]
    fn powershell_by_verb() {
        let a = |s: &str| s.split_whitespace().map(str::to_string).collect::<Vec<_>>();
        assert_eq!(ps("Get-ChildItem", &a("-Path C:\\"), &[]), Kind::Read);
        assert_eq!(ps("Test-Path", &a("x"), &[]), Kind::Read);
        assert_eq!(ps("ConvertTo-Json", &[], &[]), Kind::Read);
        assert_eq!(ps("Invoke-RestMethod", &a("https://x"), &[]), Kind::Read);
        assert_eq!(ps("Remove-Item", &a("-Path C:\\tmp -Recurse -Force"), &[]), Kind::Write("delete C:\\tmp".into()));
        assert_eq!(ps("rm", &a("a.txt"), &[]), Kind::Write("delete a.txt".into()));
        assert_eq!(ps("Set-Content", &a("-Path f.txt -Value x"), &[]), Kind::Write("write to f.txt".into()));
        assert_eq!(ps("Restart-Service", &a("W3SVC"), &[]), Kind::Write("restart the service W3SVC".into()));
        assert_eq!(ps("Invoke-RestMethod", &a("-Method Post -Uri https://x"), &[]), Kind::Write("send an HTTP request: Invoke-RestMethod -Method Post -Uri https://x".into()));
        assert_eq!(ps("Out-File", &a("x.txt"), &[]), Kind::Write("Out-File x.txt".into()));
        assert_eq!(ps("Out-String", &[], &[]), Kind::Read);
        assert_eq!(ps("Deploy-Thing", &[], &[]), Kind::Write("Deploy-Thing".into()), "unknown: a write");
    }
}
