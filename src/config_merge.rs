use std::{
    collections::HashSet,
    fmt, fs,
    io::{self, ErrorKind, Read, Write},
    ops::Range,
    path::Path,
};

use anyhow::{Context, Result, ensure};
use ron::value::RawValue;
use serde::{
    Deserialize, Deserializer,
    de::{MapAccess, Visitor},
};
use tempfile::NamedTempFile;
use xkbcommon::xkb;

pub fn merge_config(prefix: &str, mode: &str) -> Result<()> {
    ensure!(
        !prefix.is_empty(),
        "The managed shortcut prefix must not be empty"
    );
    ensure!(
        mode == "OutputBound",
        "This setup requires workspaces per monitor"
    );
    let mut desired = String::new();
    io::stdin().read_to_string(&mut desired)?;

    let config = crate::get_config_dir()?.join("cosmic");
    let shortcuts_path = config.join("com.system76.CosmicSettings.Shortcuts/v1/custom");
    let mode_path = config.join("com.system76.CosmicComp/v1/workspaces");
    let old_shortcuts = read_existing(&shortcuts_path)?;
    let old_mode = read_existing(&mode_path)?;
    let shortcuts = merge_shortcuts(old_shortcuts.as_deref().unwrap_or("{}\n"), &desired, prefix)
        .with_context(|| format!("Merging {}", shortcuts_path.display()))?;
    let workspace_settings = old_mode
        .as_deref()
        .map(|settings| merge_workspace_mode(settings, mode))
        .transpose()
        .with_context(|| format!("Merging {}", mode_path.display()))?;

    write_config(&shortcuts_path, old_shortcuts.as_deref(), &shortcuts)?;
    // Without an override, COSMIC already uses workspaces per monitor.
    if let Some(settings) = workspace_settings
        && write_config(&mode_path, old_mode.as_deref(), &settings)?
    {
        println!("Log out and back in to load the workspace mode.");
    }
    Ok(())
}

fn merge_shortcuts(existing: &str, desired: &str, prefix: &str) -> Result<String> {
    let mut replacements = vec![];
    let mut chords = HashSet::new();
    for (key, action) in ron::from_str::<Entries<'_>>(desired)?.0 {
        let binding: Binding = key.into_rust()?;
        let chord = binding
            .get_chord()?
            .context("A managed shortcut needs a key")?;
        ensure!(
            binding.is_managed(prefix),
            "A managed shortcut needs the setup description prefix"
        );
        ensure!(
            chords.insert(chord.clone()),
            "Duplicate shortcut: {}",
            key.trim()
        );
        let entry_span = get_span(desired, key.trim()).start..get_span(desired, action.trim()).end;
        replacements.push((chord, &desired[entry_span]));
    }

    let mut retained = HashSet::new();
    let mut edits = vec![];
    for (key, action) in ron::from_str::<Entries<'_>>(existing)?.0 {
        let binding: Binding = key.into_rust()?;
        let matched = binding.get_chord()?.and_then(|chord| {
            replacements
                .iter()
                .position(|(replacement, _)| *replacement == chord)
        });
        let span = get_span(existing, key.trim()).start..get_span(existing, action.trim()).end;
        if let Some(index) = matched
            && retained.insert(index)
        {
            edits.push((span, replacements[index].1.to_owned()));
        } else if matched.is_some() || binding.is_managed(prefix) {
            // Remove the binding and its delimiter, but leave neighboring comments.
            edits.push((span, String::new()));
            let comma = get_span(existing, action).end;
            if existing.as_bytes().get(comma) == Some(&b',') {
                edits.push((comma..comma + 1, String::new()));
            }
        }
    }
    let mut added = String::new();
    for (index, (_, entry)) in replacements.iter().enumerate() {
        if !retained.contains(&index) {
            added.push_str("\n    ");
            added.push_str(entry);
            added.push(',');
        }
    }
    if !added.is_empty() {
        added.push('\n');
        let open = get_span(existing, RawValue::from_ron(existing)?.trim()).start + 1;
        edits.push((open..open, added));
    }
    edits.sort_unstable_by_key(|(span, _)| std::cmp::Reverse((span.start, span.end)));
    let mut merged = existing.to_owned();
    for (span, replacement) in edits {
        merged.replace_range(span, &replacement);
    }
    let _: Entries<'_> =
        ron::from_str(&merged).context("Generated invalid shortcut configuration")?;
    Ok(merged)
}

fn merge_workspace_mode(existing: &str, mode: &str) -> Result<String> {
    #[derive(Deserialize)]
    struct WorkspaceSettings<'a> {
        #[serde(borrow)]
        workspace_mode: &'a RawValue,
    }
    let settings: WorkspaceSettings<'_> = ron::from_str(existing)?;
    let mut updated = existing.to_owned();
    updated.replace_range(get_span(existing, settings.workspace_mode.trim()), mode);
    Ok(updated)
}

