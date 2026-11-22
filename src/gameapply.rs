//! Putting saved edits in the game as a mod (ADR-0044, which replaces ADR-0043's way of overwriting files; the meshes go in an archive,
//! ADR-0050).
//!
//! Nothing the game already has is touched. The edited meshes are written as new files at `meshes/Arcanaeum/…` (the original
//! path, with that folder in front) inside one archive, [`ARCHIVE`], beside the plugin so the game loads it with the plugin, and a small plugin, [`PLUGIN`], overrides the armour addons that use the original models so they
//! use the new ones. It loads last, so it wins. Untick it in the Load Order and the game uses the originals again; the new meshes are
//! never used without it, so they can stay where they are. [`restore`] takes it all away.
//!
//! The edits (ADR-0029) are changes of what the preview draws, in the pose it draws; a file stores the vertices before posing, so each
//! change is taken back through the shape's transform or its bones with [`skyplug_core::nif::Mesh::moved_in_file`], and only the
//! position bytes of those shapes are replaced ([`skyplug_core::nif::replace_positions`]). The same changes go on the model's `_0`
//! (lightest weight) sibling when there is one, so the item fits at both ends of the body (ADR-0042); the game finds that sibling from
//! the new `_1` path as it did from the old.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use skyplug_core::armour::ArmourCatalog;
use skyplug_core::assets::AssetResolver;
use skyplug_core::nif::{self, Skeleton};

/// The plugin that points the armour addons at the edited meshes.
pub const PLUGIN: &str = "Arcanaeum Edits.esp";

/// The archive the edited meshes are in: named like [`PLUGIN`], so the game loads it when the plugin is on and not otherwise.
pub const ARCHIVE: &str = "Arcanaeum Edits.bsa";

/// The folder (under `meshes/`) the edited meshes go in.
const FOLDER: &str = "arcanaeum";

/// One mesh file to be written.
#[derive(Debug, Clone)]
pub struct PlannedFile {
    /// The game path of the model it was made from, lower case with `/`: `meshes/clothes/.../belt_1.nif`.
    pub from: String,
    /// The game path it is written to: `meshes/arcanaeum/clothes/.../belt_1.nif`.
    pub path: String,
    /// The edited (`_1`) model whose changes it has; this may be that model's `_0` sibling.
    pub model: String,
    pub shapes: usize,
    pub moved: usize,
    bytes: Vec<u8>,
}

/// What putting the saved edits in the game would write, and what could not be done.
#[derive(Debug, Clone, Default)]
pub struct Plan {
    pub files: Vec<PlannedFile>,
    /// The plugin's bytes; empty when no armour addon uses an edited model.
    plugin: Vec<u8>,
    /// How many armour addons the plugin overrides.
    pub addons: usize,
    pub warnings: Vec<String>,
}

/// The armours of the game as the editor sees them: the enabled plugins in load order **without** [`PLUGIN`] (ADR-0048). The mod's
/// own plugin points the armours at the edited copies, so with it in, the editor would show an edit's result as if it were the game's
/// mesh and every new edit would sit on top of the last one (and Reset would go back to the copy, not the game). Without it, items are
/// the game's own meshes, edits are always against those, and Reset is the game as it was.
pub fn armour_catalog(paths: &skyplug_core::GamePaths) -> Result<ArmourCatalog> {
    let mut enabled: Vec<_> = paths.plugin_status()?.into_iter().filter(|p| p.state == skyplug_core::plugins::State::Enabled).collect();
    enabled.sort_by_key(|p| p.load_order);
    let names: Vec<String> = enabled.into_iter().map(|p| p.name).filter(|n| !n.eq_ignore_ascii_case(PLUGIN)).collect();
    Ok(ArmourCatalog::open(&paths.data_dir, &names))
}

/// Where the edited version of a game path goes.
pub fn new_path(path: &str) -> String {
    let rest = path.strip_prefix("meshes/").unwrap_or(path);
    format!("meshes/{FOLDER}/{rest}")
}

