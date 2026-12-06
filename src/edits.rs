//! Saved edits (ADR-0029): the points of a mesh that were moved by hand, kept on disk so they come back whenever the mesh is loaded.
//!
//! One file per model, `arcanaeum-edits/<model path>.edits.json` beside the game's `Data` folder, in the format of
//! [`crate::sculpt::Sculpt::to_json`]: for each shape of the model its vertex count and `[vertex, dx, dy, dz]` for every vertex
//! that moved from the game's own mesh. The game's files are never changed. The file is written when the history of edits changes
//! and removed when a model has none left (Reset).

use std::path::{Path, PathBuf};

/// The folder the edits are kept in: `arcanaeum-edits/` beside the game's `Data` folder.
pub fn dir(data_dir: &Path) -> PathBuf {
    data_dir.parent().unwrap_or(data_dir).join("arcanaeum-edits")
}

/// The file for one model: its game path in lowercase, with the separators made safe.
pub fn file_for(dir: &Path, model: &str) -> PathBuf {
    let name: String = model.to_lowercase().chars().map(|c| if matches!(c, '/' | '\\' | ':') { '_' } else { c }).collect();
    dir.join(format!("{name}.edits.json"))
}

/// The saved edits of a model, if there are any.
pub fn read(dir: &Path, model: &str) -> Option<serde_json::Value> {
    let text = std::fs::read_to_string(file_for(dir, model)).ok()?;
    serde_json::from_str(&text).ok()
}

pub fn write(dir: &Path, model: &str, json: &serde_json::Value) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    std::fs::write(file_for(dir, model), serde_json::to_string_pretty(json).unwrap_or_default())
}

/// Delete a model's saved edits (it was reset to the game's mesh).
pub fn remove(dir: &Path, model: &str) {
    let _ = std::fs::remove_file(file_for(dir, model));
}

/// The file a group's cuts are in (ADR-0054): `<group's editor ID>.cuts.json`, named by the group and not the model, so a piece cut for one
/// group is whole in every other place its model is seen.
pub fn cuts_file(dir: &Path, group: &str) -> PathBuf {
    let name: String = group.to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' }).collect();
    dir.join(format!("{name}.cuts.json"))
}

/// The garments (`{model, shape, triangles, removed}`) saved in a group's cuts file; none if there is no file.
pub fn read_cuts(dir: &Path, group: &str) -> Vec<serde_json::Value> {
    let json = std::fs::read_to_string(cuts_file(dir, group)).ok().and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok());
    match json {
        Some(j) if j["format"] == "arcanaeum-cuts" => j["garments"].as_array().cloned().unwrap_or_default(),
        _ => Vec::new(),
    }
}

/// The textures a group's pieces use instead of their own (ADR-0055): `{model, shape, slot, path}` in the group's cuts file; none if there is none.
pub fn read_textures(dir: &Path, group: &str) -> Vec<serde_json::Value> {
    let json = std::fs::read_to_string(cuts_file(dir, group)).ok().and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok());
    match json {
        Some(j) if j["format"] == "arcanaeum-cuts" => j["textures"].as_array().cloned().unwrap_or_default(),
        _ => Vec::new(),
    }
}

/// Save what is cut in a group's pieces: `garments` are those of the pieces whose models are in `models` (the ones being looked at now);
/// what the file has of other models is kept. The file is removed when nothing is left.
pub fn write_cuts(dir: &Path, group: &str, models: &[String], garments: Vec<serde_json::Value>) -> std::io::Result<()> {
    let mut all: Vec<serde_json::Value> = read_cuts(dir, group).into_iter().filter(|g| !g["model"].as_str().is_some_and(|m| models.iter().any(|x| x == m))).collect();
    all.extend(garments);
    let textures = read_textures(dir, group);
    if all.is_empty() && textures.is_empty() {
        let _ = std::fs::remove_file(cuts_file(dir, group));
        return Ok(());
    }
    std::fs::create_dir_all(dir)?;
    let mut json = serde_json::json!({ "format": "arcanaeum-cuts", "version": 1, "group": group, "garments": all });
    if !textures.is_empty() {
        json["textures"] = textures.into();
    }
    std::fs::write(cuts_file(dir, group), serde_json::to_string_pretty(&json).unwrap_or_default())
}

