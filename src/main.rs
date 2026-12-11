mod commands;
mod components;
mod effect;
mod model;
mod shared;
mod utils;
mod view;

use components::version::Channel;
use effect::execute;
use model::init;
use model::update;
use utils::output::Output;

fn parse_channel(args: &[String]) -> Result<Channel, color_eyre::Report> {
    let channel_str = args
        .iter()
        .position(|arg| arg == "--channel")
        .and_then(|idx| args.get(idx + 1));

    match channel_str {
        Some(val) => components::version::channel_from_str(val)
            .map_err(|err| color_eyre::eyre::eyre!("{err}")),
        None => Ok(Channel::Stable),
    }
}

fn main() -> color_eyre::Result<()> {
    color_eyre::install()?;
    rustls::crypto::ring::default_provider()
        .install_default()
        .map_err(|provider| {
            color_eyre::eyre::eyre!("failed to install rustls crypto provider: {provider:?}")
        })?;

    let args: Vec<String> = std::env::args().collect();
    let debug = args.iter().any(|arg| arg == "--debug");
    let output = match args.get(1).map(String::as_str) {
        Some("--version") => {
            let version = commands::version::run();
            return print_output(&version);
        }
        Some("--refresh-version") => {
            let channel = parse_channel(&args)?;
            return run_version_refresh(&channel);
        }
        _ => {
            let channel = parse_channel(&args)?;
            let (mut model, mut effects) = init(channel);
            while let Some(effect) = effects.pop() {
                if let Some(msg) = execute(&effect, debug) {
                    let (new_model, new_effects) = update(model, msg);
                    model = new_model;
                    effects.extend(new_effects);
                }
            }
            view::render(&model)
        }
    };

    let mut stdout = std::io::stdout();
    std::io::Write::write_fmt(&mut stdout, format_args!("{output}\n"))?;
    Ok(())
}

fn print_output(output: &Output) -> color_eyre::Result<()> {
    let mut stdout = std::io::stdout();
    let bytes = output.text.as_bytes();
    std::io::Write::write_all(&mut stdout, bytes)?;
    if !output.success {
        return Err(color_eyre::eyre::eyre!("command failed"));
    }
    Ok(())
}

fn cleanup_lock(lock_path: &std::path::Path) {
    if let Err(err) = std::fs::remove_file(lock_path) {
        shared::logging::log_error("usage", &format!("failed to remove lock file: {err}"));
    }
}

fn write_cache(cache_path: &std::path::Path, cached: &impl serde::Serialize) -> Result<(), String> {
    if let Some(parent) = cache_path.parent() {
        std::fs::create_dir_all(parent).map_err(|err| format!("create dir failed: {err}"))?;
    }
    let json =
        serde_json::to_string_pretty(cached).map_err(|err| format!("serialize failed: {err}"))?;
    std::fs::write(cache_path, json).map_err(|err| format!("write failed: {err}"))
}

fn run_version_refresh(channel: &Channel) -> color_eyre::Result<()> {
    use crate::components::version;

    let lock_path = version::lock_path().ok_or_else(|| {
        shared::logging::log_error("version", "lock path not found");
        color_eyre::eyre::eyre!("lock path not found")
    })?;

    if let Some(parent) = lock_path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    match shared::lock::state(&lock_path) {
        shared::lock::State::Held => Ok(()),
        shared::lock::State::Stale => {
            cleanup_lock(&lock_path);
            refresh_version(&lock_path, channel)
        }
        shared::lock::State::Free => refresh_version(&lock_path, channel),
    }
}

fn refresh_version(lock_path: &std::path::Path, channel: &Channel) -> color_eyre::Result<()> {
    use crate::components::version;
    use chrono::Utc;

    let lock_file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(lock_path)
        .map_err(|err| {
            shared::logging::log_error("version", &format!("lock acquire failed: {err}"));
            err
        })?;
    drop(lock_file);

    let latest_version = fetch_latest_version(channel).map_err(|err| {
        shared::logging::log_error("version", &format!("api: {err}"));
        color_eyre::eyre::eyre!("api: {err}")
    })?;

    let cached = version::Cached {
        fetched_at: Utc::now(),
        latest_version,
    };

    let cache_path = version::cache_path().ok_or_else(|| {
        shared::logging::log_error("version", "cache path not found");
        color_eyre::eyre::eyre!("cache path not found")
    })?;

    write_cache(&cache_path, &cached).map_err(|err| {
        shared::logging::log_error("version", &format!("cache write: {err}"));
        color_eyre::eyre::eyre!("cache write: {err}")
    })?;

    cleanup_lock(lock_path);
    Ok(())
}

fn fetch_latest_version(channel: &Channel) -> Result<String, String> {
    let url = format!(
        "https://registry.npmjs.org/@anthropic-ai/claude-code/{}",
        components::version::channel_as_str(channel)
    );

    let response = reqwest::blocking::Client::new()
        .get(&url)
        .header(
            "User-Agent",
            concat!("claude-statusline/", env!("CARGO_PKG_VERSION")),
        )
        .send()
        .map_err(|err| format!("request failed: {err}"))?;

    if !response.status().is_success() {
        return Err(format!("api error: {}", response.status()));
    }

    let json: serde_json::Value = response
        .json()
        .map_err(|err| format!("parse failed: {err}"))?;

    json.get("version")
        .and_then(|val| val.as_str())
        .map(String::from)
        .ok_or_else(|| "missing version field".to_string())
}
