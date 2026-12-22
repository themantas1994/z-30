//! A reader that stops reading (a hidden window) loses the oldest events, never the newest: the
//! newest can be "NOT LOGGED" or a transmit fault.

use std::time::Duration;
use z30_engine::api::{Command, Event};
use z30_engine::config::Config;
use z30_engine::pipeline::AudioBlock;
use z30_engine::ptt::{PttAck, PttError, PttLine, SystemMonotonic};
use z30_engine::qso::QsoRecord;
use z30_engine::runtime::{self, AudioInput, AudioOutput, LogSink, RuntimeParts, WallClock};

struct Parts;
impl AudioInput for Parts {
    fn sample_rate(&self) -> u32 {
        6000
    }
    fn next_block(&mut self, t: Duration) -> Result<Option<AudioBlock>, String> {
        std::thread::sleep(t);
        Ok(None)
    }
}
impl AudioOutput for Parts {
    fn sample_rate(&self) -> u32 {
        6000
    }
    fn latency_sec(&self) -> f64 {
        0.0
    }
    fn play(&mut self, _s: Vec<f32>) -> Result<(), String> {
        Err("no output (test)".into())
    }
    fn stop(&mut self) {}
}
impl PttLine for Parts {
    fn set(&mut self, _keyed: bool) -> Result<PttAck, PttError> {
        Ok(PttAck::Confirmed)
    }
    fn describe(&self) -> String {
        "test line".into()
    }
}
impl WallClock for Parts {
    fn utc_now(&self) -> f64 {
        1.8e9
    }
    fn status(&self) -> String {
        "fixed clock (test)".into()
    }
}
impl LogSink for Parts {
    fn log(&mut self, _r: &QsoRecord) -> Result<(), String> {
        Ok(())
    }
}

#[test]
fn a_full_event_queue_keeps_the_newest_event() {
    let rt = runtime::start(
        Config::default(),
        RuntimeParts {
            input: Box::new(Parts),
            output: Box::new(Parts),
            rig: None,
            ptt: Box::new(Parts),
            wall: std::sync::Arc::new(Parts),
            mono: std::sync::Arc::new(SystemMonotonic::default()),
            log: Box::new(Parts),
            slot_tap: None,
            tx_unavailable: Some("no transmitter (test)".into()),
        },
    );
    // Each is refused with an event: the station has no callsign. The queue holds 256.
    for _ in 0..300 {
        rt.commands.send(Command::CallCq).unwrap();
    }
    let mut bad = Config::default();
    bad.audio.tx_level = 7.0;
    rt.commands.send(Command::UpdateConfig(Box::new(bad))).unwrap();
    // Not read until every command has been applied: the queue of 64 commands is empty by then.
    std::thread::sleep(Duration::from_millis(500));
    let events: Vec<Event> = rt.events.try_iter().collect();
    let _ = rt.shutdown();
    assert!(events.len() > 200, "only {} events: the queue was never full", events.len());
    assert!(matches!(events.last(), Some(Event::ConfigRejected(_))), "the newest event was dropped: {:?}", events.last());
}
