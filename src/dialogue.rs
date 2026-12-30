//! The Dialogue tab: what a plugin's character has to say, as a tree on a canvas (ADR-0065). Reads only.
//!
//! The canvas is painted here after Gainwire's node editor (its ADR-0004): boxes with a header, ports on it, bezier wires and a grid of
//! dots, in the active visuals' colours. Nothing in it can be moved or wired: a tree lays itself out. skyplug-core's `dialogue` says what
//! there is and whose it is.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};

use eframe::egui::{self, Color32, FontId, Pos2, Rect, Sense, Stroke, Vec2, pos2, vec2};
use skyplug_core::GamePaths;
use skyplug_core::armour::FormKey;
use skyplug_core::assets::AssetResolver;
use skyplug_core::conditions::Said;
use skyplug_core::dialogue::{DialogueCatalog, Fit, Line, Mark, NpcDialogue, Recorded, Start, Topic};
use skyplug_core::voice::Voices;

use crate::voice::{Playing, VoicePlayer};
use crate::voicelist::VoiceList;

const WIDTH: f32 = 290.0;
const HEADER: f32 = 24.0;
const ROW: f32 = 16.0;
const TEXT: f32 = 12.5;
const SMALL: f32 = 10.5;
const PAD: f32 = 10.0;
/// Between a node and the next one to the right, and the one under it.
const ACROSS: f32 = 64.0;
const DOWN: f32 = 14.0;
const PORT: f32 = 4.0;
const TITLE: f32 = 58.0;
/// Rows of text in a node; the rest is in the details.
const MAX_ROWS: usize = 8;
/// Columns of the lines that lead nowhere.
const COLUMNS: usize = 4;
const ZOOM: std::ops::RangeInclusive<f32> = 0.01..=2.0;

const FITS: [Fit; 4] = [Fit::Named, Fit::Kind, Fit::Anyone, Fit::Role];

fn fit_name(fit: Fit) -> &'static str {
    match fit {
        Fit::Named => "named",
        Fit::Kind => "kind",
        Fit::Anyone => "anyone",
        Fit::Role => "role",
    }
}

fn mark_name(mark: Mark) -> &'static str {
    match mark {
        Mark::Relationship => "relationship",
        Mark::Following => "following",
        Mark::NotFollowing => "not following",
        Mark::Quest => "quest",
        Mark::Chance => "chance",
        Mark::PlayerSex => "your sex",
        Mark::Where => "time or place",
    }
}

// ------------------------------------------------------------------ layout

/// What a node stands for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum What {
    /// The player says a topic's prompt.
    Asks(usize),
    /// The character says a line.
    Says(usize),
    /// Goes on to a topic that is drawn elsewhere: the same one again, or one shared with another line.
    Jump(usize),
}

#[derive(Debug, Clone)]
struct Node {
    what: What,
    rect: Rect,
    rows: Vec<String>,
    /// The small print at the bottom.
    foot: String,
}

#[derive(Debug, Clone)]
struct Section {
    title: String,
    about: &'static str,
    at: Pos2,
}

#[derive(Debug, Clone, Default)]
struct Layout {
    nodes: Vec<Node>,
    wires: Vec<(usize, usize)>,
    sections: Vec<Section>,
    size: Vec2,
}

/// Lays the lines out that `shown` lets through. `wrap` breaks a text into the rows that fit a node.
struct Builder<'a> {
    d: &'a NpcDialogue,
    /// The recordings, a line each.
    sounds: &'a [Sound],
    shown: &'a dyn Fn(&Line) -> bool,
    wrap: &'a mut dyn FnMut(&str) -> Vec<String>,
    out: Layout,
    /// The topics that have their place.
    placed: HashSet<usize>,
    /// The line each of them is drawn after; the start of a tree has none.
    after: HashMap<usize, usize>,
}

impl Builder<'_> {
    fn lines(&self, topic: usize) -> Vec<usize> {
        self.d.topics[topic].lines.iter().copied().filter(|l| (self.shown)(&self.d.lines[*l])).collect()
    }

    fn node(&mut self, what: What, at: Pos2, text: &str, foot: String) -> usize {
        let mut rows = (self.wrap)(text);
        if rows.len() > MAX_ROWS {
            rows.truncate(MAX_ROWS);
            rows[MAX_ROWS - 1].push('…');
        }
        let height = HEADER + 8.0 + rows.len() as f32 * ROW + if foot.is_empty() { 0.0 } else { ROW } + 6.0;
        self.out.nodes.push(Node { what, rect: Rect::from_min_size(at, vec2(WIDTH, height)), rows, foot });
        self.out.nodes.len() - 1
    }

    /// A topic and all that follows, from `at` to the right and down: the node of the prompt and the lowest point reached.
    fn topic(&mut self, topic: usize, at: Pos2) -> (usize, f32) {
        let prompt = self.d.topics[topic].prompt.clone().unwrap_or_else(|| "(goes on by itself)".to_string());
        let node = self.node(What::Asks(topic), at, &prompt, String::new());
        let mut y = at.y;
        for line in self.lines(topic) {
            let (child, bottom) = self.line(line, pos2(at.x + WIDTH + ACROSS, y));
            self.out.wires.push((node, child));
            y = bottom + DOWN;
        }
        (node, self.out.nodes[node].rect.bottom().max(y - DOWN))
    }

    fn line(&mut self, line: usize, at: Pos2) -> (usize, f32) {
        let l = &self.d.lines[line];
        let mut foot: Vec<&str> = l.marks.iter().map(|m| mark_name(*m)).collect();
        for (is, word) in [(l.once, "once"), (l.goodbye, "ends the talk"), (l.conditions.iter().any(|c| !c.decoded), "not all decoded")] {
            if is {
                foot.push(word);
            }
        }
        if self.sounds[line].files.is_empty() {
            foot.push("no recording");
        }
        let text = if l.says.is_empty() { "(says nothing)".to_string() } else { l.says.join(" ") };
        let foot = foot.join(" · ");
        // A line can have a prompt of its own in place of the topic's.
        let text = l.prompt.as_ref().map_or(text.clone(), |p| format!("[You: {p}] {text}"));
        let node = self.node(What::Says(line), at, &text, foot);
        let mut y = at.y;
        for next in self.next(line) {
            let at = pos2(at.x + WIDTH + ACROSS, y);
            let (child, bottom) = if self.after.get(&next) == Some(&line) {
                self.topic(next, at)
            } else {
                let t = &self.d.topics[next];
                let text = t.prompt.clone().unwrap_or_else(|| t.editor_id.clone());
                let n = self.node(What::Jump(next), at, &text, String::new());
                (n, self.out.nodes[n].rect.bottom())
            };
            self.out.wires.push((node, child));
            y = bottom + DOWN;
        }
        (node, self.out.nodes[node].rect.bottom().max(y - DOWN))
    }

    /// The topics a line leads to that have something to show, each once.
    fn next(&self, line: usize) -> Vec<usize> {
        let l = &self.d.lines[line];
        let mut out: Vec<usize> = Vec::new();
        for t in l.links.iter().chain(&l.walk_away) {
            if !out.contains(t) && !self.lines(*t).is_empty() {
                out.push(*t);
            }
        }
        out
    }

    /// Where to start so that all of these topics are reached: those that none of the others leads to, and one of each ring that only
    /// leads to itself. They have their place from here on.
    fn heads(&mut self, topics: &[usize]) -> Vec<usize> {
        let led: HashSet<usize> = topics.iter().flat_map(|t| self.next_of(*t).into_iter().filter(move |n| n != t)).collect();
        let mut starts: Vec<usize> = topics.iter().copied().filter(|t| !led.contains(t)).collect();
        let mut reached: HashSet<usize> = starts.iter().copied().collect();
        let mut stack = starts.clone();
        for &t in topics {
            loop {
                while let Some(t) = stack.pop() {
                    stack.extend(self.next_of(t).into_iter().filter(|n| !self.placed.contains(n) && reached.insert(*n)));
                }
                if !reached.insert(t) {
                    break;
                }
                starts.push(t);
                stack.push(t);
            }
        }
        self.placed.extend(&starts);
        starts
    }

    /// The topics any line of a topic leads to.
    fn next_of(&self, topic: usize) -> Vec<usize> {
        self.lines(topic).into_iter().flat_map(|l| self.next(l)).collect()
    }

    /// Give every topic these lines lead to its place: after the line that gets there in the fewest steps, so a list of
    /// questions that many lines come back to isn't drawn at the end of the longest way to it.
    fn claim(&mut self, lines: Vec<usize>) {
        let mut queue = std::collections::VecDeque::from(lines);
        while let Some(line) = queue.pop_front() {
            for next in self.next(line) {
                if self.placed.insert(next) {
                    self.after.insert(next, line);
                    queue.extend(self.lines(next));
                }
            }
        }
    }

    fn section(&mut self, title: String, about: &'static str) -> f32 {
        let y = if self.out.sections.is_empty() { 0.0 } else { self.out.nodes.iter().fold(0f32, |y, n| y.max(n.rect.bottom())) + TITLE };
        self.out.sections.push(Section { title, about, at: pos2(0.0, y) });
        y + TITLE
    }

    /// Trees that start with something the player says.
    fn trees(&mut self, title: &str, about: &'static str, topics: &[usize]) {
        if topics.is_empty() {
            return;
        }
        self.claim(topics.iter().flat_map(|t| self.lines(*t)).collect());
        let mut y = self.section(title.to_string(), about);
        for &t in topics {
            y = self.topic(t, pos2(0.0, y)).1 + DOWN * 2.0;
        }
    }

    /// Lines nobody asks for: those that lead on first, as trees, then the rest side by side.
    fn unasked(&mut self, title: String, about: &'static str, lines: &[usize]) {
        if lines.is_empty() {
            return;
        }
        self.claim(lines.to_vec());
        let mut y = self.section(title, about);
        let (lead, rest): (Vec<usize>, Vec<usize>) = lines.iter().partition(|l| !self.next(**l).is_empty());
        for line in lead {
            y = self.line(line, pos2(0.0, y)).1 + DOWN;
        }
        let mut columns = [y; COLUMNS];
        for line in rest {
            let k = (0..COLUMNS).min_by(|a, b| columns[*a].total_cmp(&columns[*b])).unwrap_or(0);
            columns[k] = self.line(line, pos2(k as f32 * (WIDTH + DOWN), columns[k])).1 + DOWN;
        }
    }

    fn build(mut self) -> Layout {
        let d = self.d;
        let best = |b: &Self, t: usize| b.lines(t).iter().map(|l| d.lines[*l].fit).min();
        let of = |b: &Self, starts: &[Start]| {
            let mut out: Vec<usize> = (0..d.topics.len()).filter(|t| starts.contains(&d.topics[*t].start) && !b.lines(*t).is_empty()).collect();
            // What is written for them comes first; within that, in the order the game lists them.
            out.sort_by_key(|t| best(b, *t));
            out
        };
        let open = of(&self, &[Start::Opening, Start::Blocking]);
        let orders = of(&self, &[Start::Order]);
        let unprompted = of(&self, &[Start::Unprompted]);
        self.placed.extend(open.iter().chain(&orders).chain(&unprompted));
        self.trees("What you can say", "The options in the list when you talk to them", &open);
        self.trees("Orders", "What you can tell them to do while they follow you", &orders);
        // What they say by themselves, by kind; the kinds met most in talking first.
        let mut kinds: Vec<&str> = Vec::new();
        for t in &unprompted {
            let kind = d.topics[*t].kind.as_str();
            if !kinds.contains(&kind) {
                kinds.push(kind);
            }
        }
        let first = ["Hello", "Speaks first", "Goodbye", "Idle"];
        kinds.sort_by_key(|k| (first.iter().position(|f| f == k).unwrap_or(first.len()), *k));
        for kind in kinds {
            let lines: Vec<usize> = unprompted.iter().filter(|t| d.topics[**t].kind == kind).flat_map(|t| self.lines(*t)).collect();
            self.unasked(kind.to_string(), "They say it by themselves", &lines);
        }
        // Whatever is left has nothing here that leads to it.
        let left: Vec<usize> = of(&self, &[Start::Inside]).into_iter().filter(|t| !self.placed.contains(t)).collect();
        let (asked, silent): (Vec<usize>, Vec<usize>) = left.iter().partition(|t| d.topics[**t].prompt.is_some());
        let starts = self.heads(&asked);
        self.trees("Nothing here leads to these", "Answers to give whose question isn't among the lines shown, or that a script brings up", &starts);
        let silent: Vec<usize> = silent.into_iter().filter(|t| !self.placed.contains(t)).collect();
        let lines: Vec<usize> = self.heads(&silent).into_iter().flat_map(|t| self.lines(t)).collect();
        self.unasked("Said by a script".to_string(), "No prompt, and nothing here leads to them: a script has them say it", &lines);
        self.out.size = self.out.nodes.iter().fold(Vec2::ZERO, |s, n| s.max(n.rect.max.to_vec2()));
        self.out
    }
}

