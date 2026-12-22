//! What a transmission is reported as is what went on the air, through `runtime::start` and its
//! own threads: a frame whose PTT was released early is not `Complete`, and a step of the system
//! clock does not leave the radio keyed.
//!
//! Fake parts on a virtual clock, in the manner of `tx_runtime.rs`; nothing here can reach a
//! radio.

use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use z30_engine::api::{Command, Event, TxOutcome, TxStatus};
use z30_engine::bandplan::{LicenseClass, Region};
use z30_engine::config::{Config, PttConfig};
use z30_engine::pipeline::AudioBlock;
use z30_engine::ptt::{MonotonicClock, PttAck, PttError, PttLine};
use z30_engine::qso::QsoRecord;
use z30_engine::runtime::{self, AudioInput, AudioOutput, LogSink, RuntimeHandle, RuntimeParts, WallClock, PTT_LEAD_SEC};
use z30_engine::slots::slot_start;

const RATE: u32 = 6000;
const SLOT: i64 = 60_000_000;

/// Both tests that call `emergency_release_all` reach every line in the process, so the tests in
/// this file run one at a time.
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

/// Virtual time: ms since five seconds before the slot, and how far UTC has been stepped, ms.
#[derive(Clone, Default)]
struct Time(Arc<AtomicU64>, Arc<AtomicI64>);
impl Time {
    /// Moves both clocks forward to where an unstepped UTC would read `utc`.
    fn advance_to(&self, utc: f64) {
        self.0.fetch_max(((utc - slot_start(SLOT) + 5.0) * 1000.0).round() as u64, Ordering::SeqCst);
    }
    fn step_utc_ms(&self, ms: i64) {
        self.1.fetch_add(ms, Ordering::SeqCst);
    }
}
impl MonotonicClock for Time {
    fn now_ms(&self) -> u64 {
        self.0.load(Ordering::SeqCst)
    }
}
impl WallClock for Time {
    fn utc_now(&self) -> f64 {
        slot_start(SLOT) - 5.0 + (self.now_ms() as i64 + self.1.load(Ordering::SeqCst)) as f64 / 1000.0
    }
    fn status(&self) -> String {
        "virtual clock (test)".into()
    }
}

struct NoAudio;
impl AudioInput for NoAudio {
    fn sample_rate(&self) -> u32 {
        RATE
    }
    fn next_block(&mut self, _t: Duration) -> Result<Option<AudioBlock>, String> {
        std::thread::sleep(Duration::from_millis(5));
        Ok(None)
    }
}

#[derive(Clone, Default)]
struct Line {
    hw: Arc<AtomicBool>,
    keys: Arc<AtomicUsize>,
}
impl PttLine for Line {
    fn set(&mut self, keyed: bool) -> Result<PttAck, PttError> {
        self.hw.store(keyed, Ordering::SeqCst);
        if keyed {
            self.keys.fetch_add(1, Ordering::SeqCst);
        }
        Ok(PttAck::Confirmed)
    }
    fn describe(&self) -> String {
        "test line".into()
    }
}

/// An output that takes samples at `RATE` on the virtual clock.
#[derive(Clone, Default)]
struct Out {
    time: Time,
    plays: Arc<AtomicUsize>,
    planned: Arc<AtomicUsize>,
    /// When the current frame was queued (virtual ms) and its length; None = silent.
    current: Arc<Mutex<Option<(u64, usize)>>>,
}
impl AudioOutput for Out {
    fn sample_rate(&self) -> u32 {
        RATE
    }
    fn latency_sec(&self) -> f64 {
        self.planned.fetch_add(1, Ordering::SeqCst);
        0.0
    }
    fn play(&mut self, samples: Vec<f32>) -> Result<(), String> {
        *self.current.lock().unwrap() = Some((self.time.now_ms(), samples.len()));
        self.plays.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
    fn stop(&mut self) {
        *self.current.lock().unwrap() = None;
    }
    fn queued_samples(&self) -> Option<usize> {
        Some(self.current.lock().unwrap().map_or(0, |(at, n)| n.saturating_sub((self.time.now_ms() - at) as usize * RATE as usize / 1000)))
    }
}

struct NoLog;
impl LogSink for NoLog {
    fn log(&mut self, _r: &QsoRecord) -> Result<(), String> {
        Ok(())
    }
}

struct Station {
    time: Time,
    line: Line,
    out: Out,
    rt: Option<RuntimeHandle>,
    events: Vec<Event>,
    _alone: std::sync::MutexGuard<'static, ()>,
}

impl Station {
    /// A station keyed for a CQ in `SLOT`, its audio not started.
    fn keyed() -> Station {
        let alone = ONE_AT_A_TIME.lock().unwrap_or_else(|p| p.into_inner());
        let mut c = Config::default();
        c.station.callsign = "K1ABC".into();
        c.station.grid = "FN31".into();
        c.station.region = Some(Region::Us);
        c.station.license_class = Some(LicenseClass::UsGeneral);
        c.ptt = PttConfig::Vox; // the configured method; the line itself is the fake above
        c.audio.tx_level = 0.5;
        c.operating.dial_hz = Some(14_076_000);
        let time = Time::default();
        let line = Line::default();
        let out = Out { time: time.clone(), ..Default::default() };
        let rt = runtime::start(
            c,
            RuntimeParts {
                input: Box::new(NoAudio),
                output: Box::new(out.clone()),
                rig: None,
                ptt: Box::new(line.clone()),
                wall: Arc::new(time.clone()),
                mono: Arc::new(time.clone()),
                log: Box::new(NoLog),
                slot_tap: None,
                tx_unavailable: None,
            },
        );
        let mut st = Station { time, line, out, rt: Some(rt), events: Vec::new(), _alone: alone };
        st.rt().commands.send(Command::CallCq).unwrap();
        st.wait("the CQ to be armed", |s| s.rt().snapshot.load().tx != TxStatus::Idle);
        st.time.advance_to(slot_start(SLOT) - 0.55);
        st.wait("the plan", |s| s.out.planned.load(Ordering::SeqCst) > 0);
        st.time.advance_to(slot_start(SLOT) - PTT_LEAD_SEC);
        st.wait("the key", |s| matches!(s.rt().snapshot.load().tx, TxStatus::Transmitting { .. }));
        st
    }

