use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{ErrorKind, Write};
use std::path::Path;
use tempfile::NamedTempFile;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Task {
    pub id: String,
    pub name: String,
    pub suffix: String,
    pub webhook_url: String,
    pub webhook_method: String,
    pub webhook_body: Option<String>,
    pub webhook_headers: HashMap<String, String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub allow_api_trigger: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_on_failure: Option<bool>,
}

fn default_true() -> bool {
    true
}

impl Task {
    pub fn retries_enabled(&self) -> bool {
        self.retry_on_failure.unwrap_or_else(|| {
            self.webhook_method.eq_ignore_ascii_case("GET")
                || self.webhook_method.eq_ignore_ascii_case("PUT")
        })
    }

    pub fn same_destination(&self, other: &Self) -> bool {
        self.suffix == other.suffix
            && self.webhook_url == other.webhook_url
            && self
                .webhook_method
                .eq_ignore_ascii_case(&other.webhook_method)
            && self.webhook_headers == other.webhook_headers
            && self.webhook_body == other.webhook_body
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AppConfig {
    pub log_limit: usize,
    #[serde(default)]
    pub run_on_startup: bool,
    pub tasks: Vec<Task>,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            log_limit: 100,
            run_on_startup: false,
            tasks: Vec::new(),
        }
    }
}

impl AppConfig {
    pub fn load(path: &Path) -> Result<Self> {
        let content = match fs::read(path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == ErrorKind::NotFound && !path.is_symlink() => {
                return Ok(Self::default())
            }
            Err(e) => return Err(e.into()),
        };
        let config: Self = serde_json::from_slice(&content)?;
        config.validate()?;
        Ok(config)
    }

    pub fn validate(&self) -> Result<()> {
        let mut ids = HashSet::new();
        let mut names = HashSet::new();
        for (i, task) in self.tasks.iter().enumerate() {
            let id = task.id.trim();
            let name = task.name.trim();
            ensure!(
                !id.is_empty() && ids.insert(id),
                "Task {} needs a unique, non-empty ID",
                i + 1
            );
            ensure!(
                !name.is_empty() && names.insert(name),
                "Task {} needs a unique, non-empty name",
                i + 1
            );
            crate::webhook::validate(task).with_context(|| format!("Task [{}]", task.name))?;
        }
        Ok(())
    }

    // Caller serializes writers and publishes the new config only after this succeeds.
    pub fn persist(&self, path: &Path) -> Result<()> {
        let target = if path.is_symlink() {
            path.canonicalize()?
        } else {
            path.to_owned()
        };
        let parent = target.parent().context("Invalid config path")?;
        let mut file = NamedTempFile::new_in(parent)?;
        serde_json::to_writer_pretty(&mut file, self)?;
        file.write_all(b"\n")?;
        file.as_file().sync_all()?;
        file.persist(&target)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_missing_file_gets_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.json");
        assert!(AppConfig::load(&path).unwrap().tasks.is_empty());
        fs::write(&path, "{").unwrap();
        assert!(AppConfig::load(&path).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "{");
        assert!(AppConfig::load(dir.path()).is_err());
    }

    #[test]
    fn atomically_replaces_existing_file() {
        use std::io::Read;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.json");
        AppConfig::default().persist(&path).unwrap();
        let mut original = fs::File::open(&path).unwrap();
        AppConfig {
            log_limit: 4,
            ..Default::default()
        }
        .persist(&path)
        .unwrap();
        assert_eq!(AppConfig::load(&path).unwrap().log_limit, 4);
        let mut data = String::new();
        original.read_to_string(&mut data).unwrap();
        assert_eq!(
            serde_json::from_str::<AppConfig>(&data).unwrap().log_limit,
            100
        );
    }

    #[test]
    fn task_names_ids_methods_and_suffixes_are_checked() {
        let task: Task=serde_json::from_value(serde_json::json!({
            "id":"1","name":"one","suffix":"::1","webhook_url":"https://example.org/{{combined_ip}}",
            "webhook_method":"PUT","webhook_headers":{}
        })).unwrap();
        let mut config = AppConfig {
            tasks: vec![task.clone()],
            ..Default::default()
        };
        assert!(config.validate().is_ok());
        assert!(task.retries_enabled());
        config.tasks.push(Task {
            id: "2".into(),
            ..task.clone()
        });
        assert!(config.validate().is_err());
        config.tasks[1] = Task {
            name: "two".into(),
            ..task.clone()
        };
        assert!(config.validate().is_err());
        config.tasks.pop();
        for invalid in [
            Task {
                suffix: String::new(),
                ..task.clone()
            },
            Task {
                webhook_method: "TYPO".into(),
                ..task.clone()
            },
            Task {
                webhook_url: "missing scheme".into(),
                ..task.clone()
            },
        ] {
            config.tasks[0] = invalid;
            assert!(config.validate().is_err());
        }
        let mut post = Task {
            webhook_method: "POST".into(),
            ..task
        };
        assert!(!post.retries_enabled());
        post.retry_on_failure = Some(true);
        assert!(post.retries_enabled());
    }
}
