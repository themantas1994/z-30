//! A lost audio input is reported and reopened, through `runtime::start` and its own threads.
//!
//! One device error used to end reception until the application was restarted, with no event
//! saying so. The input here is a fake on a virtual clock; nothing opens a sound card.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use z30_engine::api::Event;
use z30_engine::config::Config;
use z30_engine::pipeline::AudioBlock;
use z30_engine::ptt::{MonotonicClock, PttAck, PttError, PttLine};
use z30_engine::qso::QsoRecord;
use z30_engine::runtime::{self, AudioInput, AudioOutput, LogSink, RuntimeHandle, RuntimeParts, WallClock, INPUT_RECOVERY_INTERVAL_MS};

const RATE: u32 = 6000;

/// Virtual milliseconds; UTC is a fixed epoch plus the same count.
#[derive(Clone, Default)]
struct Time(Arc<AtomicU64>);
impl MonotonicClock for Time {
    fn now_ms(&self) -> u64 {
        self.0.load(Ordering::SeqCst)
    }
}
impl WallClock for Time {
    fn utc_now(&self) -> f64 {
        1.8e9 + self.now_ms() as f64 / 1000.0
    }
    fn status(&self) -> String {
        "virtual clock (test)".into()
    }
}

#[derive(Default)]
struct Card {
    failed: bool,
    plugged_in: bool,
    next_index: u64,
    /// UTC of the current stream's sample 0.
    start_utc: f64,
    /// How long the next outage lasts, seconds of UTC.
    outage_sec: f64,
    recover_error: &'static str,
    /// When `recover` was called, virtual ms.
    attempts: Vec<u64>,
}

/// A sound card that can be unplugged. Like a real one, a reopened stream counts from 0 again.
#[derive(Clone)]
struct Input {
    time: Time,
    card: Arc<Mutex<Card>>,
}
impl AudioInput for Input {
    fn sample_rate(&self) -> u32 {
        RATE
    }
    fn next_block(&mut self, _t: Duration) -> Result<Option<AudioBlock>, String> {
        std::thread::sleep(Duration::from_millis(2));
        let mut c = self.card.lock().unwrap();
        if c.failed {
            return Err("unplugged (test)".into());
        }
        let first_index = c.next_index;
        c.next_index += 600;
        let capture_utc = c.start_utc + first_index as f64 / RATE as f64;
        Ok(Some(AudioBlock { first_index, samples: vec![0.01; 600], capture_utc }))
    }
    fn recover(&mut self) -> Result<(), String> {
        let mut c = self.card.lock().unwrap();
        c.attempts.push(self.time.now_ms());
        if !c.plugged_in {
            return Err(c.recover_error.into());
        }
        c.failed = false;
        c.start_utc += c.next_index as f64 / RATE as f64 + c.outage_sec;
        c.next_index = 0;
        Ok(())
    }
    fn xruns(&self) -> u64 {
        3
    }
}

struct NoOutput;
impl AudioOutput for NoOutput {
    fn sample_rate(&self) -> u32 {
        RATE
    }
    fn latency_sec(&self) -> f64 {
        0.0
    }
    fn play(&mut self, _s: Vec<f32>) -> Result<(), String> {
        Err("no output (test)".into())
    }
    fn stop(&mut self) {}
}
struct NoPtt;
impl PttLine for NoPtt {
    fn set(&mut self, _keyed: bool) -> Result<PttAck, PttError> {
        Ok(PttAck::Confirmed)
    }
    fn describe(&self) -> String {
        "test line".into()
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
    card: Arc<Mutex<Card>>,
    rt: Option<RuntimeHandle>,
    audio_events: Vec<String>,
    clock_steps: usize,
}

impl Station {
    fn start() -> Station {
        let time = Time::default();
        let card = Arc::new(Mutex::new(Card {
            plugged_in: true,
            start_utc: 1.8e9,
            outage_sec: 10.0,
            recover_error: "still unplugged (test)",
            ..Default::default()
        }));
        let rt = runtime::start(
            Config::default(),
            RuntimeParts {
                input: Box::new(Input { time: time.clone(), card: card.clone() }),
                output: Box::new(NoOutput),
                rig: None,
                ptt: Box::new(NoPtt),
                wall: Arc::new(time.clone()),
                mono: Arc::new(time.clone()),
                log: Box::new(NoLog),
                slot_tap: None,
                tx_unavailable: Some("receive only (test)".into()),
            },
        );
        Station { time, card, rt: Some(rt), audio_events: Vec::new(), clock_steps: 0 }
    }