    /// The same, five seconds into the frame.
    fn five_seconds_in() -> Station {
        let mut st = Station::keyed();
        st.time.advance_to(slot_start(SLOT));
        st.wait("the audio", |s| s.out.plays.load(Ordering::SeqCst) == 1);
        st.time.advance_to(slot_start(SLOT) + 5.0);
        st.settle();
        // Asked for during the frame, so it is pending when the frame ends: disarming covers it.
        st.rt().commands.send(Command::Tune).unwrap();
        st.settle();
        assert!(st.line.hw.load(Ordering::SeqCst) && st.outcome().is_none(), "{:?}", st.events);
        st
    }

    fn rt(&self) -> &RuntimeHandle {
        self.rt.as_ref().unwrap()
    }

    fn wait(&mut self, what: &str, f: impl Fn(&Station) -> bool) {
        let t = Instant::now();
        while t.elapsed() < Duration::from_secs(10) {
            let new: Vec<Event> = self.rt().events.try_iter().collect();
            self.events.extend(new);
            if f(self) {
                return;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        panic!("timed out waiting for: {what}; events so far: {:?}", self.events);
    }

    /// Lets the control thread run a few dozen ticks at the current virtual time.
    fn settle(&mut self) {
        std::thread::sleep(Duration::from_millis(150));
        self.wait("nothing", |_| true);
    }

    fn outcome(&self) -> Option<TxOutcome> {
        self.events.iter().find_map(|e| match e {
            Event::TxFinished { slot: SLOT, outcome } => Some(outcome.clone()),
            _ => None,
        })
    }

    /// The transmission ended as `Aborted` for a reason naming `why`, with the same words as a
    /// fault; the audio is stopped, the line released, and the next own slot is not keyed.
    fn assert_aborted_and_disarmed(&mut self, why: &str) {
        self.wait("the outcome", |s| s.outcome().is_some());
        assert!(matches!(self.outcome(), Some(TxOutcome::Aborted(r)) if r.contains(why)), "{:?}", self.outcome());
        self.settle();
        assert!(self.events.iter().any(|e| matches!(e, Event::TxFault(f) if f.contains(why))), "{:?}", self.events);
        assert!(self.out.current.lock().unwrap().is_none(), "the audio is still playing");
        assert!(!self.line.hw.load(Ordering::SeqCst), "still keyed");
        let stepped = self.time.1.load(Ordering::SeqCst) as f64 / 1000.0;
        for slot in [SLOT + 1, SLOT + 2] {
            for t in [-0.55, -PTT_LEAD_SEC, 0.1] {
                self.time.advance_to(slot_start(slot) + t - stepped);
                self.settle();
            }
        }
        assert_eq!(self.line.keys.load(Ordering::SeqCst), 1, "keyed again without being armed");
    }
}

impl Drop for Station {
    fn drop(&mut self) {
        if let Some(rt) = self.rt.take() {
            let _ = rt.shutdown();
        }
    }
}

/// Any panic in any thread runs the panic hook, which calls `emergency_release_all`; a decoder's
/// panic is then caught and the station carries on. The frame used to be reported `Complete`.
#[test]
fn a_frame_whose_ptt_the_panic_hook_released_is_not_complete() {
    let mut st = Station::five_seconds_in();
    z30_engine::ptt::emergency_release_all();
    // The virtual clock stands still at 5 s: the outcome does not wait for the end of the frame.
    st.assert_aborted_and_disarmed("PTT was released during the transmission");
}

#[test]
fn a_ptt_released_before_the_audio_starts_plays_nothing() {
    let mut st = Station::keyed();
    z30_engine::ptt::emergency_release_all();
    st.time.advance_to(slot_start(SLOT));
    st.assert_aborted_and_disarmed("PTT was released during the transmission");
    assert_eq!(st.out.plays.load(Ordering::SeqCst), 0, "audio with the transmitter released");
}

/// The end of the frame is timed on UTC, so a step back held the line keyed with no audio until
/// the 40 s watchdog, and only a step of more than a slot was noticed at all.
#[test]
fn a_clock_step_back_during_a_frame_releases_the_ptt_at_once() {
    let mut st = Station::five_seconds_in();
    st.time.step_utc_ms(-12_000);
    st.assert_aborted_and_disarmed("clock stepped");
}

#[test]
fn a_clock_step_forward_during_a_frame_releases_the_ptt_at_once() {
    let mut st = Station::five_seconds_in();
    st.time.step_utc_ms(12_000);
    st.assert_aborted_and_disarmed("clock stepped");
}

/// NTP slewing the clock during a frame is not a step.
#[test]
fn a_slow_clock_correction_during_a_frame_leaves_it_complete() {
    let mut st = Station::five_seconds_in();
    for i in 1..=8 {
        st.time.step_utc_ms(50);
        st.time.advance_to(slot_start(SLOT) + 5.0 + 2.0 * i as f64);
        st.settle();
        assert!(st.outcome().is_none() && st.line.hw.load(Ordering::SeqCst), "{:?}", st.events);
    }
    st.time.advance_to(slot_start(SLOT) + 24.2);
    st.wait("the outcome", |s| s.outcome().is_some());
    assert_eq!(st.outcome(), Some(TxOutcome::Complete));
}
