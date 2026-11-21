//! Putting saved edits into the game (ADR-0043): the meshes the edits belong to are written into `Data` as loose files at their own
//! paths, which the game prefers to the same path in an archive, with the moved points in place. A file is never written without its
//! original being kept first.
//!
//! The edits (ADR-0029) are changes of what the preview draws, in the pose it draws; the file stores the vertices before posing, so
//! each change is taken back through the shape's transform or its bones with [`skyplug_core::nif::Mesh::moved_in_file`], and only the
//! position bytes of those shapes are replaced ([`skyplug_core::nif::replace_positions`]). The same changes go on the model's `_0`
//! (lightest weight) sibling when there is one, so the item fits at both ends of the body (ADR-0042).
//!
//! `arcanaeum-edits/originals/<game path>` holds the original of every file written (the game's own bytes, from its archive or from
//! the loose file it replaced), and `arcanaeum-edits/applied.json` says what was written and whether to restore a loose original or
//! delete the file we added, so [`restore`] puts the game back exactly. Planning always starts from those originals, so writing twice
//! does not change a mesh twice.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use skyplug_core::assets::{AssetResolver, Source};
use skyplug_core::nif::{self, Skeleton};

/// One file to be written.
#[derive(Debug, Clone)]
pub struct PlannedFile {
    /// The game path, lower case with `/`: `meshes/clothes/.../belt_1.nif`.
    pub path: String,
    /// The edited model it takes its changes from (the `_1` one; this may be its `_0` sibling).
    pub model: String,
    pub shapes: usize,
    pub moved: usize,
    /// A loose file is there now (it is what gets replaced), as opposed to the game's own archive entry.
    pub was_loose: bool,
    original: Vec<u8>,
    bytes: Vec<u8>,
}

/// What writing the saved edits would change, and what could not be done.
#[derive(Debug, Clone, Default)]
pub struct Plan {
    pub files: Vec<PlannedFile>,
    pub warnings: Vec<String>,
}

fn originals_dir(dir: &Path) -> PathBuf {
    dir.join("originals")
}

fn record_file(dir: &Path) -> PathBuf {
    dir.join("applied.json")
}

/// The game's own bytes of a file: the backup of it if one was made when it was replaced before, else what the game resolves.
fn original(dir: &Path, resolver: &AssetResolver, path: &str) -> Result<Option<Vec<u8>>> {
    let backup = originals_dir(dir).join(path);
    if backup.is_file() {
        return Ok(Some(std::fs::read(&backup).with_context(|| format!("reading {}", backup.display()))?));
    }
    resolver.read_asset(path)
}

/// Every saved edit: `(model, [(shape, offsets)])`, from the files in `dir`.
fn saved_edits(dir: &Path) -> Vec<(String, Vec<(String, Vec<(usize, [f32; 3])>)>)> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut files: Vec<PathBuf> = entries.flatten().map(|e| e.path()).filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.ends_with(".edits.json"))).collect();
    files.sort();
    let mut out: Vec<(String, Vec<(String, Vec<(usize, [f32; 3])>)>)> = Vec::new();
    for file in files {
        let Some(json) = std::fs::read_to_string(&file).ok().and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok()) else { continue };
        if json["format"] != "arcanaeum-edits" {
            continue;
        }
        for g in json["garments"].as_array().cloned().unwrap_or_default() {
            let (Some(model), Some(shape)) = (g["model"].as_str(), g["shape"].as_str()) else { continue };
            let offsets: Vec<(usize, [f32; 3])> = g["offsets"]
                .as_array()
                .map(|a| a.iter().filter_map(|o| Some((o[0].as_u64()? as usize, [o[1].as_f64()? as f32, o[2].as_f64()? as f32, o[3].as_f64()? as f32]))).collect())
                .unwrap_or_default();
            if offsets.is_empty() {
                continue;
            }
            match out.iter_mut().find(|(m, _)| m == model) {
                Some((_, shapes)) => shapes.push((shape.to_string(), offsets)),
                None => out.push((model.to_string(), vec![(shape.to_string(), offsets)])),
            }
        }
    }
    out
}

