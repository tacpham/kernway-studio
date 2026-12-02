//! Load tests (JMeter-style) on any request of a `.http` file.
//!
//! **Model:** `users` virtual users each repeat the request in a loop
//! (optionally `think` time between iterations) until `duration` has passed
//! or each has done `iterations`. Users start spread over `rampup`.
//!
//! **Engine:** kernway framework's async runtime — one `rt-core` executor per
//! worker thread (at most one thread per CPU core), each driving many users as
//! async tasks that share keep-alive connections. Thousands of concurrent
//! users therefore cost a handful of threads, and the measured latency is the
//! server's, not the load generator's.
//!
//! Every response becomes a [`Sample`]; [`LoadRun::summary`] turns them into
//! throughput, latency percentiles, error counts and a per-second series.

use super::run::{self, Prepared};
use super::{Request, Vars};
use serde_json::{Value as J, json};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone, Debug, PartialEq)]
pub struct LoadConfig {
    pub users: usize,
    pub duration: Duration,
    pub rampup: Duration,
    /// Per user; `None` = until `duration`.
    pub iterations: Option<u64>,
    /// Pause between a user's requests.
    pub think: Duration,
}

impl Default for LoadConfig {
    fn default() -> Self {
        Self { users: 10, duration: Duration::from_secs(30), rampup: Duration::ZERO, iterations: None, think: Duration::ZERO }
    }
}

impl LoadConfig {
    /// From `# @load users=20 duration=30s rampup=5s iterations=100 think=200ms`.
    pub fn from_pairs(pairs: &[(String, String)]) -> Self {
        let mut c = Self::default();
        c.apply(pairs.iter().map(|(k, v)| (k.as_str(), v.as_str())));
        c
    }
    pub fn apply<'a>(&mut self, pairs: impl Iterator<Item = (&'a str, &'a str)>) {
        for (k, v) in pairs {
            let ms = super::parse_duration_ms(v).map(Duration::from_millis);
            match k {
                "users" | "threads" | "vus" => self.users = v.parse().unwrap_or(self.users).clamp(1, 10_000),
                "duration" => self.duration = ms.unwrap_or(self.duration),
                "rampup" | "ramp" => self.rampup = ms.unwrap_or(self.rampup),
                "iterations" | "loops" => self.iterations = v.parse().ok(),
                "think" => self.think = ms.unwrap_or(self.think),
                _ => {}
            }
        }
    }
    pub fn to_json(&self) -> J {
        json!({ "users": self.users, "duration_ms": self.duration.as_millis() as u64, "rampup_ms": self.rampup.as_millis() as u64,
                "iterations": self.iterations, "think_ms": self.think.as_millis() as u64 })
    }
}

/// One response (or failure).
#[derive(Clone, Copy, Debug)]
pub struct Sample {
    /// When it completed, ms since the run started.
    pub at_ms: u32,
    /// Latency in microseconds.
    pub latency_us: u32,
    /// HTTP status; 0 for a transport error.
    pub status: u16,
    /// Status received and every `@assert` passed.
    pub ok: bool,
}

/// A running (or finished) load test. Cheap to clone; the UI polls it.
#[derive(Clone)]
pub struct LoadRun {
    pub title: String,
    pub config: LoadConfig,
    pub url: String,
    started: Instant,
    samples: Arc<Mutex<Vec<Sample>>>,
    /// Error message → count (transport errors and failed checks).
    errors: Arc<Mutex<BTreeMap<String, u64>>>,
    stop: Arc<AtomicBool>,
    /// Users still running.
    active: Arc<AtomicUsize>,
    finished_at: Arc<Mutex<Option<Instant>>>,
}

