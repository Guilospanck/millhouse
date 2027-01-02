//! The microphone: one utterance, until the owner or a silence ends it. Dropping the
//! [`Recorder`] turns the microphone off.

use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Samples a second, mono, as Whisper wants them.
pub const RATE: u32 = 16_000;

const FRAME: usize = (RATE / 50) as usize; // 20 ms
/// The quietest sound that can be speech, whatever the room.
const MIN_SPEECH: f32 = 0.006;
/// Speech is this much louder than the room.
const OVER_ROOM: f32 = 3.0;
/// This many loud frames in a row are speech, not a click.
const SPEECH_FRAMES: u32 = 5;
const NO_SPEECH: Duration = Duration::from_secs(8);
/// An open microphone starts again after this long without a word, so that it follows a
/// change of the default microphone.
const PATIENCE: Duration = Duration::from_secs(300);
/// What an open microphone keeps of the time before the first word.
const BEFORE: Duration = Duration::from_millis(800);
/// A microphone that gave sound and then gives none this long has stopped.
const STALLED: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 5 });
const LONGEST: Duration = Duration::from_secs(120);
/// After this long without a sound the utterance may be over: what was said so far is given
/// out, to be worked on while the microphone listens on.
const PAUSE: Duration = Duration::from_millis(400);

/// How a recording ended.
#[derive(Debug, Clone, PartialEq)]
pub enum Heard {
    /// The sound, and the pause after which nothing at all was heard: what was given out then
    /// is the whole utterance.
    Speech(Vec<i16>, Option<u32>),
    /// Nobody spoke.
    Nothing,
    /// Only zeros: macOS gives no sound to an app without access, and a muted microphone
    /// gives none anywhere.
    NoAccess,
    Failed(String),
}

/// What a recording says while it goes on.
#[derive(Debug, Clone, PartialEq)]
pub enum Hint {
    /// Pause number so and so, and the sound up to it.
    Pause(u32, Vec<i16>),
    /// Something was heard after the pause.
    GoesOn,
}

/// What to install where there is no recording program.
pub const INSTALL: &str =
    "pulseaudio-utils (it has parecord; on Arch: libpulse) or alsa-utils (it has arecord)";

#[cfg(not(target_os = "macos"))]
pub const NO_ACCESS: &str =
    "no sound from the microphone: it is muted, or another input is chosen in the sound settings";
#[cfg(target_os = "macos")]
pub const NO_ACCESS: &str = "no sound from the microphone: allow it for your terminal in System Settings, Privacy & Security, Microphone (in tmux: for the app that started the tmux server), then restart that app";

/// Finds the end of an utterance.
pub struct Ear {
    silence: usize,
    /// How long it waits for the first word.
    patience: usize,
    room: f32,
    loud: u32,
    spoke: bool,
    quiet: usize,
    total: usize,
    /// Since the first word.
    since: usize,
    nonzero: bool,
    /// Since the last loud frame, even a single one.
    calm: usize,
    pauses: u32,
    /// Nothing was heard since the last pause.
    still: bool,
    part: Vec<i16>,
}

impl Ear {
    pub fn new(silence: Duration, patient: bool) -> Ear {
        Ear {
            silence: samples(silence),
            patience: samples(if patient { PATIENCE } else { NO_SPEECH }),
            room: f32::MAX,
            loud: 0,
            spoke: false,
            quiet: 0,
            total: 0,
            since: 0,
            nonzero: false,
            calm: 0,
            pauses: 0,
            still: false,
            part: Vec::with_capacity(FRAME),
        }
    }

    /// Takes sound; true when the utterance is over.
    pub fn hear(&mut self, s: &[i16]) -> bool {
        for x in s {
            self.nonzero |= *x != 0;
            self.part.push(*x);
            if self.part.len() == FRAME {
                self.frame();
                self.part.clear();
            }
        }
        self.total += s.len();
        if self.spoke {
            self.since += s.len();
            self.quiet >= self.silence || self.since >= samples(LONGEST)
        } else {
            self.total >= self.patience || !self.nonzero && self.total >= samples(NO_SPEECH)
        }
    }

    /// The pause that lasts until now.
    fn pause(&self) -> Option<u32> {
        self.still.then_some(self.pauses)
    }

    /// A new pause has begun.
    fn pauses(&mut self) -> Option<u32> {
        if !self.spoke || self.still || self.calm < samples(PAUSE) {
            return None;
        }
        self.pauses += 1;
        self.still = true;
        Some(self.pauses)
    }