    fn unplug(&self) {
        let mut c = self.card.lock().unwrap();
        c.failed = true;
        c.plugged_in = false;
    }

    fn drain(&mut self) {
        for e in self.rt.as_ref().unwrap().events.try_iter() {
            match e {
                Event::Audio(s) => self.audio_events.push(s),
                Event::ClockStepped { .. } => self.clock_steps += 1,
                _ => {}
            }
        }
    }

    fn running(&self) -> bool {
        self.rt.as_ref().unwrap().snapshot.load().audio.input_running
    }

    fn wait(&mut self, what: &str, f: impl Fn(&Station) -> bool) {
        let t = Instant::now();
        while t.elapsed() < Duration::from_secs(10) {
            self.drain();
            if f(self) {
                return;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        panic!("timed out waiting for: {what}; audio events: {:?}", self.audio_events);
    }

    fn events_with(&self, text: &str) -> usize {
        self.audio_events.iter().filter(|e| e.contains(text)).count()
    }

    fn attempts(&self) -> Vec<u64> {
        self.card.lock().unwrap().attempts.clone()
    }
}

impl Drop for Station {
    fn drop(&mut self) {
        if let Some(rt) = self.rt.take() {
            let _ = rt.shutdown();
        }
    }
}

#[test]
fn a_failed_input_is_reported_once_and_retried() {
    let mut st = Station::start();
    st.wait("reception", |s| s.running());
    st.unplug();
    st.wait("the failure event", |s| s.events_with("audio input failed") == 1);
    st.wait("the snapshot to say so", |s| !s.running());
    // Virtual time stands still: many polls of the dead input, no attempt before its time.
    std::thread::sleep(Duration::from_millis(600));
    assert_eq!(st.attempts(), Vec::<u64>::new(), "retried before the interval had passed");
    for n in 1..=3u64 {
        st.time.0.fetch_add(INPUT_RECOVERY_INTERVAL_MS, Ordering::SeqCst);
        st.wait("the next attempt", |s| s.attempts().len() as u64 >= n);
        std::thread::sleep(Duration::from_millis(600));
        assert_eq!(st.attempts().len() as u64, n, "more than one attempt in one interval");
    }
    st.drain();
    assert_eq!(st.events_with("audio input failed"), 1, "reported once, not at every poll: {:?}", st.audio_events);
    assert_eq!(st.events_with("audio input reopened"), 0);
    // Why it does not come back is said once, and again only when the reason changes.
    assert_eq!(st.events_with("still unplugged"), 1, "{:?}", st.audio_events);
    st.card.lock().unwrap().recover_error = "another sample rate; restart the station (test)";
    st.time.0.fetch_add(INPUT_RECOVERY_INTERVAL_MS, Ordering::SeqCst);
    st.wait("the new reason", |s| s.events_with("restart the station") == 1);
}

/// The slots that passed during an outage are not a step of the system clock, which would disarm
/// the transmitter and abort a frame on the air.
#[test]
fn a_long_outage_is_not_reported_as_a_clock_step() {
    let mut st = Station::start();
    let received = |s: &Station, sec: u64| s.card.lock().unwrap().next_index > sec * RATE as u64;
    st.wait("a minute of reception", |s| received(s, 60));
    st.card.lock().unwrap().outage_sec = 95.0;
    st.unplug();
    st.wait("the failure event", |s| s.events_with("audio input failed") == 1);
    st.card.lock().unwrap().plugged_in = true;
    st.time.0.fetch_add(INPUT_RECOVERY_INTERVAL_MS, Ordering::SeqCst);
    st.wait("the reopened event", |s| s.events_with("audio input reopened") == 1);
    st.wait("a minute more", |s| received(s, 60));
    st.wait("reception", |s| s.running());
    assert_eq!(st.clock_steps, 0);
}

#[test]
fn a_recovered_input_receives_again() {
    let mut st = Station::start();
    st.wait("reception", |s| s.running());
    assert_eq!(st.rt.as_ref().unwrap().snapshot.load().audio.xruns, 3);
    st.unplug();
    st.wait("the snapshot to say it stopped", |s| !s.running());
    st.card.lock().unwrap().plugged_in = true;
    st.time.0.fetch_add(INPUT_RECOVERY_INTERVAL_MS, Ordering::SeqCst);
    st.wait("the reopened event", |s| s.events_with("audio input reopened") == 1);
    st.wait("reception to resume", |s| s.running());
    // A second loss is a new failure: reported again, and reopened again.
    st.unplug();
    st.wait("the second failure event", |s| s.events_with("audio input failed") == 2);
}
