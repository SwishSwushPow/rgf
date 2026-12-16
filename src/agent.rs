use anyhow::{Context, Result, bail, ensure};
use serde_json::json;
use std::{env, fs, io::Write, os::unix::fs::OpenOptionsExt, path::Path, process::Command};

#[derive(Clone, clap::ValueEnum)]
pub enum Agent {
    Claude,
    Codex,
    #[value(name = "opencode")]
    OpenCode,
}

impl Agent {
    pub fn script(&self) -> &'static [u8] {
        match self {
            Self::Claude => include_bytes!("../agents/claude.sh"),
            Self::Codex => include_bytes!("../agents/codex.sh"),
            Self::OpenCode => include_bytes!("../agents/opencode.sh"),
        }
    }

    pub fn resolve(path: &Path, input: &Path) -> Result<Vec<u8>> {
        use clap::ValueEnum;
        if let Some(agent) = path
            .to_str()
            .and_then(|name| Self::from_str(name, false).ok())
        {
            if matches!(agent, Self::OpenCode) {
                configure_opencode(input)?;
            }
            return Ok(agent.script().to_vec());
        }
        fs::read(path).with_context(|| format!("reading agent script {path:?}"))
    }
}

const BASE_URL: &str = "RGF_OPENCODE_BASE_URL";
const MODEL: &str = "RGF_OPENCODE_MODEL";
const API_KEY: &str = "RGF_OPENCODE_API_KEY";

// Agent settings cross the VM boundary only through the selected agent's
// temporary input files. Keep them out of every host child environment.
pub fn host_command(program: &str) -> Command {
    let mut command = Command::new(program);
    for name in [BASE_URL, MODEL, API_KEY] {
        command.env_remove(name);
    }
    command
}

fn setting(name: &str) -> Result<Option<String>> {
    match env::var(name) {
        Ok(value) => Ok(Some(value)),
        Err(env::VarError::NotPresent) => Ok(None),
        Err(_) => bail!("{name} must be UTF-8"),
    }
}

fn configure_opencode(input: &Path) -> Result<()> {
    let url = setting(BASE_URL)?;
    let model = setting(MODEL)?;
    let key = setting(API_KEY)?.filter(|key| !key.is_empty());
    ensure!(
        key.is_none() || url.is_some(),
        "{API_KEY} requires {BASE_URL}"
    );
    if model.is_none() && url.is_none() {
        return Ok(());
    }
    let model = model.with_context(|| format!("{BASE_URL} requires {MODEL}"))?;
    // OpenCode expands {env:...} and {file:...} in configuration strings.
    ensure!(
        !model.trim().is_empty()
            && !model.contains(['{', '}'])
            && !model.contains(char::is_control),
        "invalid {MODEL}"
    );
    let config = if let Some(url) = url {
        let address = url
            .strip_prefix("https://")
            .or_else(|| url.strip_prefix("http://"));
        ensure!(
            address.is_some_and(|s| !s.is_empty() && !s.starts_with('/'))
                && !url.contains(['@', '?', '#', '{', '}', '\\'])
                && !url.contains(char::is_whitespace)
                && !url.contains(char::is_control),
            "{BASE_URL} must be an HTTP(S) base URL without credentials, query or fragment"
        );
        let mut settings = json!({"baseURL": url.trim_end_matches('/')});
        if let Some(key) = key {
            ensure!(!key.contains(char::is_control), "invalid {API_KEY}");
            fs::OpenOptions::new()
                .create_new(true)
                .write(true)
                .mode(0o600)
                .open(input.join("rgf-opencode.key"))?
                .write_all(key.as_bytes())?;
            settings["apiKey"] = json!("{file:./rgf-opencode.key}");
        }
        json!({
            "model": "rgf/review",
            "providers": {"rgf": {
                "name": "Review",
                "package": "@opencode/ai/providers/openai-compatible",
                "settings": settings,
                "models": {"review": {
                    "modelID": model,
                    "capabilities": {"tools": true, "input": ["text"], "output": ["text"]}
                }}
            }}
        })
    } else {
        ensure!(
            model
                .split_once('/')
                .is_some_and(|(provider, id)| !provider.is_empty() && !id.is_empty())
                && !model.starts_with('-')
                && !model.contains(char::is_whitespace),
            "{MODEL} must be provider/model when {BASE_URL} is unset"
        );
        json!({"model": model})
    };
    fs::write(
        input.join("rgf-opencode.json"),
        serde_json::to_vec(&config)?,
    )?;
    Ok(())
}
