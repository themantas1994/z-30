//! What is logged is the contact the transmitted message completed: the operator and the decoder
//! can both move the sequencer while a frame is on the air. Driven through `Engine`, as the
//! runtime drives it.
#![allow(clippy::field_reassign_with_default)]
use z30_dsp::ldpc::DecodeMethod;
use z30_dsp::slot::{Decode, SlotReport};
use z30_engine::api::{Command, Event, TxOutcome};
use z30_engine::bandplan::{LicenseClass, Region};
use z30_engine::config::{Config, PttConfig, TxSlot};
use z30_engine::engine::Engine;
use z30_engine::qso::{QsoNote, Sequencer};
use z30_engine::slots::slot_start;
use z30_protocol::codec::{Callsign, Message};
fn decode(text: &str, snr: Option<f64>) -> Decode {
    let m = Message::parse(text).unwrap();
    let enc = m.encode().unwrap();
    Decode {
        message: z30_protocol::codec::unpack_info(&enc.info).unwrap(),
        info: enc.info,
        snr_db: snr,
        dt_sec: 0.1,
        freq_hz: 1200.0,
        drift_hz: 0.0,
        sync: 5.0,
        iterations: 3,
        method: DecodeMethod::BeliefPropagation(1),
        ap_type: 0,
        pass: 1,
    }
}

const S0: i64 = 59_666_801; // odd: their slot; we transmit in even slots
fn engine() -> Engine {
    let mut c = Config::default();
    c.station.callsign = "G4XYZ".into();
    c.station.grid = "IO91wm".into();
    c.station.region = Some(Region::IaruR1);
    c.station.license_class = Some(LicenseClass::Full);
    c.ptt = PttConfig::Vox;
    c.audio.tx_level = 0.5;
    c.operating.dial_hz = Some(14_076_000);
    c.operating.tx_audio_hz = 1500.0;
    c.operating.tx_slot = TxSlot::Even;
    Engine::new(c)
}
fn rep(t: &str) -> SlotReport {
    SlotReport { decodes: vec![decode(t, Some(-10.0))], ..Default::default() }
}
fn hear(e: &mut Engine, slot: i64, t: &str) {
    e.on_slot_report(slot, &rep(t), slot_start(slot) + 27.0, 0);
}
fn sent(e: &mut Engine, slot: i64) -> String {
    let p = e.plan_tx(slot, 0).expect("plan");
    e.tx_started(&p);
    let t = p.text().to_string();
    e.tx_finished(slot, &TxOutcome::Complete, 0);
    t
}
fn completed(e: &mut Engine) -> usize {
    e.take_events().iter().filter(|x| matches!(x, Event::ContactComplete(_))).count()
}

/// Decode of slot S0+2 finishes after the plan for S0+3 was made (decoder slower than 3.9 s).
#[test]
fn late_decode_during_tx_must_not_log_an_rr73_that_was_never_sent() {
    let mut e = engine();
    e.apply(Command::CallCq, 0);
    hear(&mut e, S0, "G4XYZ K1ABC FN31");
    assert_eq!(sent(&mut e, S0 + 1), "K1ABC G4XYZ -10");
    let p = e.plan_tx(S0 + 3, 0).unwrap();
    assert_eq!(p.text(), "K1ABC G4XYZ -10");
    e.tx_started(&p);
    hear(&mut e, S0 + 2, "G4XYZ K1ABC -08"); // late report: their roger report
    e.tx_finished(S0 + 3, &TxOutcome::Complete, 0);
    assert_eq!(completed(&mut e), 0, "logged after sending only the report; RR73 was never sent");
    assert_eq!(e.plan_tx(S0 + 5, 0).map(|p| p.text().to_string()).as_deref(), Some("K1ABC G4XYZ RR73"));
}

/// Operator clicks Call CQ while the closing 73 is on the air.
#[test]
fn call_cq_during_the_final_73_must_not_lose_the_contact() {
    let mut e = engine();
    hear(&mut e, S0, "CQ K1ABC FN31");
    let id = e.snapshot(0).decodes[0].id;
    e.apply(Command::Answer(id), 0);
    assert_eq!(sent(&mut e, S0 + 1), "K1ABC G4XYZ IO91");
    hear(&mut e, S0 + 2, "G4XYZ K1ABC -08");
    assert_eq!(sent(&mut e, S0 + 3), "K1ABC G4XYZ -10");
    hear(&mut e, S0 + 4, "G4XYZ K1ABC RR73");
    let p = e.plan_tx(S0 + 5, 0).unwrap();
    assert_eq!(p.text(), "K1ABC G4XYZ 73");
    e.tx_started(&p);
    e.apply(Command::CallCq, 0);
    e.tx_finished(S0 + 5, &TxOutcome::Complete, 0);
    assert_eq!(completed(&mut e), 1, "the 73 went out whole and the contact was not logged");
}

