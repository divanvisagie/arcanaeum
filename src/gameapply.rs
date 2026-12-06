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
    /// How many triangles it has cut away (ADR-0054).
    pub cut: usize,
    bytes: Vec<u8>,
}

/// One package's plugin (ADR-0052).
#[derive(Debug, Clone)]
pub struct GroupFile {
    pub package: String,
    /// `Arcanaeum Group <package>.esp`.
    pub file: String,
    pub groups: usize,
    bytes: Vec<u8>,
    /// The merged models of the package's groups (ADR-0053), by game path, for the archive named like the plugin; empty for a package with
    /// none.
    meshes: Vec<(String, Vec<u8>)>,
}

impl GroupFile {
    /// How many merged model files the package's archive will hold.
    pub fn meshes_len(&self) -> usize {
        self.meshes.len()
    }
}

/// The archive of a package's plugin: the same name with `.bsa`, so the game loads it with the plugin.
pub fn archive_name(plugin: &str) -> String {
    format!("{}.bsa", plugin.strip_suffix(".esp").unwrap_or(plugin))
}

impl Plan {
    /// The packages' plugins the plan would write.
    pub fn packages(&self) -> &[GroupFile] {
        &self.group_files
    }
}

/// What putting the saved edits in the game would write, and what could not be done.
#[derive(Debug, Clone, Default)]
pub struct Plan {
    pub files: Vec<PlannedFile>,
    /// The plugin's bytes; empty when no armour addon uses an edited model.
    plugin: Vec<u8>,
    /// How many armour addons the plugin overrides.
    pub addons: usize,
    /// The plugin of groups (ADR-0051), and how many there are in it; empty when there are none (or none could be made).
    group_files: Vec<GroupFile>,
    pub groups: usize,
    pub warnings: Vec<String>,
}

/// The armours of the game as the editor sees them: the enabled plugins in load order **without** [`PLUGIN`] (ADR-0048). That mod's
/// plugin points the armours at the edited copies, so with it in, the editor would show an edit's result as if it were the game's
/// mesh and every new edit would sit on top of the last one (and Reset would go back to the copy, not the game). Without it, items are
/// the game's own meshes, edits are always against those, and Reset is the game as it was. The plugins of packages (ADR-0052) *are* in:
/// they add armours and change none, so a package's armours can be picked and looked at like any other plugin's.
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

/// What was saved for one shape of a model: points moved, and triangles cut away (ADR-0054).
#[derive(Debug, Clone, Default)]
struct ShapeEdit {
    shape: String,
    offsets: Vec<(usize, [f32; 3])>,
    /// Triangle numbers, in the order the shape's file lists them, and how many triangles the shape had when they were chosen.
    removed: Vec<usize>,
    triangles: Option<usize>,
    /// Textures swapped for others: `(slot, path)`, as the game writes the path (ADR-0055).
    textures: Vec<(usize, String)>,
}

/// Every saved edit: `(model, shapes)`, from the files in `dir`.
fn saved_edits(dir: &Path) -> Vec<(String, Vec<ShapeEdit>)> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut files: Vec<PathBuf> = entries.flatten().map(|e| e.path()).filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.ends_with(".edits.json"))).collect();
    files.sort();
    let mut out: Vec<(String, Vec<ShapeEdit>)> = Vec::new();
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
            // Cuts are not here: they belong to a group's piece (ADR-0054), see `saved_cuts`.
            if offsets.is_empty() {
                continue;
            }
            let edit = ShapeEdit { shape: shape.to_string(), offsets, ..ShapeEdit::default() };
            match out.iter_mut().find(|(m, _)| m == model) {
                Some((_, shapes)) => shapes.push(edit),
                None => out.push((model.to_string(), vec![edit])),
            }
        }
    }
    out
}

/// What is cut in the pieces of the group `group` (its editor ID), as `(model, shapes)` with the model as `saved_edits` names it.
fn saved_cuts(dir: &Path, group: &str) -> Vec<(String, Vec<ShapeEdit>)> {
    let mut out: Vec<(String, Vec<ShapeEdit>)> = Vec::new();
    for g in crate::edits::read_cuts(dir, group) {
        let (Some(model), Some(shape)) = (g["model"].as_str(), g["shape"].as_str()) else { continue };
        let removed: Vec<usize> = g["removed"].as_array().map(|a| a.iter().filter_map(|t| t.as_u64().map(|t| t as usize)).collect()).unwrap_or_default();
        if removed.is_empty() {
            continue;
        }
        let model = model.to_ascii_lowercase().replace('\\', "/");
        let edit = ShapeEdit { shape: shape.to_string(), removed, triangles: g["triangles"].as_u64().map(|n| n as usize), ..ShapeEdit::default() };
        match out.iter_mut().find(|(m, _)| *m == model) {
            Some((_, shapes)) => shapes.push(edit),
            None => out.push((model, vec![edit])),
        }
    }
    // Swapped textures (ADR-0055), put with the shape's cuts if it has some.
    for t in crate::edits::read_textures(dir, group) {
        let (Some(model), Some(shape), Some(slot), Some(path)) = (t["model"].as_str(), t["shape"].as_str(), t["slot"].as_u64(), t["path"].as_str()) else { continue };
        let model = model.to_ascii_lowercase().replace('\\', "/");
        let at = match out.iter().position(|(m, _)| *m == model) {
            Some(at) => at,
            None => {
                out.push((model, Vec::new()));
                out.len() - 1
            }
        };
        match out[at].1.iter_mut().find(|s| s.shape == shape) {
            Some(s) => s.textures.push((slot as usize, path.to_string())),
            None => out[at].1.push(ShapeEdit { shape: shape.to_string(), textures: vec![(slot as usize, path.to_string())], ..ShapeEdit::default() }),
        }
    }
    out
}