    fn frame(&mut self) {
        let sum: f32 = self
            .part
            .iter()
            .map(|x| (f32::from(*x) / 32768.0).powi(2))
            .sum();
        let rms = (sum / FRAME as f32).sqrt();
        // the room is the quietest of late: it follows a louder room slowly
        self.room = if self.room == f32::MAX {
            rms.min(MIN_SPEECH)
        } else if rms < self.room {
            rms
        } else {
            self.room + (rms - self.room) * 0.002
        };
        if rms > MIN_SPEECH.max(self.room * OVER_ROOM) {
            self.loud += 1;
            self.calm = 0;
            self.still = false;
            if self.loud >= SPEECH_FRAMES {
                self.spoke = true;
                self.quiet = 0;
            }
        } else {
            self.loud = 0;
            self.calm += FRAME;
        }
        if self.loud < SPEECH_FRAMES {
            self.quiet += FRAME;
        }
    }

    /// `asked`: the owner ended it, so quiet speech counts too.
    pub fn outcome(&self, all: Vec<i16>, asked: bool) -> Heard {
        if !self.nonzero {
            // stopped before the microphone gave anything
            return if all.len() < samples(Duration::from_millis(300)) {
                Heard::Nothing
            } else {
                Heard::NoAccess
            };
        }
        if self.spoke || asked && all.len() > samples(Duration::from_millis(300)) {
            Heard::Speech(all, self.pause().filter(|_| !asked))
        } else {
            Heard::Nothing
        }
    }
}

fn samples(d: Duration) -> usize {
    (d.as_secs_f32() * RATE as f32) as usize
}

/// Any rate and channels to mono [`RATE`], by averaging what falls into each new sample.
pub struct Downmix {
    channels: usize,
    step: f64,
    at: f64,
    sum: f64,
    weight: f64,
}

impl Downmix {
    pub fn new(rate: u32, channels: u16) -> Downmix {
        Downmix {
            channels: usize::from(channels.max(1)),
            step: f64::from(RATE) / f64::from(rate.max(1)),
            at: 0.0,
            sum: 0.0,
            weight: 0.0,
        }
    }

    pub fn take(&mut self, data: &[f32]) -> Vec<i16> {
        let mut out = vec![];
        for f in data.chunks_exact(self.channels) {
            let x = f64::from(f.iter().sum::<f32>()) / self.channels as f64;
            let mut left = self.step;
            // the part of this sample that falls in each new one
            while self.at + left >= 1.0 - 1e-9 {
                let w = 1.0 - self.at;
                let v = (self.sum + x * w) / (self.weight + w);
                out.push((v.clamp(-1.0, 1.0) * 32767.0) as i16);
                left = (left - w).max(0.0);
                (self.at, self.sum, self.weight) = (0.0, 0.0, 0.0);
            }
            self.at += left;
            self.sum += x * left;
            self.weight += left;
        }
        out
    }
}

const RUN: u8 = 0;
const FINISH: u8 = 1;
const CANCEL: u8 = 2;

/// A recording that runs on its own thread; `done` gets one [`Heard`], unless it is dropped.
pub struct Recorder {
    state: Arc<AtomicU8>,
    spoke: Arc<AtomicBool>,
    enough: Enough,
}

/// A pause of that number that lasts this long ends the utterance: its words are known to
/// need no longer silence.
#[derive(Clone, Default)]
pub struct Enough(Arc<Mutex<Option<(u32, Duration)>>>);

impl Enough {
    pub fn after(&self, pause: u32, d: Duration) {
        *self.0.lock().unwrap() = Some((pause, d));
    }
}

impl Recorder {
    fn new() -> Recorder {
        Recorder {
            state: Arc::new(AtomicU8::new(RUN)),
            spoke: Arc::new(AtomicBool::new(false)),
            enough: Enough::default(),
        }
    }

    pub fn enough(&self) -> Enough {
        self.enough.clone()
    }

    /// Somebody is talking.
    pub fn spoke(&self) -> bool {
        self.spoke.load(Ordering::SeqCst)
    }

    /// The utterance is over now.
    pub fn finish(&self) {
        let _ = self
            .state
            .compare_exchange(RUN, FINISH, Ordering::SeqCst, Ordering::SeqCst);
    }

