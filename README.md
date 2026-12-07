# cosmic-i3-workspaces

**Disclaimer:** This project is vibe-coded and hasn’t been thoroughly reviewed.
The workflow has been well tested in practice on COSMIC 1.12.

## Motivation

In COSMIC, `Super+1` normally selects slot 1 on the current monitor. For an
i3-style setup, `Super+1` should take you to **workspace 1**, wherever it is,
and put keyboard focus back on the window you were using there. Swapping the
two visible workspaces should likewise feel like one action, not show an empty
screen while a script moves them one at a time.

This helper adds both behaviors without patching COSMIC or running a daemon.

## Set up on a COSMIC machine

Clone this repo and run `./setup.sh` from it. You'll need Rust/Cargo,
`pkg-config`, the libxkbcommon development files, `flock`, and `timeout`.
Edit the keys and workspace table at the top of the script, then rerun it.
Keep workspace IDs when changing their display names.

The script installs the binary and generates the pinned-workspace list and
shortcut definitions. The Rust helper merges the shortcuts and the
workspaces-per-monitor setting into the existing COSMIC files. It takes over
any existing binding on a configured key; unrelated bindings are preserved. Log
out and back in after changes to the workspace list or mode.
On the first cross-monitor switch, grant keyboard access in the portal dialog
and let COSMIC remember the grant.

## Commands

```sh
cosmic-workspace-focus <workspace-id>
cosmic-workspace-focus --swap
```

By default `Super+0` through `Super+9` select workspaces, `Super+/` swaps them,
`Super+,` / `Super+.` focus the left/right monitor, and adding `Shift` moves
the active workspace to that monitor and follows it.

## How

### From configuration to keypress

[`setup.sh`](setup.sh) generates the pinned workspaces and bindings. Pinning
keeps a workspace around when it is empty and gives it a stable ID. A label
such as `:1` is just what the panel displays; the binding passes the ID, so it
still finds the workspace after a rename, reorder, or move to another monitor.
[`config_merge.rs`](src/config_merge.rs) merges the generated bindings into
COSMIC's existing configuration without rewriting unrelated entries. The
bindings use `flock` to serialize invocations and `timeout` to bound each run.

### Selecting or swapping workspaces

[`display.rs`](src/display.rs) opens one Wayland connection to `cosmic-comp`,
the compositor that manages workspaces, monitors, and focus. It reads the
workspace list and uses COSMIC's legacy version-1 window-info interface for an
immediate focus snapshot rather than waiting for a later window-list update.
For a number key it finds the target by ID, requests activation, and checks
that COSMIC applied it.

For `--swap`, both active workspaces must be pinned. The helper uses a neighbor
as an insertion point so the workspaces take each other's slots. It sends both
moves and activations in one commit, a request to apply the queued operations
together. Each workspace is activated twice in that commit: on COSMIC 1.12 the
second activation cancels the slide animation before it can show an empty
workspace. If a window had focus, the helper follows its workspace.

### Restoring keyboard focus

Activation shows a workspace but doesn't move keyboard focus to another
monitor. On the same monitor, COSMIC restores focus normally. Across two
side-by-side monitors, [`portal.rs`](src/portal.rs) uses `ashpd` to open one
Remote Desktop portal session for keyboard access, then `reis` to send two
synthetic keys through the granted input socket. Their Linux keycodes, 183
and 184, are F13/F14; the US `pc105+inet` keymap exposes them to COSMIC as
`XF86Tools` and `XF86Launch5`. Setup binds both with and without `Super`, since
it may still be held. The first key switches away from the destination (a
no-op if already at the opposite edge), and the second enters it. COSMIC's
native monitor switch then restores the last-focused window.

Only this input step starts Tokio. If permission is remembered, the portal
token is stored in `$XDG_CONFIG_HOME/cosmic-workspace-focus/restore-token`
(defaulting to `~/.config`). The helper exits after the switch.

## License

[GNU General Public License, version 3 or later](LICENSE).
