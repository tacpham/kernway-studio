//! Smart logging: **probes** capture what flows through a program — SQL sent
//! to the database (with its bound parameters), HTTP requests in and out,
//! messages sent to Kafka — without touching the code and without stopping it.
//!
//! # How
//! A probe point names a method (`class` + `method`, optionally its arity or
//! JVM descriptor) and a `message` template with `{expression}` placeholders.
//! The debug adapter sets a breakpoint at the method's first instruction; when
//! a thread reaches it, the adapter evaluates the templates against that frame
//! (`this`, parameters by name or as `arg0`, `arg1`…, fields, method calls),
//! emits an *event* and resumes the thread at once. Probing at **framework
//! boundaries** (the JDBC driver's execute, the servlet's service, the HTTP
//! client's send) gives complete input/output without any manual logging:
//!
//! * SQL: the driver's `PreparedStatement.toString()` renders the statement
//!   *with the bound values* for PostgreSQL, MySQL, MariaDB and H2, so the event
//!   shows the exact SQL about to be sent;
//! * HTTP in: every servlet container (Tomcat, Jetty, Undertow/WildFly, Payara,
//!   Spring MVC) funnels requests through `HttpServlet.service` — method, URI,
//!   query and the W3C `traceparent` header (to follow a request across
//!   microservices);
//! * HTTP out: `java.net.http.HttpClient`, Spring `RestTemplate`;
//! * Kafka: `KafkaProducer.send` — topic, key, value.
//!
//! Each event also records the thread and the **caller in your code** (the
//! first stack frame that belongs to the project), e.g. which repository
//! method issued the SQL.
//!
//! # Where they live
//! Packs are plain JSON in `.kernway/project.json` (`"probes": […]`); the
//! built-in packs below are the defaults and the format reference. Add your
//! own points for your methods (e.g. a gateway client) the same way.

use serde_json::{Value as J, json};

/// Built-in probe packs (also written as defaults into `.kernway/project.json`).
pub fn builtin_packs() -> J {
    let http_req = "{arg0.getMethod()} {arg0.getRequestURI()}";
    let http_fields = json!({ "query": "{arg0.getQueryString()}", "traceparent": "{arg0.getHeader(\"traceparent\")}", "remote": "{arg0.getRemoteAddr()}" });
    json!([
        {
            "id": "sql", "name": "SQL (JDBC)", "kind": "sql", "enabled": true,
            "description": "Statements sent to the database, with bound parameters",
            "points": [
                // Prepared statements: toString() shows the SQL with parameter values.
                { "class": "org.postgresql.jdbc.PgPreparedStatement", "method": "executeWithFlags", "args": 1, "message": "{this}" },
                { "class": "org.postgresql.jdbc.PgStatement", "method": "executeWithFlags", "signature": "(Ljava/lang/String;I)Z", "message": "{arg0}" },
                { "class": "com.mysql.cj.jdbc.ClientPreparedStatement", "method": "execute", "args": 0, "message": "{this}" },
                { "class": "com.mysql.cj.jdbc.ClientPreparedStatement", "method": "executeQuery", "args": 0, "message": "{this}" },
                { "class": "com.mysql.cj.jdbc.ClientPreparedStatement", "method": "executeUpdate", "args": 0, "message": "{this}" },
                { "class": "com.mysql.cj.jdbc.ClientPreparedStatement", "method": "executeBatch", "args": 0, "message": "{this}" },
                { "class": "com.mysql.cj.jdbc.StatementImpl", "method": "executeQuery", "args": 1, "message": "{arg0}" },
                { "class": "com.mysql.cj.jdbc.StatementImpl", "method": "executeUpdate", "args": 1, "message": "{arg0}" },
                { "class": "com.mysql.cj.jdbc.StatementImpl", "method": "execute", "args": 1, "message": "{arg0}" },
                { "class": "org.mariadb.jdbc.ClientPreparedStatement", "method": "execute", "args": 0, "message": "{this}" },
                { "class": "org.mariadb.jdbc.ClientPreparedStatement", "method": "executeQuery", "args": 0, "message": "{this}" },
                { "class": "org.mariadb.jdbc.ClientPreparedStatement", "method": "executeUpdate", "args": 0, "message": "{this}" },
                { "class": "org.h2.jdbc.JdbcPreparedStatement", "method": "execute", "args": 0, "message": "{this}" },
                { "class": "org.h2.jdbc.JdbcPreparedStatement", "method": "executeQuery", "args": 0, "message": "{this}" },
                { "class": "org.h2.jdbc.JdbcPreparedStatement", "method": "executeUpdate", "args": 0, "message": "{this}" },
                { "class": "org.h2.jdbc.JdbcPreparedStatement", "method": "executeBatch", "args": 0, "message": "{this}" },
                { "class": "org.h2.jdbc.JdbcStatement", "method": "executeQuery", "args": 1, "message": "{arg0}" },
                { "class": "org.h2.jdbc.JdbcStatement", "method": "executeUpdate", "args": 1, "message": "{arg0}" },
                { "class": "org.h2.jdbc.JdbcStatement", "method": "execute", "args": 1, "message": "{arg0}" }
            ]
        },
        {
            "id": "http-in", "name": "HTTP requests (server)", "kind": "http-in", "enabled": true,
            "description": "Requests handled by any servlet container / Spring MVC, with traceparent",
            "points": [
                { "class": "jakarta.servlet.http.HttpServlet", "method": "service",
                  "signature": "(Ljakarta/servlet/http/HttpServletRequest;Ljakarta/servlet/http/HttpServletResponse;)V",
                  "message": http_req, "fields": http_fields },
                { "class": "javax.servlet.http.HttpServlet", "method": "service",
                  "signature": "(Ljavax/servlet/http/HttpServletRequest;Ljavax/servlet/http/HttpServletResponse;)V",
                  "message": http_req, "fields": http_fields }
            ]
        },
        {
            "id": "http-out", "name": "HTTP calls (client)", "kind": "http-out", "enabled": true,
            "description": "Outgoing calls: java.net.http.HttpClient, Spring RestTemplate",
            "points": [
                { "class": "jdk.internal.net.http.HttpClientImpl", "method": "send", "args": 2, "message": "{arg0.method()} {arg0.uri()}" },
                { "class": "jdk.internal.net.http.HttpClientImpl", "method": "sendAsync", "args": 3, "message": "{arg0.method()} {arg0.uri()}" },
                { "class": "org.springframework.web.client.RestTemplate", "method": "doExecute", "args": 5, "message": "{arg2} {arg0}" },
                { "class": "org.springframework.web.client.RestTemplate", "method": "doExecute", "args": 4, "message": "{arg1} {arg0}" }
            ]
        },
        {
            "id": "kafka", "name": "Kafka (producer)", "kind": "kafka", "enabled": true,
            "description": "Records sent to Kafka",
            "points": [
                { "class": "org.apache.kafka.clients.producer.KafkaProducer", "method": "send", "args": 2,
                  "message": "{arg0.topic()} key={arg0.key()} value={arg0.value()}" }
            ]
        }
    ])
}