impl LoadRun {
    /// Start the test in the background.
    pub fn start(req: &Request, vars: &Vars, base_dir: PathBuf, config: LoadConfig) -> LoadRun {
        let probe = run::prepare(req, vars, &base_dir);
        let lr = LoadRun {
            title: req.title(),
            url: probe.url.clone(),
            config: config.clone(),
            started: Instant::now(),
            samples: Arc::new(Mutex::new(Vec::with_capacity(4096))),
            errors: Default::default(),
            stop: Arc::new(AtomicBool::new(false)),
            active: Arc::new(AtomicUsize::new(config.users)),
            finished_at: Default::default(),
        };
        let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).min(config.users).max(1);
        let client = run::client().max_idle_per_host(config.users.max(8));
        for t in 0..threads {
            // Users t, t+threads, t+2·threads… run on this thread.
            let users: Vec<usize> = (t..config.users).step_by(threads).collect();
            let (lr2, req, vars, base_dir, client) = (lr.clone(), req.clone(), vars.clone(), base_dir.clone(), client.clone());
            std::thread::Builder::new()
                .name(format!("kw-load-{t}"))
                .spawn(move || {
                    let exec = match rt_core::Executor::new() {
                        Ok(e) => e,
                        Err(e) => {
                            lr2.error(format!("runtime: {e}"));
                            lr2.active.fetch_sub(users.len(), Ordering::SeqCst);
                            lr2.mark_finished();
                            return;
                        }
                    };
                    for u in users {
                        let (lr, req, vars, base_dir, client) = (lr2.clone(), req.clone(), vars.clone(), base_dir.clone(), client.clone());
                        exec.spawn(async move {
                            lr.user(u, &req, vars, &base_dir, &client).await;
                            if lr.active.fetch_sub(1, Ordering::SeqCst) == 1 {
                                lr.mark_finished();
                            }
                        });
                    }
                    let _ = exec.run();
                })
                .expect("spawn load thread");
        }
        lr
    }

    /// One virtual user's loop.
    async fn user(&self, index: usize, req: &Request, vars: Vars, base_dir: &std::path::Path, client: &kernway_http_client::HttpClient) {
        let cfg = &self.config;
        if !cfg.rampup.is_zero() && cfg.users > 1 {
            rt_core::sleep(cfg.rampup.mul_f64(index as f64 / cfg.users as f64)).await;
        }
        let deadline = self.started + cfg.duration;
        let mut done = 0u64;
        while !self.stop.load(Ordering::Relaxed) && Instant::now() < deadline && cfg.iterations.is_none_or(|n| done < n) {
            // Prepared per iteration so {{$uuid}} / {{$randomInt}} differ.
            let p: Prepared = run::prepare(req, &vars, base_dir);
            let t0 = Instant::now();
            let sample = match run::wire(&p) {
                Err(e) => {
                    self.error(e.to_string());
                    self.stop.store(true, Ordering::Relaxed); // a bad request will not get better
                    None
                }
                Ok(w) => Some(match client.send(w).await {
                    Ok(resp) => {
                        let latency = t0.elapsed();
                        let mut ok = (200..400).contains(&resp.status);
                        if !req.asserts.is_empty() {
                            let ex = run::Exchange {
                                status: resp.status,
                                headers: resp.headers().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
                                size: resp.body.len(),
                                body: resp.text(),
                                time_ms: latency.as_millis() as u64,
                                ..Default::default()
                            };
                            let (checks, _) = run::check(&run::with_vars_in_checks(req, &vars), &ex);
                            for (c, r) in checks {
                                if !matches!(r, Ok(true)) {
                                    ok = false;
                                    self.error(format!("check failed: {c}"));
                                }
                            }
                        } else if !ok {
                            self.error(format!("HTTP {}", resp.status));
                        }
                        self.sample(latency, resp.status, ok)
                    }
                    Err(e) => {
                        self.error(e.to_string());
                        self.sample(t0.elapsed(), 0, false)
                    }
                }),
            };
            let Some(s) = sample else { break };
            self.samples.lock().unwrap().push(s);
            done += 1;
            if !cfg.think.is_zero() {
                rt_core::sleep(cfg.think).await;
            }
        }
    }

    fn sample(&self, latency: Duration, status: u16, ok: bool) -> Sample {
        Sample { at_ms: self.started.elapsed().as_millis() as u32, latency_us: latency.as_micros().min(u32::MAX as u128) as u32, status, ok }
    }

    fn error(&self, msg: String) {
        *self.errors.lock().unwrap().entry(msg).or_default() += 1;
    }

    fn mark_finished(&self) {
        self.finished_at.lock().unwrap().get_or_insert_with(Instant::now);
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
    }

    pub fn running(&self) -> bool {
        self.finished_at.lock().unwrap().is_none()
    }

    pub fn elapsed(&self) -> Duration {
        match *self.finished_at.lock().unwrap() {
            Some(t) => t - self.started,
            None => self.started.elapsed(),
        }
    }

    /// Throughput, latency percentiles, errors and a per-second series.
    pub fn summary(&self) -> Summary {
        let samples = self.samples.lock().unwrap().clone();
        let secs = self.elapsed().as_secs_f64().max(0.001);
        let mut lat: Vec<u32> = samples.iter().map(|s| s.latency_us).collect();
        lat.sort_unstable();
        let pct = |p: f64| if lat.is_empty() { 0.0 } else { lat[((lat.len() - 1) as f64 * p).round() as usize] as f64 / 1000.0 };
        let mut by_status: BTreeMap<u16, u64> = BTreeMap::new();
        let mut series: Vec<Second> = vec![];
        for s in &samples {
            *by_status.entry(s.status).or_default() += 1;
            let sec = (s.at_ms / 1000) as usize;
            if series.len() <= sec {
                series.resize(sec + 1, Second::default());
            }
            let b = &mut series[sec];
            b.requests += 1;
            b.errors += u32::from(!s.ok);
            b.latency_sum_ms += s.latency_us as f64 / 1000.0;
        }
        let failed = samples.iter().filter(|s| !s.ok).count() as u64;
        Summary {
            requests: samples.len() as u64,
            failed,
            rps: samples.len() as f64 / secs,
            mean_ms: if lat.is_empty() { 0.0 } else { lat.iter().map(|&l| l as f64).sum::<f64>() / lat.len() as f64 / 1000.0 },
            p50_ms: pct(0.50),
            p90_ms: pct(0.90),
            p95_ms: pct(0.95),
            p99_ms: pct(0.99),
            max_ms: lat.last().map(|&l| l as f64 / 1000.0).unwrap_or(0.0),
            by_status,
            errors: self.errors.lock().unwrap().clone(),
            series,
            elapsed_s: secs,
            active_users: self.active.load(Ordering::SeqCst),
            running: self.running(),
        }
    }
}