/// Work out the files to write for every saved edit in `dir`. `skeleton` is the one the preview posed skinned shapes on (`None`:
/// as stored). Nothing is written.
pub fn plan(dir: &Path, resolver: &AssetResolver, skeleton: Option<&Skeleton>) -> Plan {
    let mut plan = Plan::default();
    for (model, shapes) in saved_edits(dir) {
        let model = model.to_ascii_lowercase().replace('\\', "/");
        let siblings = std::iter::once(model.clone()).chain(crate::preview::weight_zero_path(&model));
        for path in siblings {
            match plan_file(dir, resolver, skeleton, &model, &path, &shapes) {
                Ok(Some(file)) => plan.files.push(file),
                Ok(None) => {
                    if path == model {
                        plan.warnings.push(format!("{path}: the game has no such file"));
                    }
                }
                Err(e) => plan.warnings.push(format!("{path}: {e:#}")),
            }
        }
    }
    plan
}

fn plan_file(dir: &Path, resolver: &AssetResolver, skeleton: Option<&Skeleton>, model: &str, path: &str, shapes: &[(String, Vec<(usize, [f32; 3])>)]) -> Result<Option<PlannedFile>> {
    let Some(original) = original(dir, resolver, path)? else { return Ok(None) };
    let parsed = nif::parse(&original).map_err(|e| anyhow::anyhow!("reading it: {e:#}"))?;
    let mut changed: Vec<(String, Vec<[f32; 3]>)> = Vec::new();
    let mut moved = 0;
    for (shape, offsets) in shapes {
        let Some(mesh) = parsed.meshes.iter().find(|m| &m.name == shape) else {
            if path == model {
                bail!("it has no shape named '{shape}'");
            }
            continue; // the lightest-weight sibling may not have every shape: nothing to say
        };
        let n = mesh.positions.len();
        if let Some((bad, _)) = offsets.iter().find(|(v, _)| *v >= n) {
            bail!("'{shape}' has {n} vertices but the edit moves vertex {bad}: it was made on a different mesh");
        }
        let mut deltas = vec![[0.0f32; 3]; n];
        for (v, d) in offsets {
            deltas[*v] = *d;
        }
        changed.push((shape.clone(), mesh.moved_in_file(skeleton, &deltas)?));
        moved += offsets.len();
    }
    if changed.is_empty() {
        return Ok(None);
    }
    let edits: Vec<(&str, &[[f32; 3]])> = changed.iter().map(|(s, p)| (s.as_str(), p.as_slice())).collect();
    let bytes = nif::replace_positions(&original, &edits)?;
    let was_loose = matches!(resolver.resolve(path).map(|r| r.winner), Some(Source::Loose(_)));
    Ok(Some(PlannedFile { path: path.to_string(), model: model.to_string(), shapes: changed.len(), moved, was_loose, original, bytes }))
}

/// Where a game path is in `Data`, reusing the folders and file that are there whatever their case (the file system tells `Belt` from
/// `belt`, Wine resolves only one of them); what is not there yet is made in lower case.
fn data_target(data_dir: &Path, path: &str) -> PathBuf {
    let mut at = data_dir.to_path_buf();
    for part in path.split('/') {
        let found = std::fs::read_dir(&at).ok().and_then(|d| d.flatten().find(|e| e.file_name().to_string_lossy().eq_ignore_ascii_case(part)).map(|e| e.file_name()));
        at.push(found.unwrap_or_else(|| part.into()));
    }
    at
}

/// What [`write`] did.
#[derive(Debug, Clone, Default)]
pub struct Written {
    pub files: Vec<PathBuf>,
}

/// Write the planned files into the folder `stage` instead of the game, laid out like `Data` and with no original kept or record made:
/// to look at the result (`arcanaeum shot --overlay <stage>`) without changing the game.
pub fn stage(stage: &Path, plan: &Plan) -> Result<Written> {
    let mut done = Written::default();
    for file in &plan.files {
        let target = stage.join(&file.path);
        std::fs::create_dir_all(target.parent().context("a path with no folder")?)?;
        std::fs::write(&target, &file.bytes).with_context(|| format!("writing {}", target.display()))?;
        done.files.push(target);
    }
    Ok(done)
}