/// Enabled points of all packs, each tagged with its pack's `kind` and `id`
/// — the form the debug adapter receives (`kernway/setProbes`).
pub fn flatten(packs: &J) -> Vec<J> {
    let mut out = vec![];
    for pack in packs.as_array().into_iter().flatten() {
        if pack["enabled"].as_bool() == Some(false) {
            continue;
        }
        for p in pack["points"].as_array().into_iter().flatten() {
            if p["class"].as_str().is_none() || p["method"].as_str().is_none() {
                continue;
            }
            let mut p = p.clone();
            if p.get("kind").is_none() {
                p["kind"] = pack["kind"].clone();
            }
            p["pack"] = pack["id"].clone();
            out.push(p);
        }
    }
    out
}

/// Packs of a project: `.kernway/project.json` `probes`, else the built-ins.
pub fn packs_for(project: Option<&crate::workspace::ProjectDir>) -> J {
    project.and_then(|p| p.get_key(crate::workspace::PROJECT, "probes")).filter(|v| v.is_array()).unwrap_or_else(builtin_packs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packs_flatten() {
        let all = flatten(&builtin_packs());
        assert!(all.iter().any(|p| p["kind"] == "sql" && p["class"] == "org.h2.jdbc.JdbcPreparedStatement"));
        assert!(all.iter().all(|p| p["message"].is_string() && p["pack"].is_string()));
        let mut packs = builtin_packs();
        packs[0]["enabled"] = json!(false);
        assert!(flatten(&packs).iter().all(|p| p["kind"] != "sql"), "disabled packs are skipped");
        for p in &all {
            for (_, t) in p["fields"].as_object().into_iter().flatten() {
                crate::dap::expr::format_log(t.as_str().unwrap(), &mut NoEnv); // templates parse
            }
            assert!(crate::dap::expr::parse(p["message"].as_str().unwrap().trim_matches(['{', '}'])).is_ok() || p["message"].as_str().unwrap().contains(' '));
        }
    }

    struct NoEnv;
    impl crate::dap::expr::Env for NoEnv {
        fn var(&mut self, _: &str) -> anyhow::Result<crate::dap::expr::Val> {
            Ok(crate::dap::expr::Val::Null)
        }
        fn field(&mut self, _: &crate::dap::expr::Val, _: &str) -> anyhow::Result<crate::dap::expr::Val> {
            Ok(crate::dap::expr::Val::Null)
        }
        fn index(&mut self, _: &crate::dap::expr::Val, _: i64) -> anyhow::Result<crate::dap::expr::Val> {
            Ok(crate::dap::expr::Val::Null)
        }
        fn call(&mut self, _: &crate::dap::expr::Val, _: &str, _: &[crate::dap::expr::Val]) -> anyhow::Result<crate::dap::expr::Val> {
            Ok(crate::dap::expr::Val::Null)
        }
        fn to_display(&mut self, _: &crate::dap::expr::Val) -> String {
            String::new()
        }
    }
}
