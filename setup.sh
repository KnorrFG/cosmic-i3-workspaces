#!/usr/bin/env bash
set -euo pipefail

# COSMIC key names. Monitor shortcuts use Super; migration also uses Shift.
focus_left=comma
focus_right=period
swap=slash

# Keysyms for the helper's synthetic F13/F14 on the US pc105+inet keymap.
input_left=XF86Tools
input_right=XF86Launch5

# Super+key   stable ID           display name
# Keep the ID when renaming a workspace. This list owns pinned_workspaces.
workspaces=(
    1         named-workspace-1   :1
    2         named-workspace-2   :2
    3         named-workspace-3   :3
    4         named-workspace-4   :4
    5         named-workspace-5   :5
    6         named-workspace-6   :6
    7         named-workspace-7   :7
    8         named-workspace-8   :8
    9         named-workspace-9   :9
    0         named-workspace-0   :0
)

managed_prefix='cosmic-workspace-focus: '

ron_string() {
    local value=$1
    value=${value//\\/\\\\}
    value=${value//\"/\\\"}
    value=${value//$'\n'/\\n}
    value=${value//$'\r'/\\r}
    value=${value//$'\t'/\\t}
    printf '"%s"' "$value"
}

write_pinned_workspaces() {
    printf '[\n'
    local i
    for ((i = 0; i < ${#workspaces[@]}; i += 3)); do
        printf '    (
        output: (name: "", edid: None),
        tiling_enabled: true,
        id: Some(%s),
        name: Some(%s),
    ),\n' \
            "$(ron_string "${workspaces[i + 1]}")" "$(ron_string "${workspaces[i + 2]}")"
    done
    printf ']\n'
}

shortcut() {
    local modifiers=$1 key=$2 action=$3 label=$4
    printf '    (modifiers: [%s], key: %s, description: Some(%s)): %s,\n' \
        "$modifiers" "$(ron_string "$key")" "$(ron_string "$managed_prefix$label")" "$action"
}

write_shortcuts() {
    printf '{\n'
    shortcut Super "$focus_left" 'SwitchOutput(Left)' 'Focus monitor left'
    shortcut Super "$focus_right" 'SwitchOutput(Right)' 'Focus monitor right'
    shortcut 'Super, Shift' "$focus_left" 'MigrateWorkspaceToOutput(Left)' 'Move workspace left'
    shortcut 'Super, Shift' "$focus_right" 'MigrateWorkspaceToOutput(Right)' 'Move workspace right'
    shortcut Super "$swap" "Spawn($(ron_string "$focus_command --swap"))" 'Swap active workspaces'

    # Super may still be held when the helper sends F13/F14.
    local modifiers i
    for modifiers in '' Super; do
        shortcut "$modifiers" "$input_left" 'SwitchOutput(Left)' 'Synthetic focus left'
        shortcut "$modifiers" "$input_right" 'SwitchOutput(Right)' 'Synthetic focus right'
    done
    for ((i = 0; i < ${#workspaces[@]}; i += 3)); do
        shortcut Super "${workspaces[i]}" \
            "Spawn($(ron_string "$focus_command ${workspaces[i + 1]}"))" \
            "Focus workspace ${workspaces[i + 2]}"
    done
    printf '}\n'
}

if ((${#workspaces[@]} % 3 != 0)); then
    printf 'Each workspace needs a key, ID, and name.\n' >&2
    exit 1
fi
declare -A seen_ids=()
for ((i = 1; i < ${#workspaces[@]}; i += 3)); do
    id=${workspaces[i]}
    if [[ ! $id =~ ^[a-zA-Z0-9][a-zA-Z0-9_-]*$ ]]; then
        printf 'Invalid workspace ID: %s\n' "$id" >&2
        exit 1
    fi
    if [[ -v seen_ids[$id] ]]; then
        printf 'Duplicate workspace ID: %s\n' "$id" >&2
        exit 1
    fi
    seen_ids[$id]=1
done

repo_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
install_root=${CARGO_INSTALL_ROOT:-${CARGO_HOME:-"$HOME/.cargo"}}
cargo install --path "$repo_dir" --root "$install_root" --locked --force
helper=$(realpath -e -- "$install_root/bin/cosmic-workspace-focus")
# COSMIC runs shortcut commands through /bin/sh. Quote the absolute helper path.
focus_command='flock -w 5 "$XDG_RUNTIME_DIR/cosmic-focus-workspace.lock" timeout 65'
focus_command+=" '${helper//\'/\'\\\'\'}'"

pinned=${XDG_CONFIG_HOME:-"$HOME/.config"}/cosmic/com.system76.CosmicComp/v1/pinned_workspaces
if [[ -L $pinned ]]; then
    pinned=$(realpath -e -- "$pinned")
fi
mkdir -p -- "$(dirname -- "$pinned")"
staged=$(mktemp -- "$pinned.XXXXXX")
trap 'rm -f -- "$staged"' EXIT
write_pinned_workspaces > "$staged"

# Merge the shared files first. An invalid shortcut must not replace the pinned list.
write_shortcuts | "$helper" --merge-config "$managed_prefix" OutputBound
if [[ -e $pinned ]]; then
    if cmp -s -- "$staged" "$pinned"; then
        exit 0
    elif [[ $? != 1 ]]; then
        printf 'Could not compare %s with the generated file.\n' "$pinned" >&2
        exit 1
    fi
    chmod --reference="$pinned" -- "$staged"
fi
mv -T -- "$staged" "$pinned"
printf 'Updated %s\nLog out and back in to load the pinned workspaces.\n' "$pinned"