fn lay_out(d: &NpcDialogue, sounds: &[Sound], shown: &dyn Fn(&Line) -> bool, wrap: &mut dyn FnMut(&str) -> Vec<String>) -> Layout {
    Builder { d, sounds, shown, wrap, out: Layout::default(), placed: HashSet::new(), after: HashMap::new() }.build()
}

/// The node a topic starts at: its prompt, or its first line where a script or the character starts it.
fn place_of(layout: &Layout, d: &NpcDialogue, topic: usize) -> Option<usize> {
    let find = |is: &dyn Fn(What) -> bool| layout.nodes.iter().position(|n| is(n.what));
    find(&|w| w == What::Asks(topic)).or_else(|| find(&|w| matches!(w, What::Says(l) if d.lines[l].topic == topic)))
}

/// Break `text` into rows no wider than `width`, at spaces where there are any.
pub fn wrap(text: &str, width: f32, mut of: impl FnMut(char) -> f32) -> Vec<String> {
    let (mut rows, mut row, mut used) = (Vec::new(), String::new(), 0.0);
    let space = of(' ');
    for word in text.split_whitespace() {
        let mut wide: f32 = word.chars().map(&mut of).sum();
        if !row.is_empty() && used + space + wide > width {
            rows.push(std::mem::take(&mut row));
            used = 0.0;
        }
        if !row.is_empty() {
            row.push(' ');
            used += space;
        }
        if wide > width {
            // Longer than a row by itself.
            for c in word.chars() {
                let w = of(c);
                if used + w > width && !row.is_empty() {
                    rows.push(std::mem::take(&mut row));
                    used = 0.0;
                }
                row.push(c);
                used += w;
            }
            wide = 0.0;
        } else {
            row.push_str(word);
        }
        used += wide;
    }
    if !row.is_empty() || rows.is_empty() {
        rows.push(row);
    }
    rows
}

// ------------------------------------------------------------------ worker

struct Ask {
    key: FormKey,
    paths: Box<GamePaths>,
    /// Read the plugins again.
    fresh: bool,
}

/// The recordings of a line.
#[derive(Debug, Clone, Default)]
struct Sound {
    /// In the order they are said.
    files: Vec<String>,
    /// How many responses of the line have none.
    missing: usize,
    /// One has another name than its quest and topic give it.
    oddly_named: bool,
}

/// A character's dialogue with its recordings.
struct Spoken {
    d: NpcDialogue,
    /// By position in the dialogue's lines.
    sounds: Vec<Sound>,
    /// Everything in their voice, whoever says it.
    voice: Vec<Recorded>,
    resolver: Arc<AssetResolver>,
}

fn sounds(d: &NpcDialogue, voices: &Voices) -> Vec<Sound> {
    let of = |l: &Line| {
        let mut out = Sound::default();
        for s in &l.spoken {
            match voices.find(s) {
                Some(r) => {
                    out.oddly_named |= !r.named_right;
                    out.files.push(r.path);
                }
                None => out.missing += 1,
            }
        }
        out
    };
    d.lines.iter().map(of).collect()
}

type Answer = (FormKey, Result<Spoken, String>);

fn run(asks: Receiver<Ask>, answers: Sender<Answer>, ctx: egui::Context) {
    // The whole load order's, kept for the next character.
    let mut read: Option<(PathBuf, DialogueCatalog, Arc<AssetResolver>)> = None;
    while let Ok(mut ask) = asks.recv() {
        // Only the last asked for is waited for.
        for newer in asks.try_iter() {
            ask = Ask { fresh: ask.fresh || newer.fresh, ..newer };
        }
        let Ask { key, paths, fresh } = ask;
        let began = std::time::Instant::now();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            if fresh || read.as_ref().is_none_or(|(data, ..)| *data != paths.data_dir) {
                read = None;
                let resolver = paths.asset_resolver().map_err(|e| format!("{e:#}"))?;
                let catalog = DialogueCatalog::for_game(&paths, Some(&resolver)).map_err(|e| format!("{e:#}"))?;
                for p in catalog.problems() {
                    tracing::warn!("dialogue: {p}");
                }
                read = Some((paths.data_dir.clone(), catalog, Arc::new(resolver)));
            }
            let (_, catalog, resolver) = read.as_ref().ok_or("nothing was read")?;
            let d = catalog.of(&key).map_err(|e| format!("{e:#}"))?;
            let voices = d.voice.as_ref().map(|v| Voices::of(resolver, v)).unwrap_or_default();
            Ok(Spoken { sounds: sounds(&d, &voices), voice: catalog.recorded(&voices), d, resolver: resolver.clone() })
        }));
        let result = result.unwrap_or_else(|_| {
            read = None;
            Err("reading the dialogue crashed".into())
        });
        tracing::info!("dialogue of {:06X} of {} read in {:?}", key.id, key.plugin, began.elapsed());
        if answers.send((key, result)).is_err() {
            return;
        }
        ctx.request_repaint();
    }
}

