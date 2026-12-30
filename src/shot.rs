//! `arcanaeum shot`: draw models, or what a character wears, on the GPU without a window and write a PNG.
//!
//! For looking at a mod while it is being built: the pictures are the model preview's (ADR-0009, ADR-0015),
//! one per camera angle side by side. It reads only: nothing in the install is written. Run without a
//! display (it needs a GPU adapter, a software Vulkan will do).
//!
//! ```text
//! arcanaeum shot --out shot.png [--install GOG] [--outfit | --character NAME | --save FILE]
//!                [--model meshes/a.nif]... [--replace OLD=NEW]... [--overlay DIR]...
//!                [--male | --female] [--no-body] [--clearance 0.15] [--views 0,45,90,180] [--size 520] [--zoom 1] [--elevation 6]
//! ```
//!
//! `--overlay` puts a folder laid out like `Data` in front of the install, so files that aren't installed yet
//! (a build's staging folder) are found first and everything else still comes from the install. `--replace`
//! swaps a model of the outfit for another, so a changed piece is seen among the clothes it will be worn with.

use std::path::PathBuf;

use skyplug_core::armour::BodySex;
use skyplug_core::saves;

use crate::character::Who;
use crate::config::Config;
use crate::game;
use crate::preview::{render_shot, ShotOptions};