/// The saved edits with a group's cuts put in: for each model, the moved points and the cuts of the shapes they are for.
fn with_cuts(edits: &[(String, Vec<ShapeEdit>)], cuts: Vec<(String, Vec<ShapeEdit>)>) -> Vec<(String, Vec<ShapeEdit>)> {
    let mut out = edits.to_vec();
    for (model, shapes) in cuts {
        let at = match out.iter().position(|(m, _)| m.eq_ignore_ascii_case(&model)) {
            Some(at) => at,
            None => {
                out.push((model, Vec::new()));
                out.len() - 1
            }
        };
        for cut in shapes {
            match out[at].1.iter_mut().find(|s| s.shape == cut.shape) {
                Some(s) => {
                    s.removed = cut.removed;
                    s.triangles = cut.triangles;
                    s.textures = cut.textures;
                }
                None => out[at].1.push(cut),
            }
        }
    }
    out
}

/// Work out what to write for every saved edit in `dir`. `skeleton` is the one the preview posed skinned shapes on (`None`: as stored).
/// `catalog` is the armours of the load order *without* [`PLUGIN`] (the addons it would override must be read as the others leave them).
/// Nothing is written.
pub fn plan(dir: &Path, resolver: &AssetResolver, skeleton: Option<&Skeleton>, catalog: &ArmourCatalog, groups: &[crate::groups::Group]) -> Plan {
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
    plan_groups(&mut plan, dir, resolver, skeleton, catalog, groups);
    plan
}

/// A plugin for each package of groups (ADR-0052), with the archive of the merged models of its groups (ADR-0053). A group that can't be
/// made (a piece's plugin is off, a piece has a script, a model can't be merged) is left out with a warning, and the others are still written.
fn plan_groups(plan: &mut Plan, dir: &Path, resolver: &AssetResolver, skeleton: Option<&Skeleton>, catalog: &ArmourCatalog, groups: &[crate::groups::Group]) {
    let edits = saved_edits(dir);
    for package in crate::groups::packages(groups) {
        let mut meshes: Vec<(String, Vec<u8>)> = Vec::new();
        let mut specs = Vec::new();
        for g in groups.iter().filter(|g| g.package.eq_ignore_ascii_case(&package)) {
            let mut spec = group_spec(g);
            if g.merged {
                // The moved points of the pieces' models, and what is cut in this group's pieces (ADR-0054): the copy that points an existing
                // armour at an edited model has no cuts.
                let edits = with_cuts(&edits, saved_cuts(dir, &g.editor_id));
                match merged_model(&package, g, catalog, resolver, skeleton, &edits) {
                    Ok((model, files)) => {
                        spec.model = Some(model);
                        meshes.extend(files);
                    }
                    Err(e) => {
                        plan.warnings.push(format!("the group {} is left out: {e:#}", g.name));
                        continue;
                    }
                }
            }
            match catalog.group_plugin(std::slice::from_ref(&spec), "") {
                Ok(_) => specs.push(spec),
                Err(e) => plan.warnings.push(format!("the group {} is left out: {e:#}", g.name)),
            }
        }
        let description = format!("The package {package} from Arcanaeum: new armours worn as several others together. Untick this plugin to take them away.");
        match catalog.group_plugin(&specs, &description) {
            Ok(made) if !made.bytes.is_empty() => {
                plan.groups += specs.len();
                plan.group_files.push(GroupFile { file: crate::groups::plugin_name(&package), package, groups: specs.len(), bytes: made.bytes, meshes });
            }
            Ok(_) => {}
            Err(e) => plan.warnings.push(format!("the package {package} could not be made: {e:#}")),
        }
    }
}

/// A name for a folder or file of the merged models: lower case letters, digits and `_`.
fn slug(text: &str) -> String {
    let s: String = text.to_ascii_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
    s.trim_matches('_').to_string()
}