/// Write the planned files into `data_dir`, keeping every original first (and the record of what was written), so [`restore`] can undo it.
pub fn write(data_dir: &Path, dir: &Path, plan: &Plan) -> Result<Written> {
    let mut record = read_record(dir);
    let mut done = Written::default();
    for file in &plan.files {
        let backup = originals_dir(dir).join(&file.path);
        if !backup.is_file() {
            std::fs::create_dir_all(backup.parent().context("a path with no folder")?)?;
            std::fs::write(&backup, &file.original).with_context(|| format!("keeping the original of {}", file.path))?;
        }
        let target = data_target(data_dir, &file.path);
        std::fs::create_dir_all(target.parent().context("a path with no folder")?)?;
        std::fs::write(&target, &file.bytes).with_context(|| format!("writing {}", target.display()))?;
        record.retain(|r| r["path"] != file.path.as_str());
        record.push(serde_json::json!({ "path": file.path, "was_loose": file.was_loose, "moved": file.moved }));
        done.files.push(target);
    }
    write_record(dir, &record)?;
    Ok(done)
}

fn read_record(dir: &Path) -> Vec<serde_json::Value> {
    std::fs::read_to_string(record_file(dir)).ok().and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok()).and_then(|v| v["files"].as_array().cloned()).unwrap_or_default()
}

fn write_record(dir: &Path, files: &[serde_json::Value]) -> Result<()> {
    let json = serde_json::json!({ "format": "arcanaeum-applied", "version": 1, "files": files });
    std::fs::write(record_file(dir), serde_json::to_string_pretty(&json)?).context("writing the record of what was put in the game")
}

/// What has been written into the game and not restored: `(game path, moved points)`.
pub fn applied(dir: &Path) -> Vec<(String, usize)> {
    read_record(dir).iter().filter_map(|r| Some((r["path"].as_str()?.to_string(), r["moved"].as_u64().unwrap_or(0) as usize))).collect()
}