    #[cfg(test)]
    pub fn fake() -> Recorder {
        Recorder::new()
    }

    #[cfg(test)]
    pub fn hears(&self) {
        self.spoke.store(true, Ordering::SeqCst);
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        self.state.store(CANCEL, Ordering::SeqCst);
    }
}

/// Listen. `patient`: wait long for the first word (the microphone stays open), else give up
/// after [`NO_SPEECH`].
pub fn start(
    silence: Duration,
    patient: bool,
    mut hint: impl FnMut(Hint) + Send + 'static,
    done: impl FnOnce(Heard) + Send + 'static,
) -> Recorder {
    let rec = Recorder::new();
    let (state, spoke, enough) = (rec.state.clone(), rec.spoke.clone(), rec.enough());
    std::thread::spawn(move || {
        let take = Take {
            ear: Ear::new(silence, patient),
            patient,
            state: &state,
            spoke: &spoke,
            enough: &enough,
            hint: &mut hint,
        };
        let heard = source::record(take).unwrap_or_else(Heard::Failed);
        if state.load(Ordering::SeqCst) != CANCEL {
            done(heard);
        }
    });
    rec
}

/// What a source of sound sends: samples, or why it ended.
type Sound = Result<Vec<f32>, String>;

/// One recording, whatever the sound comes from.
struct Take<'a> {
    ear: Ear,
    patient: bool,
    state: &'a AtomicU8,
    spoke: &'a AtomicBool,
    enough: &'a Enough,
    hint: &'a mut dyn FnMut(Hint),
}

impl Take<'_> {
    /// Listen to `rx` until the utterance is over. An error comes with whether there was any
    /// sound before it.
    fn run(&mut self, rx: &Receiver<Sound>, mut mix: Downmix) -> Result<Heard, (bool, String)> {
        let mut all: Vec<i16> = vec![];
        let mut some = false;
        let began = Instant::now();
        let mut last = began;
        loop {
            match rx.recv_timeout(Duration::from_millis(50)) {
                Ok(Ok(d)) => {
                    some = true;
                    last = Instant::now();
                    let s = mix.take(&d);
                    let before = self.ear.pause();
                    let mut over = self.ear.hear(&s);
                    all.extend(s);
                    if before.is_some() && self.ear.pause().is_none() {
                        (self.hint)(Hint::GoesOn);
                    }
                    if !over && let Some(n) = self.ear.pauses() {
                        (self.hint)(Hint::Pause(n, all.clone()));
                    }
                    if let Some((n, d)) = *self.enough.0.lock().unwrap() {
                        over |= self.ear.pause() == Some(n) && self.ear.calm >= samples(d);
                    }
                    self.spoke.store(self.ear.spoke, Ordering::SeqCst);
                    // the room before the first word is not kept, but for its last moment
                    if self.patient && !self.ear.spoke && !over {
                        all.drain(..all.len().saturating_sub(samples(BEFORE)));
                    }
                    if over {
                        return Ok(self.ear.outcome(all, false));
                    }
                }
                Ok(Err(e)) => return Err((some, format!("the microphone stopped: {e}"))),
                Err(RecvTimeoutError::Timeout) => {
                    if !some && began.elapsed() > NO_SPEECH {
                        return Ok(Heard::NoAccess);
                    }
                    if some && last.elapsed() > STALLED {
                        if self.ear.spoke {
                            return Ok(self.ear.outcome(all, false));
                        }
                        return Err((true, "the microphone stopped giving sound".into()));
                    }
                }
                Err(RecvTimeoutError::Disconnected) => {
                    return Err((some, "the microphone stopped".into()));
                }
            }
            match self.state.load(Ordering::SeqCst) {
                FINISH => return Ok(self.ear.outcome(all, true)),
                CANCEL => return Ok(Heard::Nothing),
                _ => {}
            }
        }
    }
}