const USAGE: &str = "usage: arcanaeum shot --out FILE.png [options]

  --out FILE            where to write the picture (required)
  --install NAME        which install of the config to read (default: the tab shown)
  --outfit              draw what the newest save's character wears (the armour, on the character)
  --character NAME      draw what that character wears in their newest save
  --npc NAME            draw a character of the game or a mod, by editor ID or exact name (ADR-0060)
  --save FILE           draw what the character wears in that save (a path, or part of a save's file name)
  --place NAME          draw a place on the map, or a spot saved in the Places tab with what is put down there (ADR-0067); --no-plants
                        leaves the trees out, --trunks shows only the foot of them, --zoom 1 is some 170 metres across
  --model PATH          also draw this model, as a game path (meshes/...); repeatable
  --replace OLD=NEW     draw the model OLD of the outfit from NEW instead; repeatable
  --overlay DIR         look in DIR (laid out like Data) before the install's files; repeatable
  --male | --female     the body (default: the save's, else female)
  --no-body             leave out the body under the clothes
  --no-head             leave out the character's head
  --no-paint            leave out what is painted on the character's skin
  --face                frame the character's face
  --edits FILE          apply brush edits saved by the preview (Save edits) before drawing; repeatable
  --clearance MARGIN    tint clothes red where inside the body, orange where nearer than MARGIN game units (try 0.15)
  --views 0,45,90,180   camera angles in degrees, one picture each
  --size 520            pixels a side of each picture
  --zoom 1              camera zoom
  --elevation 6         camera height in degrees
";

fn fail(message: &str) -> i32 {
    eprintln!("arcanaeum shot: {message}");
    2
}

/// Runs the command with the words after `shot`; the process exit code.
pub fn run(args: &[String]) -> i32 {
    let mut out: Option<PathBuf> = None;
    let mut install_name: Option<String> = None;
    let (mut outfit, mut character, mut save_query): (bool, Option<String>, Option<String>) = (false, None, None);
    let mut npc: Option<String> = None;
    let (mut place, mut plants, mut trunks): (Option<String>, bool, bool) = (None, true, false);
    let mut models: Vec<String> = Vec::new();
    let mut replace: Vec<(String, String)> = Vec::new();
    let mut overlays: Vec<PathBuf> = Vec::new();
    let mut sex: Option<BodySex> = None;
    let mut body = true;
    let (mut head, mut paint, mut face) = (true, true, false);
    let mut clearance = 0.0f32;
    let mut edits: Vec<PathBuf> = Vec::new();
    let (mut views, mut size, mut zoom, mut elevation) = (vec![0.0, 45.0, 90.0, 180.0], 520u32, 1.0f32, 6.0f32);
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        let mut value = |name: &str| it.next().cloned().ok_or_else(|| format!("{name} needs a value"));
        let result: Result<(), String> = (|| {
            match arg.as_str() {
                "-h" | "--help" => return Err(String::new()),
                "--out" => out = Some(PathBuf::from(value("--out")?)),
                "--install" => install_name = Some(value("--install")?),
                "--outfit" => outfit = true,
                "--character" => character = Some(value("--character")?),
                "--npc" => npc = Some(value("--npc")?),
                "--place" => place = Some(value("--place")?),
                "--no-plants" => plants = false,
                "--trunks" => trunks = true,
                "--save" => save_query = Some(value("--save")?),
                "--model" => models.push(value("--model")?),
                "--replace" => {
                    let v = value("--replace")?;
                    let (old, new) = v.split_once('=').ok_or("--replace takes OLD=NEW")?;
                    replace.push((old.to_string(), new.to_string()));
                }
                "--overlay" => overlays.push(PathBuf::from(value("--overlay")?)),
                "--male" => sex = Some(BodySex::Male),
                "--female" => sex = Some(BodySex::Female),
                "--no-body" => body = false,
                "--no-head" => head = false,
                "--no-paint" => paint = false,
                "--face" => face = true,
                "--edits" => edits.push(PathBuf::from(value("--edits")?)),
                "--clearance" => clearance = value("--clearance")?.parse().map_err(|_| "--clearance takes a number (the margin in game units, e.g. 0.15)")?,
                "--views" => {
                    views = value("--views")?.split(',').map(|v| v.trim().parse().map_err(|_| format!("--views: {v:?} is not a number"))).collect::<Result<_, _>>()?;
                }
                "--size" => size = value("--size")?.parse().map_err(|_| "--size takes a number")?,
                "--zoom" => zoom = value("--zoom")?.parse().map_err(|_| "--zoom takes a number")?,
                "--elevation" => elevation = value("--elevation")?.parse().map_err(|_| "--elevation takes a number")?,
                other => return Err(format!("unknown option {other}")),
            }
            Ok(())
        })();
        if let Err(e) = result {
            if e.is_empty() {
                print!("{USAGE}");
                return 0;
            }
            return fail(&format!("{e}\n\n{USAGE}"));
        }
    }
    let Some(out) = out else { return fail(&format!("--out is required\n\n{USAGE}")) };
    if views.is_empty() || size == 0 {
        return fail("--views and --size can't be empty");
    }

    let config = Config::load();
    let install = match &install_name {
        Some(name) => match config.installs.iter().find(|i| i.name.eq_ignore_ascii_case(name)) {
            Some(i) => i,
            None => {
                let names: Vec<&str> = config.installs.iter().map(|i| i.name.as_str()).collect();
                return fail(&format!("no install called {name:?}; the config has {}", names.join(", ")));
            }
        },
        None => config.install(),
    };
    let game = match game::find(install.game_folder.as_deref(), install.wine_prefix.as_deref()) {
        Ok(g) => g,
        Err(e) => return fail(&e),
    };
    let paths = game::paths(&game);

    if let Some(place) = &place {
        let ask = crate::places::PlaceShot { place, views: &views, size, zoom, elevation, plants, trunks, out: &out };
        return match crate::places::shot(&paths, &ask) {
            Ok(notes) => {
                notes.iter().for_each(|n| eprintln!("note: {n}"));
                println!("wrote {} ({} views of {size} px)", out.display(), views.len());
                0
            }
            Err(e) => fail(&e),
        };
    }

    // Which save, if any: a file, the newest of a character, or the newest of all.
    let mut save: Option<PathBuf> = None;
    let mut save_sex = None;
    if outfit || character.is_some() || save_query.is_some() {
        let dir = install.save_folder(Some(&paths));
        if let Some(q) = save_query.as_deref().filter(|q| std::path::Path::new(q).is_file()) {
            let header = match saves::read_header_from_file(std::path::Path::new(q)) {
                Ok(h) => h,
                Err(e) => return fail(&format!("{q}: {e:#}")),
            };
            save = Some(PathBuf::from(q));
            save_sex = Some(BodySex::from(header.player_sex));
            head &= !crate::app::is_beast(&header);
        } else {
            let list = match saves::list_saves(&dir) {
                Ok(l) => l,
                Err(e) => return fail(&format!("{e:#}")),
            };
            let entry = if let Some(q) = &save_query {
                saves::resolve_save(q, &list.entries).map_err(|e| format!("{e:#}"))
            } else if let Some(name) = &character {
                saves::resolve_character(name, &list.entries).map_err(|e| format!("{e:#}")).and_then(|exact| {
                    list.entries.iter().find(|e| e.header.player_name == exact).ok_or_else(|| format!("no save of {exact}"))
                })
            } else {
                list.entries.first().ok_or_else(|| format!("no saves in {}", dir.display()))
            };
            match entry {
                Ok(e) => {
                    save = Some(e.path.clone());
                    save_sex = Some(BodySex::from(e.header.player_sex));
                    head &= !crate::app::is_beast(&e.header); // drawn on the human body, which their head doesn't fit
                }
                Err(e) => return fail(&e),
            }
        }
    }
    let mut who = save.map(Who::Save);
    if let Some(want) = &npc {
        let all = match skyplug_core::npc::NpcCatalog::for_game(&paths).and_then(|c| Ok(c.all(Some(&skyplug_core::assets::AssetResolver::for_game(&paths)?)))) {
            Ok(all) => all,
            Err(e) => return fail(&format!("{e:#}")),
        };
        let found = all.iter().find(|n| n.editor_id.eq_ignore_ascii_case(want)).or_else(|| all.iter().rev().find(|n| n.name.as_ref().is_some_and(|t| t.eq_ignore_ascii_case(want))));
        match found {
            Some(n) => who = Some(Who::Npc(n.key.clone())),
            None => return fail(&format!("no character called {want:?} in the load order")),
        }
    }
    let options = ShotOptions {
        paths,
        who,
        models,
        replace,
        overlays,
        body,
        head,
        paint,
        face,
        clearance,
        edits,
        sex: sex.or(save_sex).unwrap_or(BodySex::Female),
        views,
        size,
        zoom,
        elevation,
        out: out.clone(),
    };
    match render_shot(&options) {
        Ok(notes) => {
            for n in notes {
                eprintln!("note: {n}");
            }
            println!("wrote {} ({} views of {} px)", out.display(), options.views.len(), options.size);
            0
        }
        Err(e) => {
            eprintln!("arcanaeum shot: {e}");
            1
        }
    }
}
