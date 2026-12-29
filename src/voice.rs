//! Plays a character's recorded lines (ADR-0065), one line at a time, on a thread of its own.
//!
//! rodio plays, as in UnAmp. The game's recordings are xWMA, which no Rust decoder we have reads, so the `ffmpeg` program unpacks them, as in
//! the voice picker and skyvoice; wave files need nothing. `ARCANAEUM_SOUND=off` plays into nothing, for trying it out unheard.

use std::io::{Cursor, Read, Write};
use std::process::{Command as Program, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use eframe::egui;
use rodio::buffer::SamplesBuffer;
use rodio::{ChannelCount, Decoder, Player, SampleRate, Source};
use skyplug_core::armour::FormKey;
use skyplug_core::assets::AssetResolver;
use skyplug_core::voice::{self, Audio};

const TICK: Duration = Duration::from_millis(50);

/// What `ffmpeg` is asked for.
const RATE: u32 = 44_100;

/// What plays: a line, and which of its responses if it isn't all of them.
pub type Playing = (FormKey, Option<u8>);

enum Order {
    Play { line: Playing, files: Vec<String>, resolver: Arc<AssetResolver> },
    Stop,
}

#[derive(Default)]
struct State {
    playing: Option<Playing>,
    error: Option<String>,
}

pub struct VoicePlayer {
    orders: Sender<Order>,
    state: Arc<Mutex<State>>,
}

impl VoicePlayer {
    pub fn start(ctx: &egui::Context) -> Self {
        Self::with(ctx, cfg!(test) || std::env::var_os("ARCANAEUM_SOUND").is_some_and(|v| v == "off"))
    }

    fn with(ctx: &egui::Context, unheard: bool) -> Self {
        let (orders, inbox) = channel();
        let state = Arc::new(Mutex::new(State::default()));
        let (own, ctx) = (state.clone(), ctx.clone());
        std::thread::spawn(move || run(inbox, own, ctx, unheard));
        VoicePlayer { orders, state }
    }

    /// Play the files one after another in place of whatever plays now.
    pub fn play(&self, line: Playing, files: Vec<String>, resolver: Arc<AssetResolver>) {
        *self.state.lock().unwrap() = State { playing: Some(line.clone()), error: None };
        if self.orders.send(Order::Play { line, files, resolver }).is_err() {
            *self.state.lock().unwrap() = State { playing: None, error: Some("the player stopped".into()) };
        }
    }

    pub fn stop(&self) {
        self.state.lock().unwrap().playing = None;
        let _ = self.orders.send(Order::Stop);
    }

    pub fn playing(&self) -> Option<Playing> {
        self.state.lock().unwrap().playing.clone()
    }

    pub fn error(&self) -> Option<String> {
        self.state.lock().unwrap().error.clone()
    }
}

/// Where the sound goes. The device is only opened for the first line played.
enum Out {
    Device(rodio::MixerDeviceSink),
    /// Taken for as long as the token lives.
    Nothing(rodio::mixer::Mixer, #[allow(dead_code)] Arc<()>),
}

impl Out {
    fn open(unheard: bool) -> Result<Self, String> {
        if unheard {
            let (mixer, mut source) = rodio::mixer::mixer(ChannelCount::new(1).unwrap(), SampleRate::new(RATE).unwrap());
            let token = Arc::new(());
            let open = Arc::downgrade(&token);
            // Takes the samples at the pace a device would.
            std::thread::spawn(move || loop {
                source.by_ref().take(RATE as usize / 100).for_each(drop);
                std::thread::sleep(Duration::from_millis(10));
                if open.strong_count() == 0 {
                    return;
                }
            });
            return Ok(Out::Nothing(mixer, token));
        }
        let mut device = rodio::DeviceSinkBuilder::open_default_sink().map_err(|e| format!("no audio output: {e}"))?;
        device.log_on_drop(false);
        Ok(Out::Device(device))
    }

    fn player(&self) -> Player {
        match self {
            Out::Device(d) => Player::connect_new(d.mixer()),
            Out::Nothing(m, _) => Player::connect_new(m),
        }
    }
}

fn run(orders: Receiver<Order>, state: Arc<Mutex<State>>, ctx: egui::Context, unheard: bool) {
    let mut out: Option<Out> = None;
    let mut next = orders.recv().ok();
    while let Some(order) = next.take() {
        if let Order::Play { line, files, resolver } = order {
            let result = play(&mut out, unheard, &files, &resolver, &orders);
            // Another line may have been asked for meanwhile: then the state is that one's.
            let mut s = state.lock().unwrap();
            if s.playing.as_ref() == Some(&line) && !matches!(result, Ok(Some(Order::Play { .. }))) {
                s.playing = None;
                s.error = result.as_ref().err().cloned();
            }
            drop(s);
            ctx.request_repaint();
            next = result.ok().flatten();
        }
        if next.is_none() {
            next = orders.recv().ok();
        }
    }
}

/// Play the files to their end, or until another order comes: that is returned.
fn play(out: &mut Option<Out>, unheard: bool, files: &[String], resolver: &AssetResolver, orders: &Receiver<Order>) -> Result<Option<Order>, String> {
    if out.is_none() {
        *out = Some(Out::open(unheard)?);
    }
    let player = out.as_ref().unwrap().player();
    for file in files {
        let bytes = resolver.read_asset(file).map_err(|e| format!("{e:#}"))?.ok_or_else(|| format!("{file} isn't there"))?;
        player.append(decode(&bytes)?);
        if let Ok(order) = orders.try_recv() {
            player.stop();
            return Ok(Some(order));
        }
    }
    while !player.empty() {
        match orders.recv_timeout(TICK) {
            Err(RecvTimeoutError::Timeout) => {}
            Ok(order) => {
                player.stop();
                return Ok(Some(order));
            }
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    Ok(None)
}

/// The whole of a recording as samples: the times in an xWMA file drift, so nothing in it is skipped to.
fn decode(bytes: &[u8]) -> Result<SamplesBuffer, String> {
    match voice::audio(bytes).map_err(|e| format!("{e:#}"))? {
        Audio::Wave(wave) => {
            let sound = Decoder::new(Cursor::new(wave)).map_err(|e| format!("the wave file can't be read: {e}"))?;
            let (channels, rate) = (sound.channels(), sound.sample_rate());
            Ok(SamplesBuffer::new(channels, rate, sound.collect::<Vec<_>>()))
        }
        Audio::Xwma(xwma) => {
            let raw = ffmpeg(xwma)?;
            let samples: Vec<f32> = raw.chunks_exact(2).map(|b| f32::from(i16::from_le_bytes([b[0], b[1]])) / 32768.0).collect();
            Ok(SamplesBuffer::new(ChannelCount::new(1).unwrap(), SampleRate::new(RATE).unwrap(), samples))
        }
    }
}

/// Audio of any kind `ffmpeg` knows, as mono 16-bit samples.
fn ffmpeg(input: Vec<u8>) -> Result<Vec<u8>, String> {
    let mut program = Program::new("ffmpeg");
    program.args(["-v", "error", "-nostdin", "-protocol_whitelist", "pipe", "-i", "pipe:0", "-f", "s16le", "-ac", "1", "-ar", &RATE.to_string(), "pipe:1"]);
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut program, 0x0800_0000); // CREATE_NO_WINDOW
    let mut child = program.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => "playing the game's recordings needs the program ffmpeg, which isn't installed".to_string(),
        _ => format!("ffmpeg didn't start: {e}"),
    })?;
    // It answers while it still reads, so it is fed from another thread.
    let mut stdin = child.stdin.take().ok_or("ffmpeg takes no input")?;
    let feeder = std::thread::spawn(move || drop(stdin.write_all(&input)));
    let mut errors = child.stderr.take().ok_or("ffmpeg has no messages")?;
    let messages = std::thread::spawn(move || {
        let mut text = String::new();
        let _ = errors.read_to_string(&mut text);
        text
    });
    let done = child.wait_with_output().map_err(|e| format!("ffmpeg: {e}"))?;
    let _ = feeder.join();
    let messages = messages.join().unwrap_or_default();
    if !done.status.success() || done.stdout.is_empty() {
        return Err(format!("the recording can't be decoded: {}", messages.trim()));
    }
    Ok(done.stdout)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use skyplug_core::dialogue::{DialogueCatalog, Line};
    use skyplug_core::voice::Voices;

    /// A wave file of a tone, this many milliseconds long.
    fn tone(ms: u32) -> Vec<u8> {
        let samples: Vec<u8> = (0..RATE / 1000 * ms).flat_map(|i| (((i as f32 * 0.06).sin() * 8000.0) as i16).to_le_bytes()).collect();
        let mut w = [&b"RIFF"[..], &(36 + samples.len() as u32).to_le_bytes(), b"WAVEfmt ", &16u32.to_le_bytes(), &1u16.to_le_bytes(), &1u16.to_le_bytes()].concat();
        w.extend([&RATE.to_le_bytes()[..], &(RATE * 2).to_le_bytes(), &2u16.to_le_bytes(), &16u16.to_le_bytes(), b"data", &(samples.len() as u32).to_le_bytes()].concat());
        w.extend(samples);
        w
    }

    fn until(what: &str, done: impl Fn() -> bool) {
        for _ in 0..200 {
            if done() {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!("{what}: waited in vain");
    }

    fn key(id: u32) -> Playing {
        (FormKey { plugin: "a.esp".into(), id }, None)
    }

    #[test]
    fn a_line_plays_its_parts_to_the_end_another_takes_its_place_and_stop_stops() {
        let dir = std::env::temp_dir().join(format!("arcanaeum_voice_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("short.wav"), tone(100)).unwrap();
        std::fs::write(dir.join("long.wav"), tone(20_000)).unwrap();
        let files = |names: &[&str]| names.iter().map(|n| n.to_string()).collect::<Vec<_>>();
        let data = Arc::new(AssetResolver::new(&dir, []));
        let p = VoicePlayer::with(&egui::Context::default(), true);
        let t = std::time::Instant::now();
        p.play(key(1), files(&["short.wav", "short.wav", "short.wav"]), data.clone());
        assert_eq!(p.playing(), Some(key(1)));
        until("the end", || p.playing().is_none());
        assert!(t.elapsed() >= Duration::from_millis(250) && p.error().is_none(), "all three: {:?} {:?}", t.elapsed(), p.error());

        p.play(key(2), files(&["long.wav"]), data.clone());
        std::thread::sleep(Duration::from_millis(150));
        p.play(key(3), files(&["long.wav"]), data.clone());
        std::thread::sleep(Duration::from_millis(150));
        assert_eq!(p.playing(), Some(key(3)));
        p.stop();
        assert_eq!(p.playing(), None);
        // The thread is free at once, not after twenty seconds.
        p.play(key(4), files(&["gone.wav"]), data);
        until("an error", || p.error().is_some_and(|e| e.contains("gone.wav")));
        assert_eq!(p.playing(), None);
    }

    /// Finds and decodes recordings of the real install, reading only: `ARCANAEUM_TEST_GAME_DIR` and `ARCANAEUM_TEST_PREFIX`. Unheard.
    #[test]
    fn real_install_voices() {
        let (Some(game), Some(prefix)) = (std::env::var_os("ARCANAEUM_TEST_GAME_DIR"), std::env::var_os("ARCANAEUM_TEST_PREFIX")) else { return };
        let paths = crate::game::paths(&skyplug_core::GameInstall::new(game, Some(prefix.into())).unwrap());
        let resolver = paths.asset_resolver().unwrap();
        let catalog = DialogueCatalog::for_game(&paths, Some(&resolver)).unwrap();
        let maerin = catalog.of(&FormKey { plugin: "lal - druid assassin start.esp".into(), id: 0x860 }).unwrap();
        let voices = Voices::of(&resolver, maerin.voice.as_deref().unwrap());
        let source = |l: &Line| voices.find(&l.spoken[0]).map(|r| (r.path.clone(), resolver.describe(&resolver.resolve(&r.path).unwrap().winner)));
        let hear = |path: &str| {
            let t = std::time::Instant::now();
            let sound = decode(&resolver.read_asset(path).unwrap().unwrap()).unwrap();
            let length = sound.total_duration().unwrap().as_secs_f32();
            let loudest = sound.fold(0f32, |m, s| m.max(s.abs()));
            assert!(length > 0.3 && loudest > 0.02, "{path}: {length} s, loudest {loudest}");
            (length, loudest, t.elapsed())
        };
        let mut kinds = std::collections::BTreeMap::new();
        for l in maerin.lines.iter().filter(|l| l.plugin.starts_with("LAL")) {
            let (path, from) = source(l).unwrap_or_else(|| panic!("no recording: {:?}", l.says));
            println!("{:?} {:?} {from}", l.says, hear(&path));
            *kinds.entry(path[path.len() - 3..].to_string()).or_insert(0) += 1;
        }
        println!("{kinds:?}");
        assert!(kinds["fuz"] > 0 && kinds["wav"] > 0);
        let ussep = maerin.lines.iter().filter(|l| !l.spoken.is_empty()).filter_map(|l| Some((l, source(l)?))).filter(|(_, (p, from))| from.to_lowercase().contains("unofficial") && resolver.resolve(p).unwrap().shadowed.is_empty()).collect::<Vec<_>>();
        println!("{} only in USSEP's archive, such as {:?} {:?}: {:?}", ussep.len(), ussep[0].0.says, ussep[0].1, hear(&ussep[0].1.0));
        let none = maerin.lines.iter().find(|l| !l.says.is_empty() && !l.spoken.is_empty() && source(l).is_none()).unwrap();
        println!("no recording: {:?} {:?}", none.says, none.spoken);
    }
}