/// The merged model of a group, one file for each body and body weight, and the archive paths they are written to.
fn merged_model(
    package: &str,
    g: &crate::groups::Group,
    catalog: &ArmourCatalog,
    resolver: &AssetResolver,
    skeleton: Option<&Skeleton>,
    edits: &[(String, Vec<ShapeEdit>)],
) -> Result<(skyplug_core::armour::GroupModel, Vec<(String, Vec<u8>)>)> {
    use skyplug_core::armour::{FormKey, GroupModel, MergedBody};
    let keys: Vec<FormKey> = g.pieces.iter().map(|p| FormKey { plugin: p.plugin.clone(), id: p.id }).collect();
    let models = catalog.group_models(&keys)?;
    // The slots the merged model is worn in: every partition of it is put in one of them, so nothing worn in another slot can hide a part.
    let slots = match g.slots {
        Some(s) => s,
        None => catalog.group_slots(&keys)?,
    };
    // A model as the game has it, with the saved edits of it put in (they are the editor's work on this piece).
    let read = |path: &str, sibling_of: Option<&str>| -> Result<Option<Vec<u8>>> {
        let model = sibling_of.unwrap_or(path).to_ascii_lowercase().replace('\\', "/");
        match edits.iter().find(|(m, _)| *m == model) {
            Some((_, shapes)) => Ok(plan_file(resolver, skeleton, &model, &path.to_ascii_lowercase().replace('\\', "/"), shapes)?.map(|f| f.bytes).or(resolver.read_asset(path)?)),
            None => Ok(resolver.read_asset(path)?),
        }
    };
    let folder = format!("meshes/{FOLDER}/groups/{}", slug(package));
    let name = slug(&g.editor_id);
    let mut files: Vec<(String, Vec<u8>)> = Vec::new();
    let mut body = |paths: Vec<String>, stem: &str| -> Result<Option<MergedBody>> {
        let mut ones: Vec<Vec<u8>> = Vec::new();
        let mut zeros: Vec<Option<Vec<u8>>> = Vec::new();
        for p in &paths {
            ones.push(read(p, None)?.with_context(|| format!("the game has no {p}"))?);
            zeros.push(match crate::preview::weight_zero_path(p) {
                Some(z) => read(&z, Some(p))?,
                None => None,
            });
        }
        let merged = match nif::merge(&ones.iter().map(Vec::as_slice).collect::<Vec<_>>(), Some(slots)) {
            Ok(merged) => merged,
            // A single model in the older (Skyrim LE) format has nothing to merge and can't be rewritten: the group keeps the piece's own model.
            Err(e) if ones.len() == 1 && e.downcast_ref::<nif::LegacyFormat>().is_some() => return Ok(None),
            Err(e) => return Err(e.context("merging the models: an older (Skyrim LE) model can only be in a group of its own")),
        };
        files.push((format!("{folder}/{name}{stem}_1.nif"), merged.bytes));
        // The lightest weight, when any of the models has one (the game finds it from the other's name); a model with none stands for it.
        if zeros.iter().any(Option::is_some) {
            let lightest: Vec<&[u8]> = zeros.iter().zip(&ones).map(|(z, o)| z.as_deref().unwrap_or(o.as_slice())).collect();
            files.push((format!("{folder}/{name}{stem}_0.nif"), nif::merge(&lightest, Some(slots)).context("merging the lightest weight of the models")?.bytes));
        }
        Ok(Some(MergedBody { path: format!("{folder}/{name}{stem}_1.nif"), shapes: merged.shapes }))
    };
    let female: Vec<String> = models.iter().map(|m| m.female.clone()).collect();
    let male: Vec<String> = models.iter().map(|m| m.male.clone()).collect();
    let same = female == male;
    let f = body(female, "")?;
    let m = if same { f.clone() } else { body(male, "_m")? };
    Ok((GroupModel { female: f, male: m }, files))
}

/// A group as what `skyplug-core` writes.
fn group_spec(g: &crate::groups::Group) -> skyplug_core::armour::GroupSpec {
    use skyplug_core::armour::{FormKey, GroupSpec};
    GroupSpec {
        slots: g.slots,
        model: None,
        object_id: g.object_id,
        editor_id: g.editor_id.clone(),
        name: g.name.clone(),
        pieces: g.pieces.iter().map(|p| FormKey { plugin: p.plugin.clone(), id: p.id }).collect(),
        value: g.value,
        weight: g.weight,
        armour_rating: g.rating,
        enchantment: g.enchantment.as_ref().map(|e| skyplug_core::armour::GroupEnchantment {
            object_id: e.object_id,
            editor_id: format!("{}Ench", g.editor_id),
            name: e.name.clone(),
            effects: e
                .effects
                .iter()
                .map(|f| skyplug_core::armour::GroupEffect { effect: FormKey { plugin: f.plugin.clone(), id: f.id }, magnitude: f.magnitude, area: f.area, duration: f.duration })
                .collect(),
        }),
        recipe: g.recipe.as_ref().map(|r| skyplug_core::armour::GroupRecipe {
            object_id: r.object_id,
            editor_id: format!("{}Recipe", g.editor_id),
            ingredients: r.ingredients.iter().map(|i| skyplug_core::armour::GroupIngredient { item: FormKey { plugin: i.plugin.clone(), id: i.id }, count: i.count }).collect(),
        }),
        tempering: g.tempering.as_ref().map(|r| skyplug_core::armour::GroupRecipe {
            object_id: r.object_id,
            editor_id: format!("{}Temper", g.editor_id),
            ingredients: r.ingredients.iter().map(|i| skyplug_core::armour::GroupIngredient { item: FormKey { plugin: i.plugin.clone(), id: i.id }, count: i.count }).collect(),
        }),
    }
}