// -------------------------------------------------------------------- view

pub struct DialogueView {
    asks: Sender<Ask>,
    answers: Receiver<Answer>,
    /// Whose dialogue is wanted, and what came of it.
    key: Option<FormKey>,
    read: Option<Result<Arc<Spoken>, String>>,
    player: VoicePlayer,
    /// The list of all that is recorded in the voice.
    voice: VoiceList,
    fresh: bool,
    /// The plugins are read again for the character shown, whose tree stays up until that is done.
    refreshing: bool,
    /// Which lines are shown, by [`FITS`].
    shown: [bool; 4],
    search: String,
    /// The nodes the search finds, and which of them was gone to last.
    found: Vec<usize>,
    at: Option<usize>,
    selected: Option<What>,
    layout: Option<Layout>,
    pan: Vec2,
    zoom: f32,
    /// Bring this into view once the canvas's size is known.
    aim: Option<Aim>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Aim {
    /// The start, as large as reads well.
    Start,
    All,
    Node(usize),
    /// The start of a section.
    Section(usize),
}

impl DialogueView {
    pub fn start(ctx: &egui::Context) -> Self {
        let (asks, inbox) = channel();
        let (outbox, answers) = channel();
        let player = VoicePlayer::start(ctx);
        let ctx = ctx.clone();
        std::thread::spawn(move || run(inbox, outbox, ctx));
        DialogueView {
            asks,
            answers,
            key: None,
            read: None,
            player,
            voice: VoiceList::default(),
            fresh: false,
            refreshing: false,
            shown: [true, false, false, false],
            search: String::new(),
            found: Vec::new(),
            at: None,
            selected: None,
            layout: None,
            pan: Vec2::ZERO,
            zoom: 1.0,
            aim: None,
        }
    }

    /// Read the plugins again the next time.
    pub fn forget(&mut self) {
        self.player.stop();
        self.key = None;
        self.read = None;
        self.layout = None;
        (self.fresh, self.refreshing) = (true, false);
    }

    /// Read the plugins and recordings again now, after a mod was changed, and stay where the tree is.
    fn refresh(&mut self, ctx: &egui::Context) {
        if self.key.is_some() && !self.busy() {
            (self.fresh, self.refreshing) = (true, true);
            ctx.request_repaint();
        }
    }

    pub fn busy(&self) -> bool {
        self.key.is_some() && (self.read.is_none() || self.refreshing)
    }

    /// Have this character's dialogue read, if it isn't already, and take in what was.
    pub fn open(&mut self, key: &FormKey, paths: &GamePaths) {
        let other = self.key.as_ref() != Some(key);
        if other {
            self.player.stop();
            self.key = Some(key.clone());
            self.refreshing = false;
            (self.read, self.layout, self.selected) = (None, None, None);
        }
        if other || (self.refreshing && self.fresh) {
            let ask = Ask { key: key.clone(), paths: Box::new(paths.clone()), fresh: std::mem::take(&mut self.fresh) };
            if self.asks.send(ask).is_err() {
                self.read = Some(Err("the dialogue reader stopped".into()));
                self.refreshing = false;
            }
        }
        while let Ok((key, result)) = self.answers.try_recv() {
            if self.key.as_ref() == Some(&key) {
                self.take(result);
            }
        }
    }

    fn take(&mut self, result: Result<Spoken, String>) {
        let before = self.dialogue().filter(|_| std::mem::take(&mut self.refreshing));
        self.refreshing = false;
        if let (Some(before), Ok(now)) = (before, &result) {
            // The same character again: what is chosen may have another position now, or be gone.
            self.voice.take(&now.voice);
            self.selected = self.selected.and_then(|what| Self::same(&before.d, &now.d, what));
            self.read = Some(result.map(Arc::new));
            self.layout = None;
            return;
        }
        if let Ok(Spoken { d, voice, .. }) = &result {
            self.voice.take(voice);
            // Somebody nothing is written for has only the lines of their kind to show.
            let named = d.lines.iter().any(|l| l.fit == Fit::Named);
            self.shown = [true, !named, false, false];
        }
        self.read = Some(result.map(Arc::new));
        (self.layout, self.selected, self.aim) = (None, None, Some(Aim::Start));
    }

    /// What a node of `before` is in `now`.
    fn same(before: &NpcDialogue, now: &NpcDialogue, what: What) -> Option<What> {
        let topic = |t: usize| now.topics.iter().position(|n| n.key == before.topics[t].key);
        match what {
            What::Asks(t) => topic(t).map(What::Asks),
            What::Jump(t) => topic(t).map(What::Jump),
            What::Says(l) => now.lines.iter().position(|n| n.key == before.lines[l].key).map(What::Says),
        }
    }

    fn refresh_button(&mut self, ui: &mut egui::Ui) {
        let hint = "Read the plugins and recordings again, after a mod was changed";
        if ui.add_enabled(!self.busy(), egui::Button::new("Refresh")).on_hover_text(hint).clicked() {
            self.refresh(ui.ctx());
        }
        if self.refreshing {
            ui.spinner();
        }
    }

    fn dialogue(&self) -> Option<Arc<Spoken>> {
        self.read.as_ref()?.as_ref().ok().cloned()
    }

    /// Lay the nodes out again if what is shown changed.
    fn arrange(&mut self, ctx: &egui::Context) {
        let Some(d) = self.dialogue().filter(|_| self.layout.is_none()) else { return };
        let font = FontId::proportional(TEXT);
        let mut widths: HashMap<char, f32> = HashMap::new();
        let shown = self.shown;
        let layout = ctx.fonts_mut(|fonts| {
            let mut rows = |t: &str| wrap(t, WIDTH - 2.0 * PAD, |c| *widths.entry(c).or_insert_with(|| fonts.glyph_width(&font, c)));
            lay_out(&d.d, &d.sounds, &|l| shown[l.fit as usize], &mut rows)
        });
        self.layout = Some(layout);
        self.find(&d.d);
    }

    /// Play a line, or stop it if it plays.
    fn play(&self, s: &Spoken, line: usize) {
        let (key, sound) = ((s.d.lines[line].key.clone(), None), &s.sounds[line]);
        if self.player.playing().as_ref() == Some(&key) {
            self.player.stop();
        } else if !sound.files.is_empty() {
            self.player.play(key, sound.files.clone(), s.resolver.clone());
        }
    }

    fn text_of(d: &NpcDialogue, what: What) -> String {
        match what {
            What::Asks(t) | What::Jump(t) => d.topics[t].prompt.clone().unwrap_or_default(),
            What::Says(l) => d.lines[l].says.join(" ") + " " + d.lines[l].prompt.as_deref().unwrap_or(""),
        }
    }

    fn find(&mut self, d: &NpcDialogue) {
        let needle = self.search.trim().to_lowercase();
        self.at = None;
        self.found = match &self.layout {
            Some(layout) if !needle.is_empty() => {
                let has = |n: &Node| !matches!(n.what, What::Jump(_)) && Self::text_of(d, n.what).to_lowercase().contains(&needle);
                layout.nodes.iter().enumerate().filter(|(_, n)| has(n)).map(|(i, _)| i).collect()
            }
            _ => Vec::new(),
        };
    }

    /// Go to the next (or the one before) that the search finds.
    fn step(&mut self, back: bool) {
        let n = self.found.len();
        if n == 0 {
            return;
        }
        let at = match self.at {
            None => if back { n - 1 } else { 0 },
            Some(i) => if back { (i + n - 1) % n } else { (i + 1) % n },
        };
        self.at = Some(at);
        self.go_to(self.found[at]);
    }

    fn go_to(&mut self, node: usize) {
        if let Some(n) = self.layout.as_ref().and_then(|l| l.nodes.get(node)) {
            self.selected = Some(n.what);
            self.aim = Some(Aim::Node(node));
        }
    }

    /// Go to where a topic is drawn, if it is.
    fn go_to_topic(&mut self, topic: usize) {
        let node = self.dialogue().zip(self.layout.as_ref()).and_then(|(s, l)| place_of(l, &s.d, topic));
        if let Some(node) = node {
            self.go_to(node);
        }
    }

