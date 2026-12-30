# Arcanaeum

![Arcanaeum's icon](docs/icon.png)

Arcanaeum is a Skyrim mod tool for Linux and Windows. It tells you which mods your saves need, lets you switch plugins on and off, and shows you what your armours and outfits look like, without launching the game.

![Divan's newest save: the plugins it was made with, beside the screenshot the game took](docs/screenshot-save.png)

**Saves.** Pick a character and one of their saves. You'll see every plugin that save was made with, and whether each one is on, switched off or missing, with a download link when it can find one. **Enable Disabled Plugins** turns on everything the save needs that you already have.

**Load Order.** See all your plugins in order and switch them on or off. Nothing changes until you hit **Apply** (Ctrl+S). Your old `Plugins.txt` is kept as `Plugins.txt.bak`, and Edit > Revert Changes undoes everything you haven't applied. It won't apply while Skyrim is running, and it asks before you quit with changes you haven't applied.

![The load order, with each plugin switched on or off](docs/screenshot-load-order.png)

**Model Preview.** Look at a model with the textures the game would use, without starting the game. Handy for checking a new mod or a texture you've edited. Next to the picture is a list of every texture and where it came from. It's a quick check, not the game's own renderer.

![Divan's outfit drawn from the save, with the textures the game would use listed beside it](docs/screenshot-outfit.png)

**Preview Character** (on a save's page) shows that character in what they are wearing, on a male or female body to match, with their own face, hair, eyes, skin tone and hair colour, and what is painted on their skin: makeup, warpaint, and RaceMenu's body paint. On the **Character** tab beside the picture, untick **Head** to leave the head out, **Paint** to see the bare skin or **Clothes** to see the paint under what they wear, or press **Face** to look at the face up close. RaceMenu's sculpting isn't drawn yet, and Argonians and Khajiit are drawn without their head. Picking armours yourself, you can switch between **Female** and **Male** at the top; with an outfit from a save it starts on the character's body, and you can switch it. **Clear**, on the Items tab, empties the list to start again by hand.

The panel on the left has three tabs. **Armour** lets you pick armours from any plugin in your load order: choose a plugin, then click its armours to put them on and take them off. **Weapons** does the same for weapons, with their type and damage. **NPCs** lists every character of the game and your mods: click one to see them as the load order has them, with their level, health, skills, spells and perks on the **Stats** tab on the right. **Browse**, at the top, hides the panel and brings it back.

For a character from the NPCs tab, the **Character** tab has what RaceMenu has, except sculpting: skin tone and complexion, weight, height and the sizes of body parts, hair and hair colour, every face slider, make-up, warpaint, tattoos and body paint. They are grouped by part of the body, and the search box finds one by name. **Save Adjustments** keeps the look in Arcanaeum; it doesn't change the game.

The **Dialogue** tab shows what that character can say as a tree, in the picture's place: what you can say, their answers, and what each leads to. Their hellos, goodbyes and other lines without a question are below it. Drag to move, scroll to zoom, and click a box for its conditions, quest and plugin. **Refresh** reads the dialogue again after you change a mod, and stays where you are. The play button on a line plays its recording in their voice (the game's recordings need [ffmpeg](https://ffmpeg.org) installed). It starts with the lines written for that character; tick the others to see what their voice, faction or anyone at all can say. Under the details is a list of everything recorded in the character's voice, whoever says it: filter it by words, and click a line to hear it.

**Places** shows a piece of Skyrim as your load order has it, to work out where a mod should put things. Pick a place, then drag to look around and scroll to zoom. Click a thing to choose it and drag it to move it; **To Floor** stands it on the ground. The **Add** tab has shelves of things and ready-made arrangements, and its search finds everything in your load order: click one, then click where it goes. **Save These** keeps it all in Arcanaeum, as files a mod can be built from; it doesn't change the game.

**Body Paint**, on the Character tab, changes RaceMenu's paint on the character's body, hands, feet and face. **Add** a layer and pick from the designs of the paint packs you have installed, then set its colour and strength; the picture follows. **Save as New Save** writes a copy of the save with the paint on it, numbered after your last one, and leaves the save you opened alone. It needs RaceMenu, and a save made while it was running.

**Hair…**, there too, is for hair packs that put hundreds of styles in character creation's one long list. It shows every hair in your load order as a picture, plugin by plugin. Click the ones you want to keep (a tick marks them), filter by name, sex, or hairstyles and beards, then **Apply**. That writes a small patch plugin, `Arcanaeum Hair Picks.esp`, that hides the rest from character creation and switches it on. Nothing is deleted: tick a hair again and apply to bring it back, or tick everything and the patch goes away. It won't apply while Skyrim is running. Double-click a hair to see it larger in a window of its own: drag to turn it, or use the view buttons, and tick it there too.

![Hair, as pictures to click: the ones with a tick are offered in character creation](docs/screenshot-hair.png)

![Picking armours from a plugin's records](docs/screenshot-picker.png)

Every plugin list has filters at the top of its columns, and **Copy Report** copies the list.

It works with Skyrim Special Edition from Steam or GOG, on Linux (Proton or Wine) and Windows. Set up each copy in File > Settings: where the game is and, on Linux, its Wine prefix. **Fill In From Steam** does it for you, and so does the first run.

On Linux, a **Launch command** (found for you if it's a `skyrim-gog` beside the game folder or on `PATH`, else set in Settings; a script taking `--vanilla` and `--launcher`; see [ADR-0013](docs/adr/0013-start-the-game-through-the-installs-launch-command.md)) and the **Play** menu starts the game with SKSE, without it, or through Bethesda's launcher. **Show FPS counter** starts it with `DXVK_HUD=fps`, and **Game flags** takes any other `KEY=VALUE` environment.

Each copy of the game gets its own tab at the top; `+` adds one. You can't leave a tab while it has changes you haven't applied.

Under the hood it uses [skyplug-core](https://crates.io/crates/skyplug-core), the library behind [skyplug](https://github.com/divanvisagie/skyplug). It's a [Patina](https://sectorflabs.com/patina/) app, so it follows your light/dark setting and has skins.

### Future Plans

- Automatic download and application of mods
- Automatic fixing of common problems like resolution management for ultrawide monitors

## Shortcuts

| Keys | Action |
| --- | --- |
| Ctrl+S | Apply your changes |
| Ctrl+O | Open a save folder |
| Ctrl+, | Settings for this tab |
| Ctrl+PageUp, Ctrl+PageDown | Previous or next tab |
| Ctrl+Shift+T | Add a tab for another copy of the game |
| Ctrl+R, F5 | Reload everything |
| Ctrl+Shift+C | Copy the report |
| Ctrl+Q | Quit |

## Skins

Skins come from Patina's built-ins and `~/.config/arcanaeum/skins/`. A skin can also set the plugin status colours; any you leave out use the skin's own colours:

```toml
[app.arcanaeum]
installed = "#4caf50"  # active
disabled = "#e0a030"
available = "#4a90d9"  # not installed, with a download link
missing = "#d04040"    # not found
included = "#808080"   # base game and Creation Club
```

## Install

On Linux, `make install` installs Arcanaeum just for you, under `~/.local` (no sudo; use `PREFIX=…` to put it elsewhere). `make uninstall` removes it.

## Build

Run `make` to list the targets:

- `make run`: run the app.
- `make test`: run the tests.
- `make check`: tests and clippy.
- `make screenshot`: retake the screenshots in `docs/` (options are at the top of `scripts/screenshots.sh`).
- `make windows-test`: run the tests as Windows programs under Wine ([how](docs/windows-testing.md)).
- `make icons`: redraw the window icon from `packaging/linux/arcanaeum.svg`.
- `make build`: a release binary.

Settings live in `~/.config/arcanaeum/config.toml`. Design decisions are in [`docs/adr/`](docs/adr/README.md).

## Licence

BSD 3-Clause, see [LICENSE](LICENSE). Versions before October 2026 were released under MIT.

## Resources

## Info about the file format

https://en.uesp.net/wiki/Skyrim_Mod:Save_File_Format https://en.uesp.net/wiki/Skyrim_Mod:File_Format_Conventions

### Info about matching plugins

https://www.nexusmods.com/news/13921

## Origin of the name

https://en.uesp.net/wiki/Skyrim:The_Arcanaeum