/// A recording of `sound`, as fast as it was spoken, then silence.
#[cfg(test)]
pub fn play(
    sound: Vec<i16>,
    silence: Duration,
    mut hint: impl FnMut(Hint) + Send + 'static,
    done: impl FnOnce(Heard) + Send + 'static,
) -> Recorder {
    let rec = Recorder::new();
    let (state, spoke, enough) = (rec.state.clone(), rec.spoke.clone(), rec.enough());
    let (tx, rx) = channel::<Sound>();
    std::thread::spawn(move || {
        let quiet = (0..).map(|i| if i % 2 == 0 { 3 } else { -3 });
        let mut all = sound.into_iter().chain(quiet);
        let began = Instant::now();
        for n in 1.. {
            let part = all.by_ref().take(FRAME);
            let part = part.map(|x: i16| f32::from(x) / 32768.0).collect();
            if tx.send(Ok(part)).is_err() {
                return;
            }
            // by the clock: a sleep is always a little too long
            let due = began + Duration::from_millis(20) * n;
            std::thread::sleep(due.saturating_duration_since(Instant::now()));
        }
    });
    std::thread::spawn(move || {
        let mut take = Take {
            ear: Ear::new(silence, true),
            patient: true,
            state: &state,
            spoke: &spoke,
            enough: &enough,
            hint: &mut hint,
        };
        let heard = take.run(&rx, Downmix::new(RATE, 1)).unwrap();
        if state.load(Ordering::SeqCst) != CANCEL {
            done(heard);
        }
    });
    rec
}

#[cfg(target_os = "macos")]
mod source {
    use super::*;
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

    pub fn record(mut take: Take) -> Result<Heard, String> {
        let dev = cpal::default_host()
            .default_input_device()
            .ok_or("no microphone found")?;
        let conf = dev
            .default_input_config()
            .map_err(|e| format!("the microphone cannot be used: {e}"))?;
        let mix = Downmix::new(conf.sample_rate(), conf.channels());
        let (tx, rx) = channel::<Sound>();
        let bad = tx.clone();
        // macOS gives f32 whatever the device has
        let stream = dev
            .build_input_stream(
                conf.config(),
                move |d: &[f32], _: &cpal::InputCallbackInfo| {
                    let _ = tx.send(Ok(d.to_vec()));
                },
                move |e| {
                    let _ = bad.send(Err(e.to_string()));
                },
                None,
            )
            .map_err(|e| format!("the microphone did not start: {e}"))?;
        stream
            .play()
            .map_err(|e| format!("the microphone did not start: {e}"))?;
        take.run(&rx, mix).map_err(|(_, e)| e)
    }
}

#[cfg(not(target_os = "macos"))]
mod source {
    use super::*;

    pub fn record(take: Take) -> Result<Heard, String> {
        command::record(take, &command::found())
    }
}

/// Linux: the sound comes from a recording program of the desktop's sound system, so that
/// millhouse itself needs no sound library.
#[cfg(any(test, not(target_os = "macos")))]
pub mod command {
    use super::*;
    use std::io::Read;
    use std::path::{Path, PathBuf};
    use std::process::{Child, Command, Stdio};

    /// PulseAudio's (also PipeWire's) recorder, then ALSA's: raw samples on stdout, 16 bits,
    /// mono, [`RATE`].
    pub const PROGRAMS: [(&str, &[&str]); 2] = [
        (
            "parecord",
            &[
                "--raw",
                "--format=s16le",
                "--rate=16000",
                "--channels=1",
                "--latency-msec=40",
                "--client-name=millhouse",
            ],
        ),
        (
            "arecord",
            &[
                "-q", "-t", "raw", "-f", "S16_LE", "-r", "16000", "-c", "1", "-",
            ],
        ),
    ];

