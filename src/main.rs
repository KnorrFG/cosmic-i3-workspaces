use std::{env, path::PathBuf};

use anyhow::{Context, Result, ensure};

mod config_merge;
mod display;
mod portal;

fn main() -> Result<()> {
    let mut args = env::args().skip(1);
    let usage = "Usage: cosmic-workspace-focus <workspace-id> | --swap";
    let command = args.next().context(usage)?;
    if command == "--merge-config" {
        let usage =
            "Usage: cosmic-workspace-focus --merge-config <shortcut-prefix> <workspace-mode>";
        let prefix = args.next().context(usage)?;
        let mode = args.next().context(usage)?;
        ensure!(args.next().is_none(), "{usage}");
        return config_merge::merge_config(&prefix, &mode);
    }
    ensure!(args.next().is_none(), "{usage}");

    let keys = if command == "--swap" {
        display::swap_active_workspaces()?
    } else {
        display::activate_workspace(&command)?
    };
    if let Some(keys) = keys {
        portal::tap_keys(keys)?;
    }
    Ok(())
}

fn get_config_dir() -> Result<PathBuf> {
    if let Some(path) = env::var_os("XDG_CONFIG_HOME").filter(|p| !p.is_empty()) {
        Ok(PathBuf::from(path))
    } else {
        Ok(PathBuf::from(env::var_os("HOME").context("HOME is not set")?).join(".config"))
    }
}