fn record_file(dir: &Path) -> PathBuf {
    dir.join("applied.json")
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

/// Work out what to write for every saved edit in `dir`. `skeleton` is the one the preview posed skinned shapes on (`None`: as stored).
/// `catalog` is the armours of the load order *without* [`PLUGIN`] (the addons it would override must be read as the others leave them).
/// Nothing is written.
pub fn plan(dir: &Path, resolver: &AssetResolver, skeleton: Option<&Skeleton>, catalog: &ArmourCatalog) -> Plan {
    let mut plan = Plan::default();
    let mut swaps: Vec<(String, String)> = Vec::new();
    for (model, shapes) in saved_edits(dir) {
        let model = model.to_ascii_lowercase().replace('\\', "/");
        let mut made = Vec::new();
        for from in std::iter::once(model.clone()).chain(crate::preview::weight_zero_path(&model)) {
            match plan_file(resolver, skeleton, &model, &from, &shapes) {
                Ok(Some(file)) => made.push(file),
                Ok(None) => {
                    if from == model {
                        plan.warnings.push(format!("{from}: the game has no such file"));
                    }
                }
                Err(e) => plan.warnings.push(format!("{from}: {e:#}")),
            }
        }
        if made.iter().any(|f| f.from == model) {
            swaps.push((model.clone(), new_path(&model)));
            plan.files.extend(made);
        }
    }
    let description = "Edited meshes from Arcanaeum: points the armour addons that use an edited model at the copy under meshes/Arcanaeum. Untick this plugin to use the originals again.";
    match catalog.model_patch(&swaps, description) {
        Ok(patch) => {
            for unused in &patch.unused {
                plan.warnings.push(format!("{unused}: no armour addon uses it, so the game cannot be pointed at the edited copy"));
                plan.files.retain(|f| &f.model != unused);
            }
            if patch.addons == 0 {
                plan.files.clear();
            }
            plan.plugin = patch.bytes;
            plan.addons = patch.addons;
        }
        Err(e) => {
            plan.warnings.push(format!("the plugin could not be made: {e:#}"));
            plan.files.clear();
        }
    }
    plan
}

fn plan_file(resolver: &AssetResolver, skeleton: Option<&Skeleton>, model: &str, from: &str, shapes: &[(String, Vec<(usize, [f32; 3])>)]) -> Result<Option<PlannedFile>> {
    let Some(original) = resolver.read_asset(from)? else { return Ok(None) };
    let parsed = nif::parse(&original).map_err(|e| anyhow::anyhow!("reading it: {e:#}"))?;
    let mut changed: Vec<(String, Vec<[f32; 3]>)> = Vec::new();
    let mut moved = 0;
    for (shape, offsets) in shapes {
        let Some(mesh) = parsed.meshes.iter().find(|m| &m.name == shape) else {
            if from == model {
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
    Ok(Some(PlannedFile { from: from.to_string(), path: new_path(from), model: model.to_string(), shapes: changed.len(), moved, bytes }))
}

/// Where a game path is in `Data`, reusing the folders and file that are there whatever their case (the file system tells `Meshes` from
/// `meshes`, and Wine resolves only one of them); what is not there yet is made in lower case.
fn data_target(data_dir: &Path, path: &str) -> PathBuf {
    let mut at = data_dir.to_path_buf();
    for part in path.split('/') {
        let found = std::fs::read_dir(&at).ok().and_then(|d| d.flatten().find(|e| e.file_name().to_string_lossy().eq_ignore_ascii_case(part)).map(|e| e.file_name()));
        at.push(found.unwrap_or_else(|| part.into()));
    }
    at
}

fn put(root: &Path, path: &str, bytes: &[u8]) -> Result<PathBuf> {
    let target = data_target(root, path);
    std::fs::create_dir_all(target.parent().context("a path with no folder")?)?;
    std::fs::write(&target, bytes).with_context(|| format!("writing {}", target.display()))?;
    Ok(target)
}

/// What [`write`] did.
#[derive(Debug, Clone, Default)]
pub struct Written {
    /// Loose files (when staged).
    pub files: Vec<PathBuf>,
    /// The archive of the meshes (when made in the game) and how many meshes are in it.
    pub archive: Option<PathBuf>,
    pub meshes: usize,
    pub plugin: Option<PathBuf>,
}

/// Write the plan into the folder `stage` instead of the game, laid out like `Data` (the plugin at its top), and enable nothing: to look at
/// the files (`arcanaeum shot --overlay <stage> --replace OLD=NEW`) without changing the game.
pub fn stage(stage: &Path, plan: &Plan) -> Result<Written> {
    let mut done = Written::default();
    for file in &plan.files {
        done.files.push(put(stage, &file.path, &file.bytes)?);
        done.meshes += 1;
    }
    if !plan.plugin.is_empty() {
        done.plugin = Some(put(stage, PLUGIN, &plan.plugin)?);
    }
    Ok(done)
}

/// Make the mod in the game: the meshes in one archive in `Data`, the plugin beside it, the plugin switched on last in `Plugins.txt`, and a
/// record of it all so [`restore`] can take it away. Nothing the game had is changed. The archive is written whole each time, so a mesh
/// of an edit that was reset is gone from it; the loose meshes of the first version of the mod (ADR-0044) are taken away.
pub fn write(data_dir: &Path, plugins_txt: &Path, dir: &Path, plan: &Plan) -> Result<Written> {
    if plan.plugin.is_empty() {
        bail!("no armour addon uses an edited model: there is nothing to put in the game");
    }
    let mut done = Written::default();
    if let Some(old) = read_record(dir) {
        remove_loose_meshes(data_dir, &old);
    }
    let files: Vec<(String, Vec<u8>)> = plan.files.iter().map(|f| (f.path.clone(), f.bytes.clone())).collect();
    let archive = data_dir.join(ARCHIVE);
    skyplug_core::bsa::write_archive(&archive, &files)?;
    done.meshes = files.len();
    done.archive = Some(archive);
    done.plugin = Some(put(data_dir, PLUGIN, &plan.plugin)?);
    // The plugin is enabled where it is added (last) or, if the user already has it in the list, where they put it.
    skyplug_core::plugins::set_plugin_enabled(plugins_txt, PLUGIN, true)?;
    let recorded: Vec<_> = plan.files.iter().map(|f| serde_json::json!({ "path": f.path, "moved": f.moved })).collect();
    std::fs::create_dir_all(dir)?;
    let json = serde_json::json!({ "format": "arcanaeum-applied", "version": 3, "plugin": PLUGIN, "archive": ARCHIVE, "addons": plan.addons, "files": recorded });
    std::fs::write(record_file(dir), serde_json::to_string_pretty(&json)?).context("writing the record of what was put in the game")?;
    Ok(done)
}

/// The loose meshes a version 2 record says were written (before the archive), deleted with the folders that leaves empty.
fn remove_loose_meshes(data_dir: &Path, record: &serde_json::Value) -> usize {
    if record["version"] != 2 {
        return 0;
    }
    let paths = record["files"].as_array().cloned().unwrap_or_default();
    paths.iter().filter_map(|f| f["path"].as_str()).filter(|p| remove_file_and_empty_folders(data_dir, p)).count()
}

/// Delete a game path's file under `data_dir` and the folders that leaves empty, from the deepest up (never `meshes` itself).
fn remove_file_and_empty_folders(data_dir: &Path, path: &str) -> bool {
    let target = data_target(data_dir, path);
    let removed = std::fs::remove_file(&target).is_ok();
    let mut at = target.parent().map(Path::to_path_buf);
    while let Some(folder) = at {
        if folder == data_dir.join("meshes") || folder == data_dir || std::fs::remove_dir(&folder).is_err() {
            break;
        }
        at = folder.parent().map(Path::to_path_buf);
    }
    removed
}

fn read_record(dir: &Path) -> Option<serde_json::Value> {
    let json: serde_json::Value = std::fs::read_to_string(record_file(dir)).ok().and_then(|t| serde_json::from_str(&t).ok())?;
    // Version 2 wrote loose meshes; version 3 writes an archive. Both can be taken away.
    (json["format"] == "arcanaeum-applied" && (json["version"] == 2 || json["version"] == 3)).then_some(json)
}

/// What the mod holds now: `(game path, moved points)` of each mesh it wrote, and the addons it overrides.
pub fn applied(dir: &Path) -> (Vec<(String, usize)>, usize) {
    let Some(r) = read_record(dir) else { return (Vec::new(), 0) };
    let files = r["files"].as_array().map(|a| a.iter().filter_map(|f| Some((f["path"].as_str()?.to_string(), f["moved"].as_u64().unwrap_or(0) as usize))).collect()).unwrap_or_default();
    (files, r["addons"].as_u64().unwrap_or(0) as usize)
}

/// Take the mod away: the plugin is switched off in `Plugins.txt` and deleted, and so are the archive and, for a mod made by version 2, its
/// loose meshes and the folders left empty by that. Returns how many files were deleted.
pub fn restore(data_dir: &Path, plugins_txt: &Path, dir: &Path) -> Result<usize> {
    let Some(record) = read_record(dir) else { return Ok(0) };
    let mut count = 0;
    skyplug_core::plugins::set_plugin_enabled(plugins_txt, PLUGIN, false)?;
    for name in [PLUGIN, ARCHIVE] {
        if std::fs::remove_file(data_target(data_dir, name)).is_ok() {
            count += 1;
        }
    }
    count += remove_loose_meshes(data_dir, &record);
    let _ = std::fs::remove_file(record_file(dir));
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::preview::tests::fixture_install;

    #[test]
    fn the_edited_copy_of_a_model_goes_under_its_own_folder() {
        assert_eq!(new_path("meshes/clothes/belt_1.nif"), "meshes/arcanaeum/clothes/belt_1.nif");
        assert_eq!(new_path("clothes/belt_1.nif"), "meshes/arcanaeum/clothes/belt_1.nif");
    }

    #[test]
    fn a_file_is_found_in_the_folders_that_are_there_whatever_their_case() {
        let root = std::env::temp_dir().join(format!("arcanaeum_target_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("Meshes/Clothes/CasualPirate")).unwrap();
        std::fs::write(root.join("Meshes/Clothes/CasualPirate/Belt_1.nif"), b"x").unwrap();
        assert_eq!(data_target(&root, "meshes/clothes/casualpirate/belt_1.nif"), root.join("Meshes/Clothes/CasualPirate/Belt_1.nif"));
        assert_eq!(data_target(&root, "meshes/arcanaeum/new/thing.nif"), root.join("Meshes/arcanaeum/new/thing.nif"), "under the existing Meshes folder");
    }

    #[test]
    fn updating_the_mod_rewrites_the_archive_and_takes_away_what_version_two_wrote_loose() {
        let paths = fixture_install("gameapply_update");
        let (data, dir) = (paths.data_dir.clone(), crate::edits::dir(&paths.data_dir));
        let file = |name: &str| PlannedFile { from: format!("meshes/{name}.nif"), path: format!("meshes/arcanaeum/{name}.nif"), model: format!("meshes/{name}.nif"), shapes: 1, moved: 1, bytes: name.as_bytes().to_vec() };
        let plan = |names: &[&str]| Plan { files: names.iter().map(|n| file(n)).collect(), plugin: vec![9; 8], addons: 1, warnings: Vec::new() };
        let listed = || {
            let a = skyplug_core::bsa::Archive::open(data.join(ARCHIVE)).unwrap();
            let mut names: Vec<String> = a.entries().iter().map(|e| e.path.clone()).collect();
            names.sort();
            names
        };
        // A mod made by the first version: loose meshes and a version 2 record.
        for name in ["old/loose"] {
            let loose = data.join(format!("meshes/arcanaeum/{name}.nif"));
            std::fs::create_dir_all(loose.parent().unwrap()).unwrap();
            std::fs::write(&loose, b"x").unwrap();
        }
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(record_file(&dir), r#"{"format":"arcanaeum-applied","version":2,"files":[{"path":"meshes/arcanaeum/old/loose.nif","moved":1}]}"#).unwrap();
        write(&data, &paths.plugins_txt, &dir, &plan(&["a/one", "b/two"])).unwrap();
        assert!(!data.join("meshes/arcanaeum").exists(), "the loose meshes of version 2 are gone");
        assert_eq!(listed().len(), 2);
        // An edit was reset: the next version has only the second mesh.
        write(&data, &paths.plugins_txt, &dir, &plan(&["b/two"])).unwrap();
        assert_eq!(listed(), vec!["meshes\\arcanaeum\\b\\two.nif".to_string()]);
        assert_eq!(applied(&dir).0.len(), 1);
        // Removing the mod leaves nothing of it.
        restore(&data, &paths.plugins_txt, &dir).unwrap();
        assert!(!data.join(ARCHIVE).exists() && !data.join(PLUGIN).exists());
    }

    #[test]
    fn a_plan_with_no_addon_using_the_model_writes_nothing() {
        let paths = fixture_install("gameapply_none");
        let dir = crate::edits::dir(&paths.data_dir);
        let nif = nif::parse(&std::fs::read(paths.data_dir.join("meshes/fixture/quad.nif")).unwrap()).unwrap();
        crate::edits::write(&dir, "meshes/fixture/quad.nif", &serde_json::json!({
            "format": "arcanaeum-edits", "version": 1,
            "garments": [{ "model": "meshes/fixture/quad.nif", "shape": nif.meshes[0].name, "vertices": 4, "offsets": [[0, 0.0, 0.0, 2.5]] }],
        })).unwrap();
        let resolver = AssetResolver::for_game(&paths).unwrap();
        // An empty catalog: no armour addon uses the model, so there is no plugin and so no files.
        let catalog = ArmourCatalog::open(&paths.data_dir, &[]);
        let p = plan(&dir, &resolver, None, &catalog);
        assert!(p.files.is_empty() && p.addons == 0, "{p:?}");
        assert!(p.warnings.iter().any(|w| w.contains("no armour addon uses")), "{:?}", p.warnings);
        assert!(write(&paths.data_dir, &paths.plugins_txt, &dir, &p).is_err());
    }
}