    /// The recording programs there are, in the order they are tried.
    pub fn found() -> Vec<(PathBuf, &'static [&'static str])> {
        let places = crate::programs::Places::real();
        PROGRAMS
            .iter()
            .filter_map(|(p, a)| places.find(Path::new(p)).map(|p| (p, *a)))
            .collect()
    }

    /// Ends the program with the recording.
    struct Runs(Child);

    impl Drop for Runs {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    pub(super) fn record(mut take: Take, programs: &[(PathBuf, &[&str])]) -> Result<Heard, String> {
        let mut why = format!("no recording program found: install {INSTALL}");
        for (p, args) in programs {
            let mut child = match Command::new(p)
                .args(*args)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
            {
                Ok(c) => Runs(c),
                Err(e) => {
                    why = format!("{} did not start: {e}", p.display());
                    continue;
                }
            };
            let (Some(mut out), Some(mut err)) = (child.0.stdout.take(), child.0.stderr.take())
            else {
                continue;
            };
            let (tx, rx) = channel::<Sound>();
            // read all the time: a program that cannot write its warnings stands still
            let errors = std::thread::spawn(move || {
                let (mut text, mut buf) = (Vec::new(), [0u8; 1024]);
                while let Ok(n) = err.read(&mut buf) {
                    if n == 0 {
                        break;
                    }
                    text.extend_from_slice(&buf[..n]);
                    let over = text.len().saturating_sub(4096);
                    text.drain(..over);
                }
                text
            });
            std::thread::spawn(move || {
                let mut buf = [0u8; 1280]; // 40 ms
                let mut odd: Option<u8> = None;
                while let Ok(n) = out.read(&mut buf) {
                    if n == 0 {
                        break;
                    }
                    // a read may end in the middle of a sample
                    let bytes: Vec<u8> = odd.take().into_iter().chain(buf[..n].to_vec()).collect();
                    let (whole, rest) = bytes.as_chunks::<2>();
                    odd = rest.first().copied();
                    let s = whole
                        .iter()
                        .map(|b| f32::from(i16::from_le_bytes(*b)) / 32768.0)
                        .collect();
                    if tx.send(Ok(s)).is_err() {
                        return;
                    }
                }
                let text = errors.join().unwrap_or_default();
                let text = String::from_utf8_lossy(&text);
                let last = text.lines().rfind(|l| !l.trim().is_empty());
                let _ = tx.send(Err(last.unwrap_or("the recorder ended").trim().to_string()));
            });
            match take.run(&rx, Downmix::new(RATE, 1)) {
                Ok(h) => return Ok(h),
                // it heard something and then broke: the next one would start over
                Err((true, e)) => return Err(e),
                Err((false, e)) => why = e,
            }
        }
        Err(why)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(secs: f32, loud: f32) -> Vec<i16> {
        (0..(secs * RATE as f32) as usize)
            .map(|i| ((i as f32 * 0.2).sin() * loud * 32767.0) as i16)
            .collect()
    }

    fn feed(ear: &mut Ear, s: &[i16]) -> bool {
        s.chunks(160).any(|c| ear.hear(c))
    }

    #[test]
    fn silence_after_speech_ends_it_and_a_short_pause_does_not() {
        let mut e = Ear::new(Duration::from_secs(2), false);
        assert!(!feed(&mut e, &tone(1.0, 0.001)));
        assert!(!feed(&mut e, &tone(1.0, 0.2)));
        assert!(!feed(&mut e, &tone(1.5, 0.001)), "a pause");
        assert!(!feed(&mut e, &tone(1.0, 0.2)));
        assert!(feed(&mut e, &tone(2.1, 0.001)));
        assert!(matches!(
            e.outcome(tone(1.0, 0.2), false),
            Heard::Speech(..)
        ));
    }

    /// What was given out at a pause is the utterance only if not one sound came after it.
    #[test]
    fn a_pause_stands_until_the_next_sound() {
        let mut e = Ear::new(Duration::from_secs(2), true);
        assert!(!feed(&mut e, &tone(2.0, 0.001)));
        assert_eq!(e.pauses(), None, "nobody spoke yet");
        assert!(!feed(&mut e, &tone(1.0, 0.2)));
        assert!(!feed(&mut e, &tone(0.3, 0.001)));
        assert_eq!(e.pauses(), None);
        assert!(!feed(&mut e, &tone(0.2, 0.001)));
        assert_eq!((e.pauses(), e.pauses()), (Some(1), None));
        // too short for speech, so the silence goes on: a soft last word may be this
        assert!(!feed(&mut e, &tone(0.04, 0.2)));
        assert_eq!(e.pause(), None);
        assert!(!feed(&mut e, &tone(0.7, 0.001)));
        assert_eq!(e.pauses(), Some(2));
        assert!(feed(&mut e, &tone(0.9, 0.001)));
        assert!(matches!(
            e.outcome(vec![1; 9], false),
            Heard::Speech(_, Some(2))
        ));
        // ended by the owner: all of it is written down
        assert!(matches!(
            e.outcome(vec![1; 9], true),
            Heard::Speech(_, None)
        ));
    }

    #[test]
    fn speaking_at_once_is_speech() {
        let mut e = Ear::new(Duration::from_secs(2), false);
        assert!(!feed(&mut e, &tone(3.0, 0.2)));
        assert!(e.spoke);
    }

    #[test]
    fn no_speech_and_no_access_are_told_apart() {
        let quiet = tone(9.0, 0.001);
        let mut e = Ear::new(Duration::from_secs(2), false);
        assert!(feed(&mut e, &quiet));
        assert_eq!(e.outcome(quiet, false), Heard::Nothing);
        let zero = vec![0; 9 * RATE as usize];
        let mut e = Ear::new(Duration::from_secs(2), false);
        assert!(feed(&mut e, &zero));
        assert_eq!(e.outcome(zero, false), Heard::NoAccess);
    }

    #[test]
    fn an_open_microphone_waits_for_the_first_word() {
        let mut e = Ear::new(Duration::from_secs(2), true);
        assert!(!feed(&mut e, &tone(60.0, 0.001)));
        assert!(!feed(&mut e, &tone(1.0, 0.2)));
        assert!(feed(&mut e, &tone(2.1, 0.001)));
        // a muted one is told at once
        let mut e = Ear::new(Duration::from_secs(2), true);
        assert!(feed(&mut e, &vec![0; 9 * RATE as usize]));
    }

    /// A recording program that fails is followed by the next; what it gives is cut to the
    /// words, and it does not live on.
    #[test]
    fn a_program_gives_the_sound() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let bytes: Vec<u8> = [tone(3.0, 0.001), tone(1.0, 0.2), tone(3.0, 0.001)]
            .concat()
            .iter()
            .flat_map(|x| x.to_le_bytes())
            .collect();
        std::fs::write(d.path().join("sound"), bytes).unwrap();
        let program = |name: &str, body: &str| {
            let p = d.path().join(name);
            std::fs::write(
                &p,
                format!("#!/bin/sh\ncd '{}'\n{body}\n", d.path().display()),
            )
            .unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o700)).unwrap();
            (p, &[][..])
        };
        let bad = program("bad", "echo 'Connection refused' >&2; exit 1");
        let good = program("good", "echo $$ > pid; cat sound; exec sleep 30");
        let (state, spoke) = (AtomicU8::new(RUN), AtomicBool::new(false));
        let enough = Enough::default();
        macro_rules! take {
            ($hint:expr) => {
                Take {
                    ear: Ear::new(Duration::from_secs(2), true),
                    patient: true,
                    state: &state,
                    spoke: &spoke,
                    enough: &enough,
                    hint: $hint,
                }
            };
        }
        let mut hints = vec![];
        let got = command::record(take!(&mut |h| hints.push(h)), &[bad.clone(), good]);
        let Ok(Heard::Speech(s, Some(1))) = got else {
            panic!("no speech");
        };
        let [Hint::Pause(1, early)] = &hints[..] else {
            panic!("{} hints", hints.len());
        };
        assert_eq!(s[..early.len()], early[..]);
        let secs = s.len() as f32 / RATE as f32;
        assert!((3.0..4.2).contains(&secs), "{secs}");
        let pid = std::fs::read_to_string(d.path().join("pid")).unwrap();
        let pid: i32 = pid.trim().parse().unwrap();
        assert_ne!(unsafe { libc::kill(pid, 0) }, 0, "it still runs");
        let e = command::record(take!(&mut |_| ()), &[bad]).unwrap_err();
        assert!(e.contains("Connection refused"), "{e}");
        // one that gives sound and then stands still, with more to say than a pipe holds
        let stuck = program(
            "stuck",
            "head -c 200000 /dev/zero >&2; head -c 9000 sound; exec sleep 30",
        );
        let began = Instant::now();
        let e = command::record(take!(&mut |_| ()), &[stuck]).unwrap_err();
        assert!(e.contains("stopped giving sound"), "{e}");
        assert!(began.elapsed() < Duration::from_secs(20));
        let e = command::record(take!(&mut |_| ()), &[]).unwrap_err();
        assert!(e.contains("pulseaudio-utils"), "{e}");
    }

    #[test]
    fn every_rate_becomes_sixteen_thousand_mono() {
        for (rate, ch) in [
            (48_000, 2),
            (44_100, 1),
            (24_000, 1),
            (16_000, 1),
            (8_000, 1),
        ] {
            let data = vec![0.5f32; (rate * u32::from(ch)) as usize];
            let out = Downmix::new(rate, ch).take(&data);
            assert!(
                (out.len() as i64 - 16_000).abs() <= 2,
                "{rate}: {}",
                out.len()
            );
            assert!(out.iter().all(|x| (*x - 16383).abs() < 3), "{rate}");
        }
    }
}