/// One second of a load test.
#[derive(Clone, Copy, Debug, Default)]
pub struct Second {
    pub requests: u32,
    pub errors: u32,
    pub latency_sum_ms: f64,
}

impl Second {
    pub fn mean_ms(&self) -> f64 {
        if self.requests == 0 { 0.0 } else { self.latency_sum_ms / self.requests as f64 }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Summary {
    pub requests: u64,
    pub failed: u64,
    pub rps: f64,
    pub mean_ms: f64,
    pub p50_ms: f64,
    pub p90_ms: f64,
    pub p95_ms: f64,
    pub p99_ms: f64,
    pub max_ms: f64,
    pub by_status: BTreeMap<u16, u64>,
    pub errors: BTreeMap<String, u64>,
    pub series: Vec<Second>,
    pub elapsed_s: f64,
    pub active_users: usize,
    pub running: bool,
}

impl Summary {
    pub fn error_rate(&self) -> f64 {
        if self.requests == 0 { 0.0 } else { self.failed as f64 / self.requests as f64 }
    }
    pub fn to_json(&self) -> J {
        let r = |x: f64| (x * 100.0).round() / 100.0;
        json!({
            "running": self.running, "elapsed_s": r(self.elapsed_s), "active_users": self.active_users,
            "requests": self.requests, "failed": self.failed, "error_rate": r(self.error_rate()), "rps": r(self.rps),
            "latency_ms": { "mean": r(self.mean_ms), "p50": r(self.p50_ms), "p90": r(self.p90_ms), "p95": r(self.p95_ms), "p99": r(self.p99_ms), "max": r(self.max_ms) },
            "by_status": self.by_status.iter().map(|(k, v)| (if *k == 0 { "error".to_string() } else { k.to_string() }, json!(v))).collect::<serde_json::Map<_, _>>(),
            "errors": self.errors,
            "per_second": self.series.iter().map(|s| json!({ "requests": s.requests, "errors": s.errors, "mean_ms": r(s.mean_ms()) })).collect::<Vec<_>>(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    /// A small keep-alive server answering `200 OK` forever (until the test ends).
    fn server() -> u16 {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for s in l.incoming().flatten() {
                std::thread::spawn(move || {
                    let mut s = s;
                    let mut buf = [0u8; 4096];
                    while let Ok(n) = s.read(&mut buf) {
                        if n == 0 {
                            break;
                        }
                        let body = r#"{"ok":true}"#;
                        if write!(s, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}", body.len()).is_err() {
                            break;
                        }
                    }
                });
            }
        });
        port
    }

    #[test]
    fn users_iterations_and_summary() {
        let port = server();
        let f = super::super::parse(&format!("# @assert json.ok == true\nGET http://127.0.0.1:{port}/ping\n"), std::path::Path::new("t.http"));
        let cfg = LoadConfig { users: 8, iterations: Some(25), duration: Duration::from_secs(20), ..Default::default() };
        let run = LoadRun::start(&f.requests[0], &Vars::default(), ".".into(), cfg);
        let t0 = Instant::now();
        while run.running() && t0.elapsed() < Duration::from_secs(20) {
            std::thread::sleep(Duration::from_millis(20));
        }
        let s = run.summary();
        assert!(!s.running);
        assert_eq!(s.requests, 200, "8 users × 25 iterations: {:?}", s.errors);
        assert_eq!(s.failed, 0, "{:?}", s.errors);
        assert!(s.p50_ms > 0.0 && s.p99_ms >= s.p50_ms && s.rps > 0.0);
        assert_eq!(s.by_status.get(&200), Some(&200));
        assert!(s.to_json()["latency_ms"]["p99"].as_f64().is_some());
        assert_eq!(LoadConfig::from_pairs(&[("users".into(), "5".into()), ("duration".into(), "2m".into())]).duration, Duration::from_secs(120));
    }

    #[test]
    fn transport_errors_are_counted() {
        let f = super::super::parse("GET http://127.0.0.1:1/x\n", std::path::Path::new("t.http"));
        let run = LoadRun::start(&f.requests[0], &Vars::default(), ".".into(), LoadConfig { users: 2, iterations: Some(3), ..Default::default() });
        let t0 = Instant::now();
        while run.running() && t0.elapsed() < Duration::from_secs(20) {
            std::thread::sleep(Duration::from_millis(20));
        }
        let s = run.summary();
        assert_eq!((s.requests, s.failed), (6, 6));
        assert!(!s.errors.is_empty());
    }
}