fn plan_file(resolver: &AssetResolver, skeleton: Option<&Skeleton>, model: &str, from: &str, shapes: &[ShapeEdit]) -> Result<Option<PlannedFile>> {
    let Some(original) = resolver.read_asset(from)? else { return Ok(None) };
    let parsed = nif::parse(&original).map_err(|e| anyhow::anyhow!("reading it: {e:#}"))?;
    let mut changed: Vec<(String, Vec<[f32; 3]>)> = Vec::new();
    let mut cuts: Vec<(&str, &[usize])> = Vec::new();
    let mut moved = 0;
    let mut cut = 0;
    let mut touched = 0;
    let mut swaps: Vec<(&str, usize, &str)> = Vec::new();
    for ShapeEdit { shape, offsets, removed, triangles, textures } in shapes {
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
        if !removed.is_empty() && *triangles != Some(mesh.triangles.len()) {
            bail!("'{shape}' has {} triangles but the edit cut some of {}: it was made on a different mesh", mesh.triangles.len(), triangles.map_or("an unknown number".to_string(), |t| t.to_string()));
        }
        if !offsets.is_empty() {
            let mut deltas = vec![[0.0f32; 3]; n];
            for (v, d) in offsets {
                deltas[*v] = *d;
            }
            changed.push((shape.clone(), mesh.moved_in_file(skeleton, &deltas)?));
            moved += offsets.len();
        }
        if !removed.is_empty() {
            cuts.push((shape.as_str(), removed.as_slice()));
            cut += removed.len();
        }
        swaps.extend(textures.iter().map(|(slot, path)| (shape.as_str(), *slot, path.as_str())));
        touched += 1;
    }
    if touched == 0 {
        return Ok(None);
    }
    let edits: Vec<(&str, &[[f32; 3]])> = changed.iter().map(|(s, p)| (s.as_str(), p.as_slice())).collect();
    let mut bytes = if edits.is_empty() { original } else { nif::replace_positions(&original, &edits)? };
    if !cuts.is_empty() {
        bytes = nif::remove_triangles(&bytes, &cuts)?;
    }
    if !swaps.is_empty() {
        bytes = nif::replace_textures(&bytes, &swaps)?;
    }
    Ok(Some(PlannedFile { from: from.to_string(), path: new_path(from), model: model.to_string(), shapes: touched, moved, cut, bytes }))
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
    /// The plugins of the packages, when there are any.
    pub group_plugins: Vec<PathBuf>,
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
    for file in &plan.group_files {
        done.group_plugins.push(put(stage, &file.file, &file.bytes)?);
        for (path, bytes) in &file.meshes {
            put(stage, path, bytes)?;
            done.meshes += 1;
        }
    }
    Ok(done)
}

/// Make the mod in the game: the meshes in one archive in `Data`, the plugin beside it, the plugin of groups (ADR-0051), each switched on last
/// in `Plugins.txt`, and a record of it all so [`restore`] can take it away. Nothing the game had is changed. The archive is written whole
/// each time, so a mesh of an edit that was reset is gone from it; the loose meshes of the first version of the mod (ADR-0044) are taken
/// away. With no edits to put in, an earlier edits plugin and archive are taken away; with no groups, an earlier groups plugin is.
pub fn write(data_dir: &Path, plugins_txt: &Path, dir: &Path, plan: &Plan) -> Result<Written> {
    if plan.plugin.is_empty() && plan.group_files.is_empty() {
        bail!("no armour addon uses an edited model and there are no groups: there is nothing to put in the game");
    }
    let mut done = Written::default();
    let old = read_record(dir);
    if let Some(old) = &old {
        remove_loose_meshes(data_dir, old);
    }
    if plan.plugin.is_empty() {
        for name in [PLUGIN, ARCHIVE] {
            drop_file(data_dir, name);
        }
        skyplug_core::plugins::set_plugin_enabled(plugins_txt, PLUGIN, false)?;
    } else {
        let files: Vec<(String, Vec<u8>)> = plan.files.iter().map(|f| (f.path.clone(), f.bytes.clone())).collect();
        let archive = data_dir.join(ARCHIVE);
        skyplug_core::bsa::write_archive(&archive, &files)?;
        done.meshes = files.len();
        done.archive = Some(archive);
        done.plugin = Some(put(data_dir, PLUGIN, &plan.plugin)?);
        // The plugin is enabled where it is added (last) or, if the user already has it in the list, where they put it.
        skyplug_core::plugins::set_plugin_enabled(plugins_txt, PLUGIN, true)?;
    }
    // Each package's plugin, switched on last; the plugins of packages that are gone, and the one all groups were in before packages, are
    // taken away.
    let wanted: Vec<&str> = plan.group_files.iter().map(|f| f.file.as_str()).collect();
    let mut before: Vec<String> = old.as_ref().map(|o| o["group_plugins"].as_array().cloned().unwrap_or_default().iter().filter_map(|v| v.as_str().map(String::from)).collect()).unwrap_or_default();
    before.push(crate::groups::LEGACY_PLUGIN.to_string());
    for name in before.iter().filter(|n| !wanted.iter().any(|w| w.eq_ignore_ascii_case(n))) {
        drop_file(data_dir, &archive_name(name));
        if drop_file(data_dir, name) {
            skyplug_core::plugins::set_plugin_enabled(plugins_txt, name, false)?;
        }
    }
    for file in &plan.group_files {
        done.group_plugins.push(put(data_dir, &file.file, &file.bytes)?);
        // The merged models of the package's groups, in an archive named like the plugin; one that is no longer needed is taken away.
        if file.meshes.is_empty() {
            drop_file(data_dir, &archive_name(&file.file));
        } else {
            skyplug_core::bsa::write_archive(data_dir.join(archive_name(&file.file)), &file.meshes)?;
            done.meshes += file.meshes.len();
        }
        skyplug_core::plugins::set_plugin_enabled(plugins_txt, &file.file, true)?;
    }
    let recorded: Vec<_> = plan.files.iter().map(|f| serde_json::json!({ "path": f.path, "moved": f.moved, "cut": f.cut })).collect();
    std::fs::create_dir_all(dir)?;
    let json = serde_json::json!({
        "format": "arcanaeum-applied", "version": 3, "plugin": PLUGIN, "archive": ARCHIVE, "addons": plan.addons, "files": recorded,
        "group_plugins": plan.group_files.iter().map(|f| f.file.clone()).collect::<Vec<_>>(), "groups": plan.groups,
    });
    std::fs::write(record_file(dir), serde_json::to_string_pretty(&json)?).context("writing the record of what was put in the game")?;
    Ok(done)
}