/// Put the game back: a loose file that was replaced gets its original back, a file that was added is deleted. Returns how many files.
pub fn restore(data_dir: &Path, dir: &Path) -> Result<usize> {
    let mut left = Vec::new();
    let mut count = 0;
    for r in read_record(dir) {
        let Some(path) = r["path"].as_str() else { continue };
        let target = data_target(data_dir, path);
        let backup = originals_dir(dir).join(path);
        let result = if r["was_loose"].as_bool().unwrap_or(false) {
            std::fs::read(&backup).and_then(|bytes| std::fs::write(&target, bytes))
        } else {
            match std::fs::remove_file(&target) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                other => other,
            }
        };
        match result {
            Ok(()) => {
                let _ = std::fs::remove_file(&backup);
                count += 1;
            }
            Err(_) => left.push(r), // keep the record, and the backup, of what could not be put back
        }
    }
    write_record(dir, &left)?;
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::preview::tests::fixture_install;

    fn edits(dir: &Path, model: &str, shape: &str, offsets: serde_json::Value) {
        crate::edits::write(dir, model, &serde_json::json!({
            "format": "arcanaeum-edits", "version": 1,
            "garments": [{ "model": model, "shape": shape, "vertices": 4, "offsets": offsets }],
        }))
        .unwrap();
    }

    fn quad_shape(data: &Path) -> (String, Vec<[f32; 3]>) {
        let nif = nif::parse(&std::fs::read(data.join("meshes/fixture/quad.nif")).unwrap()).unwrap();
        (nif.meshes[0].name.clone(), nif.meshes[0].positions.clone())
    }

    #[test]
    fn saved_edits_are_written_into_the_game_with_the_original_kept_and_restored_exactly() {
        let paths = fixture_install("gameapply");
        let (data, dir) = (paths.data_dir.clone(), crate::edits::dir(&paths.data_dir));
        let original_bytes = std::fs::read(data.join("meshes/fixture/quad.nif")).unwrap();
        let (shape, before) = quad_shape(&data);
        edits(&dir, "meshes/fixture/quad.nif", &shape, serde_json::json!([[0, 0.0, 0.0, 2.5], [2, 1.0, 0.0, 0.0]]));
        let resolver = AssetResolver::for_game(&paths).unwrap();

        let plan = plan(&dir, &resolver, None);
        assert!(plan.warnings.is_empty(), "{:?}", plan.warnings);
        assert_eq!(plan.files.len(), 1, "the fixture has no _0 sibling");
        assert_eq!((plan.files[0].path.as_str(), plan.files[0].moved, plan.files[0].was_loose), ("meshes/fixture/quad.nif", 2, true));
        assert_eq!(std::fs::read(data.join("meshes/fixture/quad.nif")).unwrap(), original_bytes, "planning writes nothing");

        write(&data, &dir, &plan).unwrap();
        let (_, after) = quad_shape(&data);
        assert_eq!(after[0], [before[0][0], before[0][1], before[0][2] + 2.5]);
        assert_eq!(after[2], [before[2][0] + 1.0, before[2][1], before[2][2]]);
        assert_eq!(after[1], before[1], "points that did not move did not");
        assert_eq!(applied(&dir), [("meshes/fixture/quad.nif".to_string(), 2)]);
        assert_eq!(std::fs::read(dir.join("originals/meshes/fixture/quad.nif")).unwrap(), original_bytes);

        // Writing again starts from the original: the mesh is moved once, not twice.
        let again = self::plan(&dir, &AssetResolver::for_game(&paths).unwrap(), None);
        write(&data, &dir, &again).unwrap();
        assert_eq!(quad_shape(&data).1, after);

        assert_eq!(restore(&data, &dir).unwrap(), 1);
        assert_eq!(std::fs::read(data.join("meshes/fixture/quad.nif")).unwrap(), original_bytes, "the original is back, byte for byte");
        assert!(applied(&dir).is_empty() && !dir.join("originals/meshes/fixture/quad.nif").exists());
    }

    #[test]
    fn an_edit_for_another_mesh_is_refused_and_a_missing_model_is_said() {
        let paths = fixture_install("gameapply_bad");
        let dir = crate::edits::dir(&paths.data_dir);
        let (shape, _) = quad_shape(&paths.data_dir);
        edits(&dir, "meshes/fixture/quad.nif", &shape, serde_json::json!([[99, 0.0, 0.0, 1.0]]));
        edits(&dir, "meshes/none.nif", "Nothing", serde_json::json!([[0, 0.0, 0.0, 1.0]]));
        let plan = plan(&dir, &AssetResolver::for_game(&paths).unwrap(), None);
        assert!(plan.files.is_empty());
        assert_eq!(plan.warnings.len(), 2, "{:?}", plan.warnings);
        assert!(plan.warnings.iter().any(|w| w.contains("vertex 99")));
        assert!(plan.warnings.iter().any(|w| w.contains("no such file")));
    }

    #[test]
    fn a_file_is_found_in_the_folders_that_are_there_whatever_their_case() {
        let root = std::env::temp_dir().join(format!("arcanaeum_target_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("Meshes/Clothes/CasualPirate")).unwrap();
        std::fs::write(root.join("Meshes/Clothes/CasualPirate/Belt_1.nif"), b"x").unwrap();
        assert_eq!(data_target(&root, "meshes/clothes/casualpirate/belt_1.nif"), root.join("Meshes/Clothes/CasualPirate/Belt_1.nif"));
        assert_eq!(data_target(&root, "meshes/clothes/casualpirate/belt_0.nif"), root.join("Meshes/Clothes/CasualPirate/belt_0.nif"), "a new file goes in the existing folder");
        assert_eq!(data_target(&root, "meshes/new/thing.nif"), root.join("Meshes/new/thing.nif"));
    }
}