/// Our RR73 was cut 20 ms short (Partial), they decoded it anyway and signed.
#[test]
fn a_73_received_while_sending_rr73_completes_the_contact() {
    let mut s = Sequencer::new(Callsign::new("G4XYZ").unwrap(), "IO91", 6);
    s.call_cq().unwrap();
    s.on_decodes(&[decode("G4XYZ K1ABC FN31", Some(-9.0))], S0);
    s.on_transmitted(S0 + 1);
    s.on_decodes(&[decode("G4XYZ K1ABC -08", Some(-9.0))], S0 + 2);
    assert_eq!(s.next_message().unwrap().to_string(), "K1ABC G4XYZ RR73");
    let n = s.on_decodes(&[decode("G4XYZ K1ABC 73", Some(-9.0))], S0 + 4);
    assert!(n.iter().any(|n| matches!(n, QsoNote::Complete(_))), "both sides signed and nothing was logged: {n:?}");
}

#[test]
fn a_repeat_with_a_measured_snr_unsticks_a_reply_that_had_none() {
    let mut s = Sequencer::new(Callsign::new("G4XYZ").unwrap(), "IO91", 6);
    s.call_cq().unwrap();
    s.on_decodes(&[decode("G4XYZ K1ABC FN31", None)], S0);
    assert_eq!(s.next_message(), None);
    s.on_decodes(&[decode("G4XYZ K1ABC FN31", Some(-9.0))], S0 + 2);
    assert_eq!(s.next_message().map(|m| m.to_string()).as_deref(), Some("K1ABC G4XYZ -09"));
}

#[test]
fn a_contact_is_logged_once_when_the_73_arrives_during_our_rr73() {
    let mut e = engine();
    e.apply(Command::CallCq, 0);
    hear(&mut e, S0, "G4XYZ K1ABC FN31");
    sent(&mut e, S0 + 1);
    hear(&mut e, S0 + 2, "G4XYZ K1ABC -08");
    let p = e.plan_tx(S0 + 3, 0).unwrap();
    assert_eq!(p.text(), "K1ABC G4XYZ RR73");
    e.tx_started(&p);
    hear(&mut e, S0 + 2, "G4XYZ K1ABC 73");
    e.tx_finished(S0 + 3, &TxOutcome::Complete, 0);
    assert_eq!(completed(&mut e), 1);
}

/// With auto-log off the contact used to vanish without a word.
#[test]
fn with_auto_log_off_a_completed_contact_is_still_announced() {
    let mut e = engine();
    let mut c = (**e.config()).clone();
    c.operating.auto_log = false;
    e.apply(Command::UpdateConfig(Box::new(c)), 0);
    e.apply(Command::CallCq, 0);
    hear(&mut e, S0, "G4XYZ K1ABC FN31");
    sent(&mut e, S0 + 1);
    hear(&mut e, S0 + 2, "G4XYZ K1ABC -08");
    sent(&mut e, S0 + 3);
    let events = e.take_events();
    let announced: Vec<_> =
        events.iter().filter_map(|x| if let Event::ContactNotLogged(r) = x { Some(r.call.as_str()) } else { None }).collect();
    assert_eq!(announced, ["K1ABC"]);
    assert!(!events.iter().any(|x| matches!(x, Event::ContactComplete(_))), "{events:?}");
}

/// A second contact answered from the same decoded CQ starts at the same UTC as the first.
#[test]
fn a_station_worked_again_from_the_same_cq_row_is_logged_again() {
    let mut e = engine();
    hear(&mut e, S0, "CQ K1ABC FN31");
    let id = e.snapshot(0).decodes[0].id;
    for n in [0, 6] {
        e.apply(Command::Answer(id), 0);
        assert_eq!(sent(&mut e, S0 + n + 1), "K1ABC G4XYZ IO91");
        hear(&mut e, S0 + n + 2, "G4XYZ K1ABC -08");
        assert_eq!(sent(&mut e, S0 + n + 3), "K1ABC G4XYZ -10");
        hear(&mut e, S0 + n + 4, "G4XYZ K1ABC RR73");
        assert_eq!(sent(&mut e, S0 + n + 5), "K1ABC G4XYZ 73");
        assert_eq!(completed(&mut e), 1, "contact {n}");
    }
}
