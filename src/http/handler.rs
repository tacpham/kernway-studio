//! Response handler scripts of IntelliJ's HTTP Client, run after a request:
//!
//! ```text
//! GET {{host}}/api/orders/7
//!
//! > {%
//!     client.test("order found", () => {
//!         client.assert(response.status === 200, "status " + response.status);
//!         client.assert(response.body.total > 0);
//!     });
//!     client.global.set("orderId", response.body.id);
//! %}
//! ```
//!
//! or `> ./checks/order.js` (a file next to the `.http` file).
//!
//! The script is JavaScript, run by QuickJS inside kernway with nothing from
//! outside but `client` and `response` (no files, processes or network), a
//! memory cap and a time limit. What it can use — IntelliJ's names:
//!
//! * `client.test(name, fn)` — a check named `name`: passes unless `fn` throws;
//! * `client.assert(condition, message?)` — throws when false (inside a test:
//!   that test fails; outside: a check of its own);
//! * `client.global.set(name, value)` / `get(name)` — a value for `{{name}}`
//!   in later requests (as `# @capture`);
//! * `client.log(...)` — a line under the checks;
//! * `response.status`, `response.body` (parsed when it is JSON, else the
//!   text), `response.headers.valueOf(name)` / `valuesOf(name)`,
//!   `response.contentType.mimeType` / `.charset`.

use serde_json::{Value as J, json};
use std::time::{Duration, Instant};

/// What a handler produced.
#[derive(Debug, Default, PartialEq)]
pub struct Outcome {
    /// `(test name, passed or why not)`.
    pub tests: Vec<(String, Result<bool, String>)>,
    /// `client.global.set` values (as text, like captures).
    pub globals: Vec<(String, String)>,
    pub logs: Vec<String>,
}

/// The JavaScript that defines `client` and `response` around the handler.
const PRELUDE: &str = r#"
var __tests = [], __globals = {}, __logs = [], __current = null;
function __str(v) { return typeof v === "string" ? v : JSON.stringify(v); }
var client = {
  test: function (name, fn) {
    var prev = __current; __current = String(name);
    try { fn(); __tests.push([__current, true, null]); }
    catch (e) { __tests.push([__current, false, String(e && e.message !== undefined ? e.message : e)]); }
    __current = prev;
  },
  assert: function (cond, message) {
    if (!cond) {
      var why = message === undefined ? "assertion failed" : String(message);
      if (__current !== null) throw new Error(why);
      __tests.push([why, false, why]);
    } else if (__current === null) {
      __tests.push([message === undefined ? "assert" : String(message), true, null]);
    }
  },
  log: function () { __logs.push(Array.prototype.map.call(arguments, __str).join(" ")); },
  global: {
    set: function (k, v) { __globals[String(k)] = v; },
    get: function (k) { return __globals[String(k)]; },
    isEmpty: function () { return Object.keys(__globals).length === 0; },
    clear: function (k) { delete __globals[String(k)]; },
    clearAll: function () { __globals = {}; }
  }
};
var response = (function (r) {
  var h = r.headers;
  function values(name) {
    var n = String(name).toLowerCase(), out = [];
    for (var i = 0; i < h.length; i++) if (h[i][0].toLowerCase() === n) out.push(h[i][1]);
    return out;
  }
  var ct = (values("content-type")[0] || "");
  var parts = ct.split(";");
  var cs = /charset=([^;]+)/i.exec(ct);
  return {
    status: r.status,
    body: r.json !== undefined ? r.json : r.text,
    headers: { valueOf: function (n) { var v = values(n); return v.length ? v[0] : null; }, valuesOf: values },
    contentType: { mimeType: parts[0].trim(), charset: cs ? cs[1].trim() : "utf-8" }
  };
})(__RESPONSE__);
"#;