    /// The canvas.
    pub fn canvas(&mut self, ui: &mut egui::Ui) {
        match &self.read {
            None => {
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.weak("Reading the dialogue of the load order…");
                });
                return;
            }
            Some(Err(e)) => {
                ui.colored_label(ui.visuals().error_fg_color, format!("The dialogue couldn't be read: {e}"));
                ui.horizontal(|ui| self.refresh_button(ui));
                return;
            }
            Some(Ok(_)) => {}
        }
        self.arrange(ui.ctx());
        let (Some(d), Some(layout)) = (self.dialogue(), self.layout.take()) else { return };
        let (canvas, background) = ui.allocate_exact_size(ui.available_size(), Sense::click_and_drag());
        self.look(ui, canvas, &background, &layout);
        self.paint(ui, canvas, &background, &layout, &d);
        let sections: Vec<String> = layout.sections.iter().map(|s| s.title.clone()).collect();
        self.layout = Some(layout);

        // Over the canvas, so after it.
        let corner = Rect::from_min_size(canvas.left_top() + vec2(8.0, 8.0), vec2(480.0, 28.0).min(canvas.size()));
        ui.painter().rect_filled(corner.expand(4.0), 6.0, ui.visuals().extreme_bg_color);
        ui.scope_builder(egui::UiBuilder::new().max_rect(corner), |ui| {
            ui.horizontal(|ui| {
                let middle = canvas.center();
                if ui.button("Fit").on_hover_text("Show all of it").clicked() {
                    self.aim = Some(Aim::All);
                }
                if ui.button("Start").on_hover_text("Back to the top, large enough to read").clicked() {
                    self.aim = Some(Aim::Start);
                }
                if ui.button("−").on_hover_text("Smaller").clicked() {
                    self.zoom_at(canvas, middle, 0.8);
                }
                if ui.button("+").on_hover_text("Larger").clicked() {
                    self.zoom_at(canvas, middle, 1.25);
                }
                if let Some(n) = crate::dropdown::Dropdown::new("dialogue-section", "Go to").width(110.0).show(ui, None, || sections.into_iter().map(Into::into).collect()) {
                    self.aim = Some(Aim::Section(n));
                }
                ui.weak(format!("{:.0}%", self.zoom * 100.0));
                self.refresh_button(ui);
            });
        });
    }

    fn zoom_at(&mut self, canvas: Rect, at: Pos2, by: f32) {
        let zoom = (self.zoom * by).clamp(*ZOOM.start(), *ZOOM.end());
        let under = (at - canvas.min - self.pan) / self.zoom;
        self.pan = at - canvas.min - under * zoom;
        self.zoom = zoom;
    }

    /// Move the view: a drag, the wheel, and where something asked to be shown.
    fn look(&mut self, ui: &egui::Ui, canvas: Rect, background: &egui::Response, layout: &Layout) {
        if background.dragged() {
            self.pan += background.drag_delta();
        }
        if let Some(at) = background.hover_pos() {
            let (wheel, pinch) = ui.input(|i| (i.smooth_scroll_delta.y, i.zoom_delta()));
            let by = pinch * (wheel * 0.0025).exp();
            if (by - 1.0).abs() > 1e-4 {
                self.zoom_at(canvas, at, by);
            }
        }
        let all = {
            let room = (canvas.size() - vec2(60.0, 100.0)).max(Vec2::splat(50.0));
            (room.x / layout.size.x.max(1.0)).min(room.y / layout.size.y.max(1.0)).clamp(*ZOOM.start(), 1.0)
        };
        match self.aim.take() {
            Some(Aim::All) => (self.zoom, self.pan) = (all, vec2(30.0, 50.0)),
            // All of it if that can be read, else its beginning.
            Some(Aim::Start) => (self.zoom, self.pan) = (all.max(0.75), vec2(30.0, 50.0)),
            Some(Aim::Node(n)) => {
                if let Some(n) = layout.nodes.get(n) {
                    self.zoom = self.zoom.max(0.75);
                    self.pan = canvas.size() / 2.0 - n.rect.center().to_vec2() * self.zoom;
                }
            }
            Some(Aim::Section(n)) => {
                if let Some(s) = layout.sections.get(n) {
                    self.zoom = self.zoom.max(0.75);
                    self.pan = vec2(30.0, 50.0) - s.at.to_vec2() * self.zoom;
                }
            }
            None => {}
        }
    }

    fn paint(&mut self, ui: &egui::Ui, canvas: Rect, background: &egui::Response, layout: &Layout, s: &Spoken) {
        let d = &s.d;
        let playing = self.player.playing();
        let visuals = ui.visuals().clone();
        let painter = ui.painter_at(canvas);
        painter.rect_filled(canvas, 0.0, visuals.extreme_bg_color);
        let zoom = self.zoom;
        let origin = canvas.min + self.pan;
        let place = |r: Rect| Rect::from_min_max(origin + r.min.to_vec2() * zoom, origin + r.max.to_vec2() * zoom);

        // A grid of dots that moves with the view; further apart when it would be a haze.
        let mut grid = 24.0 * zoom;
        while grid < 16.0 {
            grid *= 2.0;
        }
        let dot = visuals.widgets.noninteractive.bg_stroke.color;
        let mut y = canvas.top() + self.pan.y.rem_euclid(grid);
        while y < canvas.bottom() {
            let mut x = canvas.left() + self.pan.x.rem_euclid(grid);
            while x < canvas.right() {
                painter.circle_filled(pos2(x, y), 1.0, dot);
                x += grid;
            }
            y += grid;
        }

        if layout.nodes.is_empty() {
            let why = if d.lines.is_empty() { format!("{} has nothing to say.", d.name) } else { "None of the lines are of the kinds ticked on the right.".to_string() };
            painter.text(canvas.center(), egui::Align2::CENTER_CENTER, why, FontId::proportional(14.0), visuals.weak_text_color());
            return;
        }

        let port = |r: Rect, right: bool| pos2(if right { r.right() } else { r.left() }, r.top() + HEADER * zoom / 2.0);
        let accent = visuals.selection.bg_fill;
        for &(a, b) in &layout.wires {
            let (from, to) = (port(place(layout.nodes[a].rect), true), port(place(layout.nodes[b].rect), false));
            let bend = ((to - from).length() / 2.0).clamp(ACROSS * zoom * 0.5, ACROSS * zoom * 2.0);
            if !canvas.intersects(Rect::from_two_pos(from, to).expand(bend)) {
                continue;
            }
            let chosen = self.selected.is_some_and(|s| s == layout.nodes[a].what || s == layout.nodes[b].what);
            let stroke = Stroke::new((if chosen { 3.5 } else { 2.0 } * zoom).max(0.75), if chosen { accent } else { accent.gamma_multiply(0.6) });
            let points = [from, from + vec2(bend, 0.0), to - vec2(bend, 0.0), to];
            painter.add(egui::epaint::CubicBezierShape::from_points_stroke(points, false, Color32::TRANSPARENT, stroke));
        }

        let mut used = f32::NEG_INFINITY;
        for s in &layout.sections {
            let at = origin + s.at.to_vec2() * zoom;
            if at.y > canvas.bottom() || at.y + TITLE * zoom < canvas.top() || at.y < used {
                continue;
            }
            // Titles stay readable when all of it is in view.
            let size = (18.0 * zoom).max(9.0);
            let title = painter.text(at, egui::Align2::LEFT_TOP, &s.title, FontId::proportional(size), visuals.strong_text_color());
            used = title.bottom();
            if zoom > 0.4 {
                painter.text(title.left_bottom() + vec2(0.0, 2.0 * zoom), egui::Align2::LEFT_TOP, s.about, FontId::proportional(TEXT * zoom), visuals.weak_text_color());
            }
        }

        let pointer = background.hover_pos();
        let mut under = None;
        // The play button under the pointer: whose, whether there is nothing to play, and whether it plays.
        let mut button = None;
        let searching = !self.search.trim().is_empty();
        let hits: HashSet<usize> = self.found.iter().copied().collect();
        for (i, n) in layout.nodes.iter().enumerate() {
            let rect = place(n.rect);
            if !canvas.intersects(rect.expand(PORT * 2.0)) {
                continue;
            }
            let hovered = pointer.is_some_and(|p| rect.contains(p));
            if hovered {
                under = Some(i);
            }
            let faint = searching && !hits.contains(&i);
            let shade = |c: Color32| if faint { c.gamma_multiply(0.35) } else { c };
            let corner = 6.0 * zoom;
            let selected = self.selected == Some(n.what);
            let edge = if selected {
                Stroke::new(2.5, accent)
            } else if hits.contains(&i) {
                Stroke::new(1.5, visuals.warn_fg_color)
            } else if hovered {
                visuals.widgets.hovered.bg_stroke
            } else {
                visuals.window_stroke
            };
            painter.rect(rect, corner, visuals.window_fill, Stroke::new(edge.width, shade(edge.color)), egui::StrokeKind::Inside);
            let header = Rect::from_min_size(rect.min, vec2(rect.width(), HEADER * zoom)).shrink(1.0);
            let round = (5.0 * zoom) as u8;
            let (title, fill) = match n.what {
                What::Asks(_) => ("You", accent.gamma_multiply(0.45)),
                What::Says(_) => (d.name.as_str(), visuals.widgets.inactive.weak_bg_fill),
                What::Jump(_) => ("Goes on elsewhere ↪", visuals.faint_bg_color),
            };
            painter.rect_filled(header, egui::CornerRadius { nw: round, ne: round, sw: 0, se: 0 }, shade(fill));
            // Text too small to read is only a smear, and slow.
            if zoom >= 0.3 {
                let left = rect.left() + PAD * zoom;
                let after = if matches!(n.what, What::Says(_)) { 18.0 * zoom } else { 0.0 };
                // A line the character says has its play button before the name.
                if let What::Says(l) = n.what {
                    let at = play_button(n.rect);
                    let (silent, on) = (s.sounds[l].files.is_empty(), plays(&playing, &d.lines[l]));
                    let over = pointer.filter(|p| place(at).contains(*p)).is_some();
                    if over {
                        button = Some((l, silent, on));
                    }
                    let colour = match () {
                        _ if silent => visuals.weak_text_color().gamma_multiply(0.45),
                        _ if on || over => accent,
                        _ => visuals.text_color(),
                    };
                    let shape = place(at.shrink(3.0));
                    if on {
                        painter.rect_filled(shape, 1.0, colour);
                    } else {
                        painter.add(egui::Shape::convex_polygon(vec![shape.left_top(), shape.right_center(), shape.left_bottom()], shade(colour), Stroke::NONE));
                    }
                }
                let put = |y: f32, text: &str, size: f32, colour: Color32| {
                    painter.text(pos2(left, rect.top() + y * zoom), egui::Align2::LEFT_CENTER, text, FontId::proportional(size * zoom), shade(colour));
                };
                painter.text(pos2(left + after, rect.top() + HEADER * zoom / 2.0), egui::Align2::LEFT_CENTER, title, FontId::proportional(TEXT * zoom), shade(visuals.strong_text_color()));
                let mut y = HEADER + 8.0 + ROW / 2.0;
                for row in &n.rows {
                    put(y, row, TEXT, visuals.text_color());
                    y += ROW;
                }
                put(y, &n.foot, SMALL, visuals.weak_text_color());
                if let Some(tag) = Self::tag(d, n.what) {
                    let at = pos2(rect.right() - PAD * zoom, rect.top() + HEADER * zoom / 2.0);
                    painter.text(at, egui::Align2::RIGHT_CENTER, tag, FontId::proportional(SMALL * zoom), shade(visuals.weak_text_color()));
                }
            }
        }
        // Ports last, on top of the nodes.
        for &(a, b) in &layout.wires {
            for at in [port(place(layout.nodes[a].rect), true), port(place(layout.nodes[b].rect), false)] {
                if canvas.contains(at) && zoom >= 0.15 {
                    painter.circle(at, PORT * zoom, visuals.window_fill, Stroke::new(1.5 * zoom, accent));
                }
            }
        }

        if let Some((_, silent, on)) = button {
            let text = if silent { "No recording" } else if on { "Stop" } else { "Play" };
            background.clone().on_hover_text_at_pointer(text);
        }
        if under.is_some() && !matches!(button, Some((_, true, _))) {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if let Some((line, ..)) = button.filter(|_| background.clicked()) {
            self.play(s, line);
        } else if background.clicked() {
            match under.map(|i| layout.nodes[i].what) {
                Some(What::Jump(t)) => {
                    // The layout is out while it is painted, so the place is looked up here.
                    if let Some(i) = place_of(layout, d, t) {
                        (self.selected, self.aim) = (Some(layout.nodes[i].what), Some(Aim::Node(i)));
                        ui.ctx().request_repaint();
                    }
                }
                other => self.selected = other,
            }
        }
    }

    /// The word at the right of a header.
    fn tag(d: &NpcDialogue, what: What) -> Option<&'static str> {
        match what {
            What::Asks(t) => match d.topics[t].start {
                Start::Blocking => Some("before all else"),
                _ => None,
            },
            What::Says(l) => match d.lines[l].fit {
                Fit::Named => None,
                Fit::Kind => Some("their kind"),
                Fit::Anyone => Some("anyone"),
                Fit::Role => Some("needs a role"),
            },
            What::Jump(_) => None,
        }
    }

    /// The panel beside the canvas: what is shown, the search, and the chosen node.
    pub fn side(&mut self, ui: &mut egui::Ui) {
        let Some(s) = self.dialogue() else { return };
        let d = &s.d;
        let count = |f: Fit| d.lines.iter().filter(|l| l.fit == f).count();
        ui.weak(match &d.voice {
            Some(v) => format!("Voice {v}"),
            None => "No voice".to_string(),
        });
        ui.add_space(4.0);
        let mut changed = false;
        for (i, fit) in FITS.into_iter().enumerate() {
            let (label, hint) = match fit {
                Fit::Named => (format!("Written for {}", d.name), "Lines whose conditions name them, or a quest's part only they can have"),
                Fit::Kind => ("For their voice, faction, race or class".to_string(), "Lines anyone of their kind says, theirs among them"),
                Fit::Anyone => ("For anyone".to_string(), "Lines whose conditions don't say who"),
                Fit::Role => ("If they get a role".to_string(), "Lines that need a faction or a quest's part their record doesn't give them. The game or a mod may in play; most of these they never say"),
            };
            changed |= ui.checkbox(&mut self.shown[i], format!("{label} ({})", count(fit))).on_hover_text(hint).changed();
        }
        if changed {
            (self.layout, self.aim) = (None, Some(Aim::Start));
        }
        if count(Fit::Named) == 0 {
            ui.add(egui::Label::new(egui::RichText::new(format!("Nothing is written for {} alone, so the lines of their kind are shown.", d.name)).weak()).wrap());
        }
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            let edit = ui.add(egui::TextEdit::singleline(&mut self.search).hint_text("Search what is said").desired_width((ui.available_width() - 150.0).max(80.0)));
            if edit.changed() {
                self.find(d);
                if !self.found.is_empty() {
                    self.step(false);
                }
            }
            let entered = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if entered {
                edit.request_focus();
            }
            let any = !self.found.is_empty();
            if ui.add_enabled(any, egui::Button::new("◀")).on_hover_text("The one before").clicked() {
                self.step(true);
            }
            if ui.add_enabled(any, egui::Button::new("▶")).on_hover_text("The next (Enter)").clicked() || entered {
                self.step(false);
            }
            if !self.search.trim().is_empty() {
                ui.weak(match self.at {
                    Some(i) => format!("{} of {}", i + 1, self.found.len()),
                    None => format!("{}", self.found.len()),
                });
            }
        });
        ui.separator();
        // The voice's list below, with a bar to drag between it and the details.
        if let Some(voice) = &d.voice {
            let whole = ui.available_height();
            egui::Panel::bottom("dialogue-voice").frame(egui::Frame::NONE).resizable(true).default_size(whole * 0.5).min_size(110.0).max_size((whole - 90.0).max(110.0)).show(ui, |ui| {
                self.voice.ui(ui, voice, &s.voice, &self.player, &s.resolver);
            });
        }
        let mut go = None;
        egui::ScrollArea::vertical().id_salt("dialogue-details").auto_shrink(false).show(ui, |ui| match self.selected {
            None => drop(ui.add(egui::Label::new(egui::RichText::new("Click a box to see when it is said and where it comes from. Drag to move about, scroll to zoom.").weak()).wrap())),
            Some(What::Asks(t) | What::Jump(t)) => go = self.topic_ui(ui, d, &d.topics[t], true),
            Some(What::Says(l)) => go = self.line_ui(ui, &s, l),
        });
        if let Some(topic) = go {
            self.go_to_topic(topic);
        }
    }

    fn line_ui(&self, ui: &mut egui::Ui, s: &Spoken, line: usize) -> Option<usize> {
        let (d, l, sound) = (&s.d, &s.d.lines[line], &s.sounds[line]);
        let mut go = None;
        ui.strong(&d.name);
        for s in &l.says {
            ui.add(egui::Label::new(s).wrap());
        }
        if l.says.is_empty() {
            ui.weak("Says nothing.");
        }
        if let Some(p) = &l.prompt {
            ui.add(egui::Label::new(format!("You say: {p}")).wrap());
        }
        ui.horizontal(|ui| {
            let on = plays(&self.player.playing(), l);
            let text = if sound.files.is_empty() { "No recording" } else if on { "■ Stop" } else { "▶ Play" };
            if ui.add_enabled(!sound.files.is_empty(), egui::Button::new(text)).clicked() {
                self.play(s, line);
            }
            if sound.missing > 0 && !sound.files.is_empty() {
                ui.weak(format!("{} of its {} parts have no recording", sound.missing, sound.missing + sound.files.len()));
            }
        });
        if sound.oddly_named {
            ui.add(egui::Label::new(egui::RichText::new("The recording's file has another name than its quest and topic give it, so the game may not play it.").weak()).wrap());
        }
        ui.add_space(6.0);
        let mut about: Vec<String> = Vec::new();
        match l.fit {
            Fit::Named => {}
            Fit::Kind => about.push("For their voice, faction, race or class, not for them alone.".into()),
            Fit::Anyone => about.push("Nothing says whose line it is: anyone can say it.".into()),
            Fit::Role => {}
        }
        if !l.roles.is_empty() {
            about.push(format!("Only if they are {}.", l.roles.join(", and ")));
        }
        for (is, text) in [
            (l.random, "One of several, picked at random."),
            (l.once, "Said once."),
            (l.goodbye, "Ends the conversation."),
            (l.continues, "Goes on by itself, without you choosing."),
            (l.script, "A script runs with it; what that does isn't shown."),
        ] {
            if is {
                about.push(text.into());
            }
        }
        for text in about {
            ui.add(egui::Label::new(egui::RichText::new(text).weak()).wrap());
        }
        ui.add_space(8.0);
        ui.strong("When");
        said_ui(ui, &l.conditions, "Always, once it can come up.");
        if !l.links.is_empty() || l.dead_links > 0 {
            ui.add_space(8.0);
            ui.strong("Leads to");
            for t in &l.links {
                let topic = &d.topics[*t];
                let text = topic.prompt.as_deref().unwrap_or(&topic.editor_id);
                if ui.link(text).on_hover_text("Go there").clicked() {
                    go = Some(*t);
                }
            }
            if l.dead_links > 0 {
                ui.weak(format!("and {} they have nothing to say to", l.dead_links));
            }
        }
        if let Some(t) = l.walk_away {
            if ui.link("If you walk away").clicked() {
                go = Some(t);
            }
        }
        ui.add_space(8.0);
        from_ui(ui, "Line", &l.key, &l.plugin);
        go.or(self.topic_ui(ui, d, &d.topics[l.topic], false))
    }

    fn topic_ui(&self, ui: &mut egui::Ui, d: &NpcDialogue, t: &Topic, alone: bool) -> Option<usize> {
        if alone {
            ui.strong("You");
            ui.add(egui::Label::new(t.prompt.as_deref().unwrap_or("(goes on by itself)")).wrap());
            ui.add_space(6.0);
            let text = match t.start {
                Start::Opening => "You can start with it.",
                Start::Blocking => "You can start with it, and while it can be said it takes the place of the others.",
                Start::Order => "An order to somebody who follows you.",
                Start::Inside => "It comes up after another line, or by a script.",
                Start::Unprompted => "They say it by themselves.",
            };
            ui.weak(text);
            let shown = t.lines.iter().filter(|l| self.shown[d.lines[**l].fit as usize]).count();
            ui.add(egui::Label::new(egui::RichText::new(if shown == 1 { "One answer shown, given if its conditions hold.".to_string() } else { format!("{shown} answers shown; the game takes the first whose conditions hold, or one of the random ones.") }).weak()).wrap());
            ui.add_space(8.0);
        }
        from_ui(ui, "Topic", &t.key, &t.plugin);
        ui.weak(format!("{} · {}", t.kind, t.editor_id));
        if let Some(q) = &t.quest {
            ui.add_space(8.0);
            ui.strong("Quest");
            ui.add(egui::Label::new(match &q.name {
                Some(n) => format!("{n} ({})", q.editor_id),
                None => q.editor_id.clone(),
            }).wrap());
            ui.weak(format!("Priority {}. {}", q.priority, if q.from_the_start { "Runs from the start of a game." } else { "Its lines wait until something starts it." }));
            if !q.conditions.is_empty() {
                ui.add_space(4.0);
                ui.weak("For any of its lines:");
                said_ui(ui, &q.conditions, "");
            }
        }
        None
    }

    /// What is asked over the control socket: `show=named,kind,anyone,role`, `search=TEXT`, `next=true`, `select=TEXT`, `play=true`, `stop=true`, `fit=true`, `start=true`, `refresh=true` (by itself: the answer comes before it is read); for the list of all that is
    /// recorded in the voice, `voice=TEXT` and `play_voice=true`.
    pub fn remote(&mut self, args: &serde_json::Value, ctx: &egui::Context) -> Result<serde_json::Value, String> {
        let text = |k: &str| args.get(k).and_then(|v| v.as_str());
        let on = |k: &str| args.get(k).is_some_and(|v| v.as_bool() == Some(true) || v.as_str() == Some("true"));
        if on("refresh") {
            self.refresh(ctx);
            return Ok(serde_json::json!({ "reading": self.busy() }));
        }
        let spoken = match &self.read {
            None => return Err("the dialogue is still being read: try again".into()),
            Some(Err(e)) => return Err(e.clone()),
            Some(Ok(s)) => s.clone(),
        };
        let d = &spoken.d;
        if let Some(show) = text("show") {
            let want: Vec<&str> = show.split(',').map(str::trim).filter(|s| !s.is_empty()).collect();
            if let Some(bad) = want.iter().find(|w| !FITS.iter().any(|f| fit_name(*f) == **w)) {
                return Err(format!("show={bad}? It takes named, kind, anyone and role, with commas"));
            }
            self.shown = FITS.map(|f| want.contains(&fit_name(f)));
            (self.layout, self.aim) = (None, Some(Aim::Start));
        }
        self.arrange(ctx);
        if let Some(search) = text("search") {
            self.search = search.to_string();
            self.find(d);
            self.step(false);
        } else if on("next") {
            self.step(false);
        }
        if let Some(select) = text("select").filter(|s| !s.trim().is_empty()) {
            let needle = select.to_lowercase();
            let node = self.layout.as_ref().and_then(|l| l.nodes.iter().position(|n| Self::text_of(d, n.what).to_lowercase().contains(&needle)));
            self.go_to(node.ok_or_else(|| format!("no line shown has {select:?}"))?);
        }
        if on("stop") {
            self.player.stop();
        }
        if on("play") {
            let Some(What::Says(l)) = self.selected else { return Err("play needs a line of theirs: select=TEXT".into()) };
            if spoken.sounds[l].files.is_empty() {
                return Err("no recording".into());
            }
            self.player.play((d.lines[l].key.clone(), None), spoken.sounds[l].files.clone(), spoken.resolver.clone());
        }
        self.voice.remote(text("voice"), on("play_voice"), &spoken.voice, &self.player, &spoken.resolver)?;
        if on("fit") {
            self.aim = Some(Aim::All);
        }
        if on("start") {
            self.aim = Some(Aim::Start);
        }
        Ok(self.describe())
    }

    pub fn describe(&self) -> serde_json::Value {
        use serde_json::json;
        let Some(s) = self.dialogue() else { return json!({ "reading": self.busy() }) };
        let d = &s.d;
        let counts: serde_json::Map<_, _> = FITS.iter().map(|f| (fit_name(*f).to_string(), d.lines.iter().filter(|l| l.fit == *f).count().into())).collect();
        let said = |list: &[Said]| list.iter().map(|s| json!({ "text": s.text, "or": s.or, "decoded": s.decoded })).collect::<Vec<_>>();
        let line = |i: usize| {
            let l = &d.lines[i];
            let t = &d.topics[l.topic];
            json!({
                "prompt": l.prompt.as_ref().or(t.prompt.as_ref()), "says": l.says, "kind": t.kind, "start": format!("{:?}", t.start).to_lowercase(), "for": fit_name(l.fit), "roles": l.roles,
                "marks": l.marks.iter().map(|m| mark_name(*m)).collect::<Vec<_>>(), "conditions": said(&l.conditions), "plugin": l.plugin, "id": format!("{:06X}", l.key.id),
                "recordings": s.sounds[i].files, "not_recorded": s.sounds[i].missing, "quest": t.quest.as_ref().map(|q| q.editor_id.clone()), "leads_to": l.links.iter().map(|t| d.topics[*t].prompt.clone().unwrap_or_else(|| d.topics[*t].editor_id.clone())).collect::<Vec<_>>(),
            })
        };
        let selected = match self.selected {
            Some(What::Says(l)) => Some(line(l)),
            Some(What::Asks(t) | What::Jump(t)) => Some(json!({ "prompt": d.topics[t].prompt, "answers": d.topics[t].lines.iter().map(|l| line(*l)).collect::<Vec<_>>() })),
            None => None,
        };
        json!({
            "name": d.name, "reading": self.busy(), "voice": d.voice, "lines": counts, "show": FITS.iter().zip(self.shown).filter(|(_, on)| *on).map(|(f, _)| fit_name(*f)).collect::<Vec<_>>(),
            "nodes": self.layout.as_ref().map(|l| l.nodes.len()), "sections": self.layout.as_ref().map(|l| l.sections.iter().map(|s| s.title.clone()).collect::<Vec<_>>()),
            "search": self.search, "found": self.found.len(), "zoom": self.zoom, "playing": self.player.playing().map(|(k, n)| format!("{:06X} of {}{}", k.id, k.plugin, n.map(|n| format!(", response {n}")).unwrap_or_default())), "play_error": self.player.error(), "selected": selected, "voice_list": self.voice.describe(&s.voice),
        })
    }
}

