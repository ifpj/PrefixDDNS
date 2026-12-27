use crate::config::{AppConfig, Task};
use crate::logging::Logs;
use crate::webhook::{self, prefix, Failure};
use reqwest::Client;
use std::collections::HashMap;
use std::net::Ipv6Addr;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{watch, Mutex};

#[derive(Clone)]
struct Job {
    task: Task,
    ip: Ipv6Addr,
    source: &'static str,
}

// The gate serializes automatic and manual requests for a single task. No
// configuration or scheduler lock is held while waiting for a remote server.
pub type Gate = Arc<Mutex<Option<(Ipv6Addr, Task)>>>;

struct Worker {
    desired: watch::Sender<Option<Job>>,
    gate: Gate,
}

pub struct Scheduler {
    config: AppConfig,
    workers: HashMap<String, Worker>,
    initialized: bool,
    ip: Option<Ipv6Addr>,
    client: Client,
    logs: Logs,
}

impl Scheduler {
    pub fn new(config: AppConfig, client: Client, logs: Logs) -> Self {
        let mut scheduler = Self {
            config: AppConfig::default(),
            workers: HashMap::new(),
            initialized: false,
            ip: None,
            client,
            logs,
        };
        scheduler.configure(config);
        scheduler
    }

    pub fn config(&self) -> &AppConfig {
        &self.config
    }

    pub fn gate(&self, id: &str) -> Option<Gate> {
        self.workers.get(id).map(|w| w.gate.clone())
    }

    pub fn configure(&mut self, config: AppConfig) {
        let old: HashMap<_, _> = self.config.tasks.iter().map(|t| (&t.id, t)).collect();
        let mut workers = HashMap::new();
        for task in &config.tasks {
            let worker = self.workers.remove(&task.id).unwrap_or_else(|| {
                let (desired, rx) = watch::channel(None);
                let gate = Gate::default();
                tokio::spawn(run_worker(
                    rx,
                    gate.clone(),
                    self.client.clone(),
                    self.logs.clone(),
                ));
                Worker { desired, gate }
            });

            let previous = old.get(&task.id);
            if !task.enabled {
                worker.desired.send_replace(None);
            } else if let Some(ip) = self.ip {
                let changed = previous.is_none_or(|t| !t.enabled || !t.same_destination(task));
                if changed {
                    worker.desired.send_replace(Some(Job {
                        task: task.clone(),
                        ip,
                        source: "Config",
                    }));
                } else if previous.is_some_and(|t| *t != task) {
                    // A new name or retry policy must not replay the webhook.
                    // Update a pending retry without waking an idle worker.
                    worker.desired.send_if_modified(|pending| {
                        if let Some(job) = pending {
                            job.task = task.clone();
                        }
                        false
                    });
                }
            }
            workers.insert(task.id.clone(), worker);
        }
        // Keep a removed task's gate until an in-flight request finishes, even
        // if the same ID is added back in the next save.
        for (id, worker) in self.workers.drain() {
            worker.desired.send_replace(None);
            if worker.gate.try_lock().is_err() {
                workers.insert(id, worker);
            }
        }
        self.workers = workers;
        self.logs.set_limit(config.log_limit);
        self.config = config;
    }

    pub fn observe(&mut self, ip: Option<Ipv6Addr>) {
        let initial = !self.initialized;
        self.initialized = true;
        let previous = self.ip;
        self.ip = ip;
        if !initial && previous.map(prefix) == ip.map(prefix) {
            if let Some(ip) = ip {
                if std::env::var_os("DEBUG_DUPLICATE").is_some() {
                    self.logs.push(
                        "Netlink",
                        "debug",
                        format!("Duplicate IP: {ip}, Prefix: {}/64", prefix(ip)),
                    );
                }
            }
            return;
        }
        let source = if initial { "Startup" } else { "Netlink" };
        match ip {
            Some(ip) => self
                .logs
                .push(source, "info", format!("Selected IPv6 address: {ip}")),
            None => self.logs.push(source, "info", "No usable IPv6 address"),
        }
        if initial && !self.config.run_on_startup {
            return;
        }
        for task in self.config.tasks.iter().filter(|task| task.enabled) {
            self.workers[&task.id]
                .desired
                .send_replace(ip.map(|ip| Job {
                    task: task.clone(),
                    ip,
                    source,
                }));
        }
    }
}

pub async fn execute(
    client: &Client,
    logs: &Logs,
    task: &Task,
    ip: Ipv6Addr,
    source: &str,
    manual: bool,
) -> Result<u16, Failure> {
    let (combined, request) = webhook::request(client, task, ip, manual).map_err(|e| {
        logs.push(source, "error", format!("Task [{}]: {e:#}", task.name));
        Failure {
            message: format!("{e:#}"),
            transient: false,
        }
    })?;
    logs.push(
        source,
        "info",
        format!("Task [{}]: Running for {combined}", task.name),
    );
    let result = webhook::send(client, request).await;
    match &result {
        Ok(status) => logs.push(
            source,
            "success",
            format!("Task [{}]: Success (HTTP {status})", task.name),
        ),
        Err(error) => logs.push(
            source,
            "error",
            format!("Task [{}]: Failed: {}", task.name, error.message),
        ),
    }
    result
}

async fn run_worker(mut rx: watch::Receiver<Option<Job>>, gate: Gate, client: Client, logs: Logs) {
    let mut retry_delay = None;
    loop {
        // A new desired value interrupts backoff, but never cancels an HTTP
        // write in flight. Only the newest value is processed after a write.
        let previous_delay = match retry_delay.take() {
            Some(delay) => tokio::select! {
                biased;
                changed = rx.changed() => {
                    if changed.is_err() { break; }
                    0
                }
                _ = tokio::time::sleep(Duration::from_secs(delay)) => delay,
            },
            None => {
                if rx.changed().await.is_err() {
                    break;
                }
                0
            }
        };
        let mut success = gate.lock().await;
        // A manual call may have held the gate across a change of target.
        let previous_delay = if rx.has_changed().unwrap_or(false) {
            0
        } else {
            previous_delay
        };
        let job = rx.borrow_and_update().clone();
        let Some(job) = job else {
            *success = None;
            continue;
        };
        if previous_delay > 0 && !job.task.retries_enabled() {
            continue;
        }
        let target = prefix(job.ip);
        if success
            .as_ref()
            .is_some_and(|(ip, task)| *ip == target && task.same_destination(&job.task))
        {
            continue;
        }
        *success = None;
        match execute(&client, &logs, &job.task, job.ip, job.source, false).await {
            Ok(_) => {
                *success = Some((target, job.task));
            }
            Err(e)
                if e.transient
                    && !rx.has_changed().unwrap_or(true)
                    && rx
                        .borrow()
                        .as_ref()
                        .is_some_and(|j| j.task.retries_enabled()) =>
            {
                let delay = (previous_delay * 2).clamp(2, 300);
                logs.push(
                    job.source,
                    "info",
                    format!("Task [{}]: Retrying in {delay}s", job.task.name),
                );
                retry_delay = Some(delay);
            }
            Err(_) => {}
        }
    }
}