/// Run `script` against a response (`status`, `headers`, `body`).
pub fn run(script: &str, status: u16, headers: &[(String, String)], body: &str) -> Outcome {
    let mut out = Outcome::default();
    let failed = |out: &mut Outcome, why: String| out.tests.push(("response handler".into(), Err(why)));
    let rt = match rquickjs::Runtime::new() {
        Ok(rt) => rt,
        Err(e) => {
            failed(&mut out, e.to_string());
            return out;
        }
    };
    rt.set_memory_limit(64 << 20);
    let deadline = Instant::now() + Duration::from_secs(5);
    rt.set_interrupt_handler(Some(Box::new(move || Instant::now() > deadline)));
    let ctx = match rquickjs::Context::full(&rt) {
        Ok(c) => c,
        Err(e) => {
            failed(&mut out, e.to_string());
            return out;
        }
    };
    let mut resp = json!({ "status": status, "headers": headers.iter().map(|(k, v)| json!([k, v])).collect::<Vec<_>>(), "text": body });
    if let Ok(j) = serde_json::from_str::<J>(body) {
        resp["json"] = j;
    }
    // The response as a JS string literal of its JSON, parsed in the script.
    let lit = serde_json::to_string(&resp.to_string()).unwrap_or_default();
    let code = format!(
        "{}\n(function(){{ try {{ (function(){{\n{script}\n}})(); return JSON.stringify({{ ok: true }}); }} catch (e) {{ return JSON.stringify({{ ok: false, e: String(e) }}); }} }})()",
        PRELUDE.replace("__RESPONSE__", &format!("JSON.parse({lit})"))
    );
    let collected: Result<String, String> = ctx.with(|ctx| {
        let mut o = rquickjs::context::EvalOptions::default();
        o.strict = false;
        let ran: String = ctx.eval_with_options(code, o).map_err(|e| match e {
            rquickjs::Error::Exception => format!("the script does not run: {}", ctx.catch().as_exception().and_then(|x| x.message()).unwrap_or_default()),
            other => other.to_string(),
        })?;
        let rest: String = ctx.eval("JSON.stringify({ tests: __tests, globals: __globals, logs: __logs })").map_err(|e| e.to_string())?;
        Ok(format!("[{ran},{rest}]"))
    });
    let v: J = match collected.and_then(|t| serde_json::from_str(&t).map_err(|e| e.to_string())) {
        Ok(v) => v,
        Err(e) => {
            failed(&mut out, e);
            return out;
        }
    };
    for t in v[1]["tests"].as_array().into_iter().flatten() {
        let name = t[0].as_str().unwrap_or("test").to_string();
        out.tests.push((name, if t[1] == true { Ok(true) } else { Err(t[2].as_str().unwrap_or("failed").to_string()) }));
    }
    for (k, val) in v[1]["globals"].as_object().into_iter().flatten() {
        out.globals.push((k.clone(), match val {
            J::String(s) => s.clone(),
            other => other.to_string(),
        }));
    }
    out.logs = v[1]["logs"].as_array().into_iter().flatten().filter_map(|l| l.as_str().map(String::from)).collect();
    if v[0]["ok"] != true {
        failed(&mut out, v[0]["e"].as_str().unwrap_or("error").to_string());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h(ct: &str) -> Vec<(String, String)> {
        vec![("Content-Type".into(), ct.into()), ("X-Trace".into(), "abc".into())]
    }

    #[test]
    fn tests_asserts_globals_and_logs() {
        let body = r#"{"id": 1004, "total": 1290.5, "lines": [{"sku": "KB-01"}]}"#;
        let o = run(
            r#"
            client.test("status 200", () => client.assert(response.status === 200, "status " + response.status));
            client.test("has lines", function () { client.assert(response.body.lines.length === 1); });
            client.test("cheap", () => client.assert(response.body.total < 100, "total " + response.body.total));
            client.test("traced", () => client.assert(response.headers.valueOf("x-trace") === "abc"));
            client.test("json", () => client.assert(response.contentType.mimeType === "application/json"));
            client.global.set("orderId", response.body.id);
            client.log("total", response.body.total);
            "#,
            200,
            &h("application/json; charset=utf-8"),
            body,
        );
        assert_eq!(
            o.tests,
            vec![
                ("status 200".into(), Ok(true)),
                ("has lines".into(), Ok(true)),
                ("cheap".into(), Err("total 1290.5".into())),
                ("traced".into(), Ok(true)),
                ("json".into(), Ok(true)),
            ]
        );
        assert_eq!(o.globals, vec![("orderId".into(), "1004".into())]);
        assert_eq!(o.logs, vec!["total 1290.5"]);
    }

    #[test]
    fn a_broken_or_endless_script_is_a_failed_check() {
        let o = run("client.test(", 200, &[], "");
        assert!(matches!(&o.tests[..], [(n, Err(_))] if n == "response handler"), "{o:?}");
        let o = run("while (true) {}", 200, &[], "");
        assert!(matches!(&o.tests[..], [(_, Err(_))]), "stopped: {o:?}");
        let o = run("client.assert(typeof require === 'undefined' && typeof fetch === 'undefined', 'sandboxed')", 200, &[], "plain");
        assert_eq!(o.tests, vec![("sandboxed".into(), Ok(true))]);
        let o = run("client.test('text', () => client.assert(response.body === 'plain'))", 200, &[], "plain");
        assert_eq!(o.tests, vec![("text".into(), Ok(true))]);
    }
}