/// Whether all of this line plays, and not one response of it from the voice's list.
fn plays(playing: &Option<Playing>, line: &Line) -> bool {
    playing.as_ref().is_some_and(|(key, number)| *key == line.key && number.is_none())
}

/// Where a line's play button is on its node.
fn play_button(node: Rect) -> Rect {
    Rect::from_center_size(node.min + vec2(PAD + 6.0, HEADER / 2.0), Vec2::splat(18.0))
}

/// Conditions, one a row, with the "or" between those it joins. What isn't decoded stands out.
fn said_ui(ui: &mut egui::Ui, list: &[Said], none: &str) {
    if list.is_empty() {
        ui.weak(none);
    }
    let mut or = false;
    for s in list {
        let text = format!("{}{}", if or { "   or: " } else { "• " }, s.text);
        let colour = if s.decoded { ui.visuals().text_color() } else { ui.visuals().warn_fg_color };
        let label = ui.add(egui::Label::new(egui::RichText::new(text).color(colour)).wrap());
        if !s.decoded {
            label.on_hover_text("Arcanaeum doesn't know all of this condition");
        }
        or = s.or;
    }
}

fn from_ui(ui: &mut egui::Ui, what: &str, key: &FormKey, plugin: &str) {
    let first = if key.plugin.eq_ignore_ascii_case(plugin) { String::new() } else { format!(", first in {}", key.plugin) };
    ui.add(egui::Label::new(egui::RichText::new(format!("{what} {:06X} from {plugin}{first}", key.id)).weak()).wrap());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn topic(prompt: Option<&str>, start: Start, kind: &str, lines: &[usize]) -> Topic {
        Topic {
            key: FormKey { plugin: "a.esp".into(), id: 1 },
            editor_id: "T".into(),
            plugin: "A.esp".into(),
            prompt: prompt.map(str::to_string),
            start,
            kind: kind.into(),
            quest: None,
            priority: 50.0,
            lines: lines.to_vec(),
        }
    }

    fn line(topic: usize, says: &str, links: &[usize], fit: Fit) -> Line {
        Line {
            key: FormKey { plugin: "a.esp".into(), id: 2 },
            plugin: "A.esp".into(),
            topic,
            says: vec![says.to_string()],
            spoken: Vec::new(),
            prompt: None,
            links: links.to_vec(),
            dead_links: 0,
            walk_away: None,
            conditions: Vec::new(),
            fit,
            roles: Vec::new(),
            marks: Vec::new(),
            goodbye: false,
            random: false,
            once: false,
            continues: false,
            script: false,
        }
    }

    /// "Time?" leads to "Yes" and "No", "Yes" leads back to "Time?"; a hello, a goodbye of her kind, a ring nothing leads to, and one a script says.
    fn her() -> NpcDialogue {
        NpcDialogue {
            name: "Her".into(),
            voice: Some("Sultry".into()),
            topics: vec![
                topic(Some("Time?"), Start::Opening, "Custom", &[0]),
                topic(Some("Yes"), Start::Inside, "Custom", &[1]),
                topic(Some("No"), Start::Inside, "Custom", &[2]),
                topic(None, Start::Unprompted, "Goodbye", &[3]),
                topic(None, Start::Unprompted, "Hello", &[4]),
                topic(Some("Ring one"), Start::Inside, "Custom", &[5]),
                topic(Some("Ring two"), Start::Inside, "Custom", &[6]),
                topic(None, Start::Inside, "Custom", &[7]),
            ],
            lines: vec![
                line(0, "Room.", &[1, 2], Fit::Named),
                line(1, "Well.", &[0], Fit::Named),
                line(2, "Later.", &[], Fit::Named),
                line(3, "Bye.", &[], Fit::Kind),
                line(4, "Hello.", &[], Fit::Named),
                line(5, "Round", &[6], Fit::Named),
                line(6, "and round.", &[5], Fit::Named),
                line(7, "A place.", &[], Fit::Named),
            ],
        }
    }

    /// With a recording for the first line only.
    fn spoken(d: NpcDialogue) -> Spoken {
        let mut sounds = vec![Sound::default(); d.lines.len()];
        sounds[0].files = vec!["sound\\voice\\a.esp\\sultry\\gone_00000002_1.wav".into()];
        Spoken { d, sounds, voice: Vec::new(), resolver: Arc::new(AssetResolver::new(std::env::temp_dir(), [])) }
    }

    fn laid(d: &NpcDialogue, shown: &dyn Fn(&Line) -> bool) -> Layout {
        lay_out(d, &vec![Sound::default(); d.lines.len()], shown, &mut |t| wrap(t, 100.0, |_| 7.0))
    }

    #[test]
    fn each_topic_is_drawn_once_and_a_way_back_is_a_jump() {
        let d = her();
        let l = laid(&d, &|_| true);
        for t in 0..d.topics.len() {
            let n = l.nodes.iter().filter(|n| n.what == What::Asks(t)).count();
            assert_eq!(n, usize::from(d.topics[t].prompt.is_some()), "topic {t}");
        }
        for i in 0..d.lines.len() {
            assert_eq!(l.nodes.iter().filter(|n| n.what == What::Says(i)).count(), 1, "line {i}");
        }
        let jumps: Vec<What> = l.nodes.iter().map(|n| n.what).filter(|w| matches!(w, What::Jump(_))).collect();
        assert_eq!(jumps, [What::Jump(0), What::Jump(5)]);
        // "Time?" leads to "Yes" by itself and by way of "No": it is drawn after "Time?".
        let mut long = her();
        (long.lines[0].links, long.lines[2].links) = (vec![2, 1], vec![1]);
        let m = laid(&long, &|_| true);
        let at = |w: What| m.nodes.iter().find(|n| n.what == w).unwrap().rect.left();
        assert_eq!(at(What::Asks(1)), at(What::Asks(2)));
        let titles: Vec<&str> = l.sections.iter().map(|s| s.title.as_str()).collect();
        assert_eq!(titles, ["What you can say", "Hello", "Goodbye", "Nothing here leads to these", "Said by a script"]);
        // A wire goes to the right, and nothing lies on anything else.
        assert!(l.wires.iter().all(|(a, b)| l.nodes[*a].rect.right() < l.nodes[*b].rect.left()));
        for (i, a) in l.nodes.iter().enumerate() {
            assert!(l.nodes[..i].iter().all(|b| !a.rect.shrink(0.5).intersects(b.rect)), "{:?}", a.what);
        }
    }

    /// However the topics lead to each other: every line is drawn once, and laying them out ends.
    #[test]
    fn any_tangle_of_topics_is_laid_out_whole() {
        let mut seed = 7u32;
        let mut dice = |n: usize| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            (seed >> 16) as usize % n
        };
        for _ in 0..300 {
            let n = 1 + dice(12);
            let starts = [Start::Opening, Start::Inside, Start::Inside, Start::Unprompted, Start::Order];
            let mut d = NpcDialogue::default();
            for t in 0..n {
                let start = starts[dice(5)];
                let mut new = topic((start != Start::Unprompted && dice(2) == 0).then_some("You"), start, ["Hello", "Idle"][dice(2)], &[]);
                for _ in 0..1 + dice(2) {
                    new.lines.push(d.lines.len());
                    let links: Vec<usize> = (0..dice(4)).map(|_| dice(n)).collect();
                    d.lines.push(line(t, "Said", &links, Fit::Named));
                }
                d.topics.push(new);
            }
            let l = laid(&d, &|_| true);
            for i in 0..d.lines.len() {
                assert_eq!(l.nodes.iter().filter(|n| n.what == What::Says(i)).count(), 1, "line {i} of {:?}", d.lines.iter().map(|l| (l.topic, &l.links)).collect::<Vec<_>>());
            }
            assert!(l.nodes.iter().all(|n| !matches!(n.what, What::Jump(t) if place_of(&l, &d, t).is_none())));
        }
    }

    #[test]
    fn what_is_not_shown_leaves_no_node_and_no_way_to_it() {
        let d = her();
        let l = laid(&d, &|line| line.says[0] != "Later." && line.fit == Fit::Named);
        assert!(!l.nodes.iter().any(|n| matches!(n.what, What::Asks(2) | What::Says(2 | 3))));
        assert!(!l.sections.iter().any(|s| s.title == "Goodbye"));
        assert!(laid(&d, &|_| false).nodes.is_empty());
    }

    #[test]
    fn text_is_broken_at_spaces_and_a_long_word_anywhere() {
        let rows = |t: &str| wrap(t, 50.0, |_| 10.0);
        assert_eq!(rows("one two three"), ["one", "two", "three"]);
        assert_eq!(rows("a b c d"), ["a b c", "d"]);
        assert_eq!(rows("abcdefgh ij"), ["abcde", "fgh", "ij"]);
        assert_eq!(rows(""), [""]);
    }

    fn frame(v: &mut DialogueView, ctx: &egui::Context, events: Vec<egui::Event>) -> egui::FullOutput {
        let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1000.0, 700.0))), events, ..Default::default() };
        ctx.run_ui(input, |ui| v.canvas(ui))
    }

    #[test]
    fn a_click_chooses_a_node_a_jump_goes_there_and_the_wheel_zooms_where_the_pointer_is() {
        let ctx = egui::Context::default();
        let mut v = DialogueView::start(&ctx);
        v.key = Some(FormKey { plugin: "a.esp".into(), id: 0x20 });
        v.take(Ok(spoken(her())));
        assert!(!v.busy());
        let _ = frame(&mut v, &ctx, Vec::new());
        v.shown = [true; 4];
        v.layout = None;
        let _ = frame(&mut v, &ctx, Vec::new());
        let at = |v: &DialogueView, what: What| {
            let n = v.layout.as_ref().unwrap().nodes.iter().find(|n| n.what == what).unwrap();
            Pos2::ZERO + v.pan + n.rect.center().to_vec2() * v.zoom
        };
        let click = |v: &mut DialogueView, p: Pos2| {
            let press = |pressed| egui::Event::PointerButton { pos: p, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
            let _ = frame(v, &ctx, vec![egui::Event::PointerMoved(p)]);
            let _ = frame(v, &ctx, vec![press(true)]);
            let _ = frame(v, &ctx, vec![press(false)]);
        };
        v.go_to_topic(0);
        let _ = frame(&mut v, &ctx, Vec::new());
        let p = at(&v, What::Says(0));
        click(&mut v, p);
        assert_eq!(v.selected, Some(What::Says(0)));
        // Its play button plays it and leaves the choice alone; the file isn't there, which is told.
        v.selected = None;
        let button = |v: &DialogueView, what: What| {
            let n = v.layout.as_ref().unwrap().nodes.iter().find(|n| n.what == what).unwrap();
            Pos2::ZERO + v.pan + play_button(n.rect).center().to_vec2() * v.zoom
        };
        let p = button(&v, What::Says(0));
        click(&mut v, p);
        assert_eq!(v.selected, None);
        for _ in 0..100 {
            if v.player.error().is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(v.player.error().is_some_and(|e| e.contains("gone_00000002_1.wav")), "{:?}", v.player.error());
        let node = |v: &DialogueView, what| v.layout.as_ref().unwrap().nodes.iter().find(|n| n.what == what).unwrap().foot.clone();
        assert!(node(&v, What::Says(1)).contains("no recording") && !node(&v, What::Says(0)).contains("no recording"));
        v.play(&spoken(her()), 1);
        assert_eq!(v.player.playing(), None, "nothing to play");
        let jump = v.layout.as_ref().unwrap().nodes.iter().position(|n| n.what == What::Jump(0)).unwrap();
        v.go_to(jump);
        let _ = frame(&mut v, &ctx, Vec::new());
        let p = at(&v, What::Jump(0));
        click(&mut v, p);
        assert_eq!(v.selected, Some(What::Asks(0)), "the one it stands for");
        let _ = frame(&mut v, &ctx, Vec::new());
        let p = at(&v, What::Asks(0));
        let before = v.zoom;
        v.zoom_at(Rect::from_min_size(Pos2::ZERO, vec2(1000.0, 700.0)), p, 1.5);
        assert!(v.zoom > before && at(&v, What::Asks(0)).distance(p) < 0.01, "what is under the pointer stays there");
    }

    #[test]
    fn the_search_goes_through_what_is_shown() {
        let ctx = egui::Context::default();
        let mut v = DialogueView::start(&ctx);
        v.key = Some(FormKey { plugin: "a.esp".into(), id: 0x20 });
        v.take(Ok(spoken(her())));
        let _ = frame(&mut v, &ctx, Vec::new());
        let got = v.remote(&serde_json::json!({ "search": "ROUND" }), &ctx).unwrap();
        assert_eq!((got["found"].as_u64(), got["selected"]["says"][0].as_str()), (Some(2), Some("Round")));
        let got = v.remote(&serde_json::json!({ "next": "true" }), &ctx).unwrap();
        assert_eq!(got["selected"]["says"][0], "and round.");
        assert!(v.remote(&serde_json::json!({ "show": "nobody" }), &ctx).is_err());
        assert!(v.remote(&serde_json::json!({ "select": "Bye" }), &ctx).is_err(), "it isn't shown");
        let got = v.remote(&serde_json::json!({ "show": "named,kind", "select": "Bye" }), &ctx).unwrap();
        assert_eq!(got["selected"]["for"], "kind");
    }

    #[test]
    fn a_refresh_stays_where_the_tree_is_and_follows_the_chosen_line() {
        let ctx = egui::Context::default();
        let mut v = DialogueView::start(&ctx);
        v.key = Some(FormKey { plugin: "a.esp".into(), id: 0x20 });
        v.take(Ok(spoken(her())));
        let _ = frame(&mut v, &ctx, Vec::new());
        let got = v.remote(&serde_json::json!({ "show": "named,kind", "search": "round" }), &ctx).unwrap();
        assert_eq!((got["found"].as_u64(), got["reading"].as_bool()), (Some(2), Some(false)));
        let _ = frame(&mut v, &ctx, Vec::new());
        let mut d = her();
        d.lines.iter_mut().enumerate().for_each(|(i, l)| l.key.id = 0x100 + i as u32);
        v.take(Ok(spoken(d.clone())));
        (v.shown, v.selected, v.pan, v.zoom, v.aim) = ([true, true, false, false], Some(What::Says(1)), vec2(-40.0, 25.0), 0.7, None);
        assert_eq!(v.remote(&serde_json::json!({ "refresh": true }), &ctx).unwrap()["reading"], true);
        assert!(v.busy() && v.dialogue().is_some(), "what was read is shown meanwhile");
        d.lines[1].says = vec!["Another".into()];
        v.take(Ok(spoken(d.clone())));
        assert!(!v.busy());
        assert_eq!((v.shown, v.selected, v.pan, v.zoom, v.aim), ([true, true, false, false], Some(What::Says(1)), vec2(-40.0, 25.0), 0.7, None));
        assert_eq!(v.describe()["selected"]["says"][0], "Another");
        // The line is gone, so nothing is chosen.
        v.refresh(&ctx);
        d.lines[1].key.id = 0x999;
        v.take(Ok(spoken(d)));
        assert_eq!((v.selected, v.zoom), (None, 0.7));
        // What couldn't be read is told, and can be tried again.
        v.refresh(&ctx);
        v.take(Err("no".into()));
        assert!(!v.busy() && v.dialogue().is_none());
        v.refresh(&ctx);
        assert!(v.busy());
    }

    #[test]
    fn somebody_nothing_is_written_for_starts_with_the_lines_of_their_kind() {
        let ctx = egui::Context::default();
        let mut v = DialogueView::start(&ctx);
        let mut d = her();
        d.lines.iter_mut().for_each(|l| l.fit = Fit::Kind);
        v.take(Ok(spoken(d)));
        assert_eq!(v.shown, [true, true, false, false]);
        v.take(Ok(spoken(her())));
        assert_eq!(v.shown, [true, false, false, false]);
    }
}