/// Bring files in the old naming (the Save edits button named them after the first mesh, e.g. `belt.edits.json`, and a file could hold
/// several models) into the per-model files. Each model's shapes go to its own file, merged with what that file already has (a shape
/// already there is kept); the old file is renamed to `<name>.migrated`, never deleted. Returns how many old files were brought in.
pub fn migrate(dir: &Path) -> usize {
    let Ok(entries) = std::fs::read_dir(dir) else { return 0 };
    let mut done = 0;
    for entry in entries.flatten() {
        let path = entry.path();
        let is_edits = path.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.ends_with(".edits.json"));
        let Some(json) = is_edits.then(|| std::fs::read_to_string(&path).ok()).flatten().and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok()) else { continue };
        let garments = json["garments"].as_array().cloned().unwrap_or_default();
        if json["format"] != "arcanaeum-edits" || garments.is_empty() || garments.iter().any(|g| g["model"].as_str().is_none()) {
            continue;
        }
        // Already the file of its only model: nothing to do.
        let models: std::collections::BTreeSet<&str> = garments.iter().filter_map(|g| g["model"].as_str()).collect();
        if models.len() == 1 && file_for(dir, models.iter().next().unwrap()) == path {
            continue;
        }
        for model in &models {
            let mut target = read(dir, model).unwrap_or_else(|| serde_json::json!({
                "format": "arcanaeum-edits", "version": 1, "margin": json["margin"], "lock": json["lock"], "garments": [],
            }));
            let have: Vec<String> = target["garments"].as_array().map(|a| a.iter().filter_map(|g| g["shape"].as_str().map(String::from)).collect()).unwrap_or_default();
            for g in garments.iter().filter(|g| g["model"].as_str() == Some(model)) {
                if !g["shape"].as_str().is_some_and(|sh| have.iter().any(|h| h == sh)) {
                    if let Some(list) = target["garments"].as_array_mut() {
                        list.push(g.clone());
                    }
                }
            }
            if write(dir, model, &target).is_err() {
                continue;
            }
        }
        let mut renamed = path.clone().into_os_string();
        renamed.push(".migrated");
        if std::fs::rename(&path, PathBuf::from(renamed)).is_ok() {
            done += 1;
        }
    }
    done
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_model_has_one_safe_file_name_and_edits_round_trip() {
        let tmp = std::env::temp_dir().join(format!("arcanaeum-edits-test-{}", std::process::id()));
        let f = file_for(&tmp, "meshes\\DX/Druid/DX_Druid_Top_1.nif");
        assert_eq!(f.file_name().unwrap().to_string_lossy(), "meshes_dx_druid_dx_druid_top_1.nif.edits.json");
        assert_eq!(f, file_for(&tmp, "meshes/dx/druid/dx_druid_top_1.nif"), "case and slashes don't make a second file");
        assert!(read(&tmp, "meshes/a.nif").is_none());
        let json = serde_json::json!({ "format": "arcanaeum-edits", "garments": [] });
        write(&tmp, "meshes/a.nif", &json).unwrap();
        assert_eq!(read(&tmp, "meshes/a.nif"), Some(json));
        remove(&tmp, "meshes/a.nif");
        assert!(read(&tmp, "meshes/a.nif").is_none());
        let _ = std::fs::remove_dir_all(&tmp);
        assert_eq!(dir(Path::new("/g/Skyrim/Data")), Path::new("/g/Skyrim/arcanaeum-edits"));
    }

    #[test]
    fn a_file_in_the_old_naming_is_brought_in_per_model_and_kept() {
        let tmp = std::env::temp_dir().join(format!("arcanaeum-migrate-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let garment = |model: &str, shape: &str| serde_json::json!({ "model": model, "shape": shape, "vertices": 4, "offsets": [[0, 1.0, 0.0, 0.0]] });
        let old = serde_json::json!({ "format": "arcanaeum-edits", "version": 1, "margin": 0.15, "lock": true,
            "garments": [garment("meshes/a/belt_1.nif", "Belt1"), garment("meshes/a/belt_1.nif", "Belt2"), garment("meshes/b/pants_1.nif", "Pants")] });
        std::fs::write(tmp.join("belt.edits.json"), serde_json::to_string(&old).unwrap()).unwrap();
        // The belt already has a file with its own Belt1: that one is kept.
        let mine = serde_json::json!({ "format": "arcanaeum-edits", "version": 1, "garments": [{ "model": "meshes/a/belt_1.nif", "shape": "Belt1", "vertices": 4, "offsets": [[0, 9.0, 0.0, 0.0]] }] });
        write(&tmp, "meshes/a/belt_1.nif", &mine).unwrap();
        assert_eq!(migrate(&tmp), 1);
        let belt = read(&tmp, "meshes/a/belt_1.nif").unwrap();
        let shapes: Vec<&str> = belt["garments"].as_array().unwrap().iter().map(|g| g["shape"].as_str().unwrap()).collect();
        assert_eq!(shapes, ["Belt1", "Belt2"], "the shape already there is kept, the other is added");
        assert_eq!(belt["garments"][0]["offsets"][0][1], 9.0);
        assert_eq!(read(&tmp, "meshes/b/pants_1.nif").unwrap()["garments"].as_array().unwrap().len(), 1, "each model gets its own file");
        assert!(!tmp.join("belt.edits.json").exists() && tmp.join("belt.edits.json.migrated").exists(), "renamed, not deleted");
        assert_eq!(migrate(&tmp), 0, "nothing left to bring in");
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