/// Delete a file of `Data` by its name; whether there was one.
fn drop_file(data_dir: &Path, name: &str) -> bool {
    std::fs::remove_file(data_target(data_dir, name)).is_ok()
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

/// How many groups the mod holds now.
pub fn applied_groups(dir: &Path) -> usize {
    read_record(dir).and_then(|r| r["groups"].as_u64()).unwrap_or(0) as usize
}

/// The plugins of the packages the mod holds now.
pub fn applied_group_plugins(dir: &Path) -> Vec<String> {
    read_record(dir).map(|r| r["group_plugins"].as_array().cloned().unwrap_or_default().iter().filter_map(|v| v.as_str().map(String::from)).collect()).unwrap_or_default()
}

/// Take the mod away: the plugins are switched off in `Plugins.txt` and deleted, and so are the archive and, for a mod made by version 2, its
/// loose meshes and the folders left empty by that. Returns how many files were deleted.
pub fn restore(data_dir: &Path, plugins_txt: &Path, dir: &Path) -> Result<usize> {
    let Some(record) = read_record(dir) else { return Ok(0) };
    let mut count = 0;
    skyplug_core::plugins::set_plugin_enabled(plugins_txt, PLUGIN, false)?;
    let mut packages: Vec<String> = record["group_plugins"].as_array().cloned().unwrap_or_default().iter().filter_map(|v| v.as_str().map(String::from)).collect();
    packages.push(crate::groups::LEGACY_PLUGIN.to_string());
    for name in &packages {
        skyplug_core::plugins::set_plugin_enabled(plugins_txt, name, false)?;
    }
    let archives: Vec<String> = packages.iter().map(|p| archive_name(p)).collect();
    for name in [PLUGIN, ARCHIVE].into_iter().chain(packages.iter().map(String::as_str)).chain(archives.iter().map(String::as_str)) {
        if drop_file(data_dir, name) {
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
        let file = |name: &str| PlannedFile { from: format!("meshes/{name}.nif"), path: format!("meshes/arcanaeum/{name}.nif"), model: format!("meshes/{name}.nif"), shapes: 1, moved: 1, cut: 0, bytes: name.as_bytes().to_vec() };
        let plan = |names: &[&str]| Plan { files: names.iter().map(|n| file(n)).collect(), plugin: vec![9; 8], addons: 1, ..Plan::default() };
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
    fn each_package_of_groups_is_its_own_plugin_and_the_mod_takes_them_all_away() {
        use skyplug_core::records::PluginFile;
        let paths = fixture_install("gameapply_groups");
        let (data, dir) = (paths.data_dir.clone(), crate::edits::dir(&paths.data_dir));
        let catalog = armour_catalog(&paths).unwrap();
        let armour = catalog.armours_in("Fixture.esp", None).unwrap().remove(0);
        let group = |id: u32, edid: &str, plugin: &str| crate::groups::Group {
            object_id: id,
            editor_id: edid.into(),
            name: format!("{edid} name"),
            pieces: vec![crate::groups::Piece { plugin: plugin.into(), id: armour.key.id, name: armour.label().into(), slots: armour.slots, value: 0, weight: 0.0, rating: 0.0 }],
            value: Some(10),
            weight: None,
            rating: None,
            enchantment: None,
            recipe: None,
            tempering: None,
            slots: None,
            merged: false,
            package: "One".into(),
        };
        let resolver = AssetResolver::for_game(&paths).unwrap();
        // The plugin all groups were in before packages is taken away when the packages are written.
        std::fs::write(data.join(crate::groups::LEGACY_PLUGIN), b"x").unwrap();
        skyplug_core::plugins::set_plugin_enabled(&paths.plugins_txt, crate::groups::LEGACY_PLUGIN, true).unwrap();
        // Groups and no edits: the package's plugin alone is made, and switched on.
        let p = plan(&dir, &resolver, None, &catalog, &[group(0x800, "ArcGroupOne", &armour.defined_in)]);
        assert_eq!(p.groups, 1, "{:?}", p.warnings);
        assert!(p.plugin.is_empty() && p.files.is_empty());
        let done = write(&data, &paths.plugins_txt, &dir, &p).unwrap();
        assert!(done.group_plugins.len() == 1 && done.plugin.is_none());
        assert!(!data.join(crate::groups::LEGACY_PLUGIN).exists() && !std::fs::read_to_string(&paths.plugins_txt).unwrap().contains("*Arcanaeum Groups.esp"), "the old shared plugin is gone");
        assert!(!data.join(ARCHIVE).exists() && !data.join(PLUGIN).exists(), "no edits, so no archive and no edits plugin");
        assert_eq!(std::fs::read_to_string(&paths.plugins_txt).unwrap().lines().last(), Some("*Arcanaeum Group One.esp"));
        let one = crate::groups::plugin_name("One");
        let file = PluginFile::open(data.join(&one)).unwrap();
        assert!(file.is_light());
        let records = file.records(b"ARMO").unwrap().records;
        assert_eq!((records.len(), records[0].editor_id().as_deref()), (1, Some("ArcGroupOne")));
        assert_eq!(applied_groups(&dir), 1);
        // The editor sees a package's plugin like any other: its armour can be picked and looked at. (Not the edits plugin, ADR-0048.)
        let seen = armour_catalog(&paths).unwrap();
        assert!(seen.plugins_with_armours().iter().any(|(n, count)| n == &one && *count == 1), "{:?}", seen.plugins_with_armours());
        let armours = seen.armours_in(&one, None).unwrap();
        assert_eq!(armours[0].label(), "ArcGroupOne name");
        // A group with a recipe also gets its record: it makes the group's armour at the forge.
        // A recipe is made at the forge, whose keyword is Skyrim.esm's: the fixture gets a plugin of that name, as every install has.
        std::fs::copy(data.join("Fixture.esp"), data.join("Skyrim.esm")).unwrap();
        let catalog = armour_catalog(&paths).unwrap();
        let mut with_recipe = group(0x800, "ArcGroupOne", &armour.defined_in);
        with_recipe.recipe = Some(crate::groups::Recipe {
            object_id: 0x801,
            ingredients: vec![crate::groups::Ingredient { plugin: armour.defined_in.clone(), id: armour.key.id, name: "An item".into(), count: 3, from: None }],
        });
        let p = plan(&dir, &resolver, None, &catalog, &[with_recipe]);
        assert_eq!(p.groups, 1, "{:?}", p.warnings);
        write(&data, &paths.plugins_txt, &dir, &p).unwrap();
        let file = PluginFile::open(data.join(&one)).unwrap();
        let cobj = file.records(b"COBJ").unwrap().records;
        assert_eq!((cobj.len(), cobj[0].editor_id().as_deref()), (1, Some("ArcGroupOneRecipe")));
        // Another package is another plugin, with IDs of its own; a package with no group left is taken away on the next write.
        let mut other = group(0x800, "ArcGroupTwo", &armour.defined_in);
        other.package = "Two".into();
        let p = plan(&dir, &resolver, None, &catalog, &[group(0x800, "ArcGroupOne", &armour.defined_in), other.clone()]);
        assert_eq!(p.group_files.iter().map(|f| f.file.as_str()).collect::<Vec<_>>(), ["Arcanaeum Group One.esp", "Arcanaeum Group Two.esp"]);
        write(&data, &paths.plugins_txt, &dir, &p).unwrap();
        let two = PluginFile::open(data.join("Arcanaeum Group Two.esp")).unwrap();
        assert_eq!(two.records(b"ARMO").unwrap().records[0].form_id & 0x00FF_FFFF, 0x800, "each package starts at 0x800");
        assert_eq!(applied_group_plugins(&dir), ["Arcanaeum Group One.esp", "Arcanaeum Group Two.esp"]);
        let p = plan(&dir, &resolver, None, &catalog, &[group(0x800, "ArcGroupOne", &armour.defined_in)]);
        write(&data, &paths.plugins_txt, &dir, &p).unwrap();
        assert!(!data.join("Arcanaeum Group Two.esp").exists() && !std::fs::read_to_string(&paths.plugins_txt).unwrap().contains("*Arcanaeum Group Two.esp"), "the package with no group left is gone and not switched on");
        // A group that cannot be made is left out with a warning, and the other is still written.
        let p = plan(&dir, &resolver, None, &catalog, &[group(0x800, "ArcGroupOne", &armour.defined_in), group(0x801, "ArcGroupGone", "Gone.esp")]);
        assert_eq!(p.groups, 1);
        assert!(p.warnings.iter().any(|w| w.contains("ArcGroupGone name") && w.contains("left out")), "{:?}", p.warnings);
        // Nothing to put in, with no edits either, is an error and changes nothing.
        let none = plan(&dir, &resolver, None, &catalog, &[]);
        assert!(write(&data, &paths.plugins_txt, &dir, &none).is_err());
        assert!(data.join(&one).is_file());
        // Removing the mod takes the packages' plugins away too.
        restore(&data, &paths.plugins_txt, &dir).unwrap();
        assert!(!data.join(&one).exists());
        assert!(!std::fs::read_to_string(&paths.plugins_txt).unwrap().contains("*Arcanaeum Group"));
    }


    /// With a real install: `DATA=<Data dir> PLUGINS=<Plugins.txt>`. Cuts triangles from real armour models (some loose, some in the
    /// game's archives) the way a saved edit does, and checks with the reader that exactly those are gone. Nothing is written.
    #[test]
    #[ignore = "needs a real install: DATA, PLUGINS"]
    fn real_models_lose_the_triangles_a_saved_edit_cut() {
        let var = |k: &str| std::env::var(k).unwrap_or_else(|_| panic!("{k} must be set"));
        let data = PathBuf::from(var("DATA"));
        let game = data.parent().unwrap().to_path_buf();
        let paths = skyplug_core::GamePaths {
            data_dir: data,
            plugins_txt: PathBuf::from(var("PLUGINS")),
            ccc_path: game.join("Skyrim.ccc"),
            saves_dir: game.join("Saves"),
            edition: skyplug_core::Edition::Steam,
            prefix: None,
        };
        let resolver = AssetResolver::for_game(&paths).unwrap();
        for model in ["meshes/northgirl/boots_1.nif", "meshes/armor/iron/f/cuirass_1.nif", "meshes/armor/ebony/f/boots_1.nif", "meshes/clothes/monkcloth/f/monkrobes_1.nif"] {
            let Some(bytes) = resolver.read_asset(model).unwrap() else {
                println!("{model}: not in this install");
                continue;
            };
            let before = nif::parse(&bytes).unwrap();
            let mesh = before.meshes.iter().find(|m| m.triangles.len() > 4 && before.meshes.iter().filter(|o| o.name == m.name).count() == 1).expect("a shape");
            let edit = ShapeEdit { shape: mesh.name.clone(), removed: vec![0, 3, mesh.triangles.len() - 1], triangles: Some(mesh.triangles.len()), ..ShapeEdit::default() };
            let planned = plan_file(&resolver, None, model, model, std::slice::from_ref(&edit)).unwrap().expect("planned");
            assert_eq!(planned.cut, 3);
            let after = nif::parse(&planned.bytes).unwrap();
            let got = after.meshes.iter().find(|m| m.name == mesh.name).unwrap();
            let want: Vec<_> = mesh.triangles.iter().enumerate().filter(|(i, _)| ![0, 3, mesh.triangles.len() - 1].contains(i)).map(|(_, t)| *t).collect();
            assert_eq!(got.triangles, want, "{model}");
            assert_eq!(got.positions, mesh.positions);
            println!("{model}: '{}' went from {} to {} triangles", mesh.name, mesh.triangles.len(), got.triangles.len());
            // An edit made on a mesh with a different number of triangles is refused.
            let wrong = ShapeEdit { triangles: Some(7), ..edit };
            assert!(plan_file(&resolver, None, model, model, &[wrong]).is_err());
        }
    }

    /// With a real install (`DATA`, `PLUGINS`): the Druid Branches circlet with every shape but the strap cut away entirely becomes a merged model
    /// of the strap alone.
    #[test]
    #[ignore = "needs a real install: DATA, PLUGINS"]
    fn the_druid_circlet_keeps_its_strap_when_the_branches_and_leaves_are_cut_away() {
        let var = |k: &str| std::env::var(k).unwrap_or_else(|_| panic!("{k} must be set"));
        let data = PathBuf::from(var("DATA"));
        let game = data.parent().unwrap().to_path_buf();
        let paths = skyplug_core::GamePaths { data_dir: data, plugins_txt: PathBuf::from(var("PLUGINS")), ccc_path: game.join("Skyrim.ccc"), saves_dir: game.join("Saves"), edition: skyplug_core::Edition::Steam, prefix: None };
        let resolver = AssetResolver::for_game(&paths).unwrap();
        let model = "meshes/dx/druid/dx_druid_horns.nif";
        let bytes = resolver.read_asset(model).unwrap().unwrap();
        let parsed = nif::parse(&bytes).unwrap();
        let shapes: Vec<ShapeEdit> = parsed
            .meshes
            .iter()
            .filter(|m| m.name != "Strap")
            .map(|m| ShapeEdit { shape: m.name.clone(), removed: (0..m.triangles.len()).collect(), triangles: Some(m.triangles.len()), ..ShapeEdit::default() })
            .collect();
        let planned = plan_file(&resolver, None, model, model, &shapes).unwrap().expect("planned");
        let merged = nif::merge(&[planned.bytes.as_slice()], Some(1 << 12)).unwrap();
        let names: Vec<&str> = merged.shapes.iter().map(|s| s.name.as_str()).collect();
        println!("shapes left after the merge: {names:?}");
        assert_eq!(names, ["Strap"]);
        let back = nif::parse(&merged.bytes).unwrap();
        assert_eq!(back.meshes.len(), 1);
        assert_eq!(back.meshes[0].triangles.len(), parsed.meshes.iter().find(|m| m.name == "Strap").unwrap().triangles.len());
    }

    /// With a real install: `DATA=<Data dir> PLUGINS=<Plugins.txt> GROUPS=<groups.json> OUT=<folder>`. Plans the saved groups with the one named
    /// `GROUP` made one merged model, writes what Put in game would write to `OUT` (nothing in the game is touched) and checks the result.
    #[test]
    #[ignore = "needs a real install: DATA, PLUGINS, GROUPS, GROUP, OUT"]
    fn a_real_group_is_merged_into_one_model_and_staged() {
        use skyplug_core::records::PluginFile;
        let var = |k: &str| std::env::var(k).unwrap_or_else(|_| panic!("{k} must be set"));
        let data = PathBuf::from(var("DATA"));
        let game = data.parent().unwrap().to_path_buf();
        let paths = skyplug_core::GamePaths {
            data_dir: data.clone(),
            plugins_txt: PathBuf::from(var("PLUGINS")),
            ccc_path: game.join("Skyrim.ccc"),
            saves_dir: game.join("Saves"),
            edition: skyplug_core::Edition::Steam,
            prefix: None,
        };
        let json: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(var("GROUPS")).unwrap()).unwrap();
        let mut groups: Vec<crate::groups::Group> = serde_json::from_value(json["groups"].clone()).unwrap();
        for g in &mut groups {
            if g.package.is_empty() {
                g.package = g.name.clone();
            }
        }
        let name = var("GROUP");
        groups.retain(|g| g.name == name);
        assert_eq!(groups.len(), 1, "no group named {name}");
        groups[0].merged = true;
        let resolver = AssetResolver::for_game(&paths).unwrap();
        let catalog = armour_catalog(&paths).unwrap();
        let started = std::time::Instant::now();
        let p = plan(&crate::edits::dir(&data), &resolver, None, &catalog, &groups);
        println!("planned in {:?}; groups {}; warnings {:?}", started.elapsed(), p.groups, p.warnings);
        assert_eq!(p.groups, 1, "{:?}", p.warnings);
        let out = PathBuf::from(var("OUT"));
        let _ = std::fs::remove_dir_all(&out);
        let written = stage(&out, &p).unwrap();
        println!("staged {} package plugin(s), {} merged model file(s)", written.group_plugins.len(), written.meshes);
        // The plugin has one addon for the group, whose model is a merged file that is in what was staged and that the reader can open.
        let plugin = PluginFile::open(out.join(crate::groups::plugin_name(&groups[0].package))).unwrap();
        let addons = plugin.records(b"ARMA").unwrap().records;
        assert_eq!(addons.len(), 1, "one addon for the whole group");
        let model = addons[0].subrecords().find(|s| s.is(b"MOD3")).map(|s| s.string()).unwrap();
        println!("the addon's model: {model}; slots {:#x}", addons[0].subrecords().find(|s| s.is(b"BOD2")).and_then(|s| s.u32()).unwrap());
        let file = out.join("meshes").join(model.replace('\\', "/").to_lowercase());
        let merged = nif::parse(&std::fs::read(&file).unwrap_or_else(|e| panic!("{}: {e}", file.display()))).unwrap();
        println!("the merged model has {} shapes; warnings {:?}", merged.meshes.len(), merged.warnings);
        assert!(merged.warnings.is_empty());
        // Every partition of the model is in a slot the addon takes: nothing else worn in another slot can hide a part of it.
        let addon_slots = addons[0].subrecords().find(|s| s.is(b"BOD2")).and_then(|s| s.u32()).unwrap();
        let parts: std::collections::BTreeSet<u16> = merged.meshes.iter().flat_map(|m| m.body_parts.clone()).collect();
        println!("partition slots {parts:?}");
        assert!(parts.iter().all(|&p| !(30..=61).contains(&p) || addon_slots >> (p - 30) & 1 == 1), "partitions outside the addon's slots: {parts:?}");
        let armo = &plugin.records(b"ARMO").unwrap().records[0];
        assert_eq!(armo.subrecords().filter(|s| s.is(b"MODL")).count(), 1, "the armour lists one addon");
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
        let p = plan(&dir, &resolver, None, &catalog, &[]);
        assert!(p.files.is_empty() && p.addons == 0, "{p:?}");
        assert!(p.warnings.iter().any(|w| w.contains("no armour addon uses")), "{:?}", p.warnings);
        assert!(write(&paths.data_dir, &paths.plugins_txt, &dir, &p).is_err());
    }

    #[test]
    fn cuts_belong_to_a_groups_piece_and_are_left_out_of_every_other_use_of_the_model() {
        let paths = fixture_install("gameapply_cuts");
        let dir = crate::edits::dir(&paths.data_dir);
        let model = "meshes/fixture/quad.nif";
        let nif = nif::parse(&std::fs::read(paths.data_dir.join(model)).unwrap()).unwrap();
        let (shape, tris) = (nif.meshes[0].name.clone(), nif.meshes[0].triangles.len());
        assert!(tris >= 2, "the fixture quad has {tris} triangles");
        crate::edits::write_cuts(&dir, "ArcGroupOne", &[model.to_string()], vec![serde_json::json!({ "model": model, "shape": shape, "triangles": tris, "removed": [0] })]).unwrap();
        let resolver = AssetResolver::for_game(&paths).unwrap();
        // Nothing of it is in the moved points, so the plan for existing armours has nothing to write, not even a warning.
        assert!(saved_edits(&dir).is_empty());
        let catalog = ArmourCatalog::open(&paths.data_dir, &[]);
        let p = plan(&dir, &resolver, None, &catalog, &[]);
        assert!(p.files.is_empty() && p.warnings.is_empty(), "{p:?}");
        // Another group has no cuts of that model; this one's are put in the edits its merge uses.
        assert!(saved_cuts(&dir, "ArcGroupTwo").is_empty());
        let edits = with_cuts(&saved_edits(&dir), saved_cuts(&dir, "ArcGroupOne"));
        assert_eq!(edits[0].1[0].removed, [0]);
        let cut = plan_file(&resolver, None, model, model, &edits[0].1).unwrap().expect("planned");
        assert_eq!(cut.cut, 1);
        assert_eq!(nif::parse(&cut.bytes).unwrap().meshes[0].triangles.len(), tris - 1);
        // Moved points and cuts of one shape are in one entry.
        let moved = vec![("meshes/fixture/quad.nif".to_string(), vec![ShapeEdit { shape: shape.clone(), offsets: vec![(0, [0.0, 0.0, 1.0])], ..ShapeEdit::default() }])];
        let both = with_cuts(&moved, saved_cuts(&dir, "ArcGroupOne"));
        assert_eq!(both.len(), 1);
        assert_eq!((both[0].1.len(), both[0].1[0].offsets.len(), both[0].1[0].removed.len()), (1, 1, 1));
        // Writing the cuts of other models keeps what is there; none left removes the file.
        crate::edits::write_cuts(&dir, "ArcGroupOne", &["meshes/other.nif".to_string()], vec![]).unwrap();
        assert_eq!(crate::edits::read_cuts(&dir, "ArcGroupOne").len(), 1);
        crate::edits::write_cuts(&dir, "ArcGroupOne", &[model.to_string()], vec![]).unwrap();
        assert!(!crate::edits::cuts_file(&dir, "ArcGroupOne").exists());
    }
}