fn get_span(source: &str, value: &RawValue) -> Range<usize> {
    let raw = value.get_ron();
    let start = raw.as_ptr().addr() - source.as_ptr().addr();
    start..start + raw.len()
}

fn read_existing(path: &Path) -> Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(contents) => Ok(Some(contents)),
        Err(err) if err.kind() == ErrorKind::NotFound && !path.is_symlink() => Ok(None),
        Err(err) => Err(err).with_context(|| format!("Reading {}", path.display())),
    }
}

fn write_config(path: &Path, old: Option<&str>, contents: &str) -> Result<bool> {
    if old == Some(contents) {
        return Ok(false); // Avoid unnecessary compositor reloads.
    }
    let destination = if path.is_symlink() {
        path.canonicalize()?
    } else {
        path.to_owned()
    };
    let parent = destination
        .parent()
        .expect("Config file has a parent directory");
    fs::create_dir_all(parent)?;
    let mut file = NamedTempFile::new_in(parent)?;
    if old.is_some() {
        file.as_file()
            .set_permissions(fs::metadata(&destination)?.permissions())?;
    }
    file.write_all(contents.as_bytes())?;
    file.persist(&destination)
        .with_context(|| format!("Updating {}", path.display()))?;
    println!("Updated {}", path.display());
    Ok(true)
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize)]
enum Modifier {
    Ctrl,
    Alt,
    Shift,
    Super,
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct Chord {
    modifiers: Vec<Modifier>,
    key: u32,
}

#[derive(Deserialize)]
struct Binding {
    modifiers: Vec<Modifier>,
    #[serde(default, deserialize_with = "read_key")]
    key: Option<String>,
    description: Option<String>,
}

impl Binding {
    fn get_chord(&self) -> Result<Option<Chord>> {
        self.key
            .as_deref()
            .map(|name| {
                let exact = xkb::keysym_from_name(name, xkb::KEYSYM_NO_FLAGS).raw();
                let key = if exact == 0 {
                    xkb::keysym_from_name(name, xkb::KEYSYM_CASE_INSENSITIVE).raw()
                } else {
                    exact
                };
                ensure!(key != 0, "Unknown COSMIC key name {name:?}");
                let mut modifiers = self.modifiers.clone();
                modifiers.sort_unstable();
                modifiers.dedup();
                Ok(Chord { modifiers, key })
            })
            .transpose()
    }

    fn is_managed(&self, prefix: &str) -> bool {
        self.description
            .as_deref()
            .is_some_and(|s| s.starts_with(prefix))
    }
}

fn read_key<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<String>, D::Error> {
    String::deserialize(deserializer).map(Some)
}

struct Entries<'a>(Vec<(&'a RawValue, &'a RawValue)>);

impl<'de> Deserialize<'de> for Entries<'de> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct EntriesVisitor;
        impl<'de> Visitor<'de> for EntriesVisitor {
            type Value = Entries<'de>;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a COSMIC shortcut map")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut entries = vec![];
                while let Some(entry) = map.next_entry()? {
                    entries.push(entry);
                }
                Ok(Entries(entries))
            }
        }
        deserializer.deserialize_map(EntriesVisitor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PREFIX: &str = "managed: ";
    const RIGHT: &str = r#"{(modifiers: [Super], key: "period", description: Some("managed: Focus right")): SwitchOutput(Right)}"#;

    #[test]
    fn matching_chord_is_replaced_without_reformatting_unrelated_binding() -> Result<()> {
        let unrelated = r#"    // My launcher
    (key: "Return", modifiers: [Super], description: Some("Terminal")): Spawn("wezterm"),"#;
        let input =
            format!("{{\n{unrelated}\n    (modifiers: [Super], key: \"period\"): ZoomIn,\n}}\n");
        let merged = merge_shortcuts(&input, RIGHT, PREFIX)?;
        assert!(merged.contains(unrelated));
        assert!(merged.contains("SwitchOutput(Right)"));
        assert!(!merged.contains("ZoomIn"));
        Ok(())
    }

    #[test]
    fn stale_managed_binding_is_removed_even_with_a_comment_before_the_comma() -> Result<()> {
        let input = r#"{
    (modifiers: [Super], key: "comma", description: Some("managed: Focus left")): SwitchOutput(Left) // before comma
    ,
    (modifiers: [Super], key: "Return"): Spawn("wezterm")
}"#;
        let merged = merge_shortcuts(input, "{}", PREFIX)?;
        assert!(!merged.contains("SwitchOutput"));
        assert!(merged.contains("// before comma"));
        assert_eq!(ron::from_str::<Entries<'_>>(&merged)?.0.len(), 1);
        Ok(())
    }

    #[test]
    fn applying_the_same_shortcuts_twice_leaves_the_file_unchanged() -> Result<()> {
        let once = merge_shortcuts("// shortcuts\n{}\n", RIGHT, PREFIX)?;
        assert_eq!(merge_shortcuts(&once, RIGHT, PREFIX)?, once);
        Ok(())
    }
}
