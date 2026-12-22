//! ADIF import: whatever the file holds, it neither panics nor turns into a contact that was not
//! made with z-30, and importing twice adds nothing.

use z30_engine::qso::{Provenance, QsoRecord, Sourced};
use z30_io::logbook::{parse_adif, to_adif, Logbook};
use z30_io::migrate::{import_adif, migrate_config, Report};

fn rec() -> QsoRecord {
    QsoRecord {
        call: "K1ABC".into(),
        grid: Some(Sourced::new("FN31".into(), Provenance::Received)),
        rst_sent: Some(Sourced::new(-14, Provenance::Sent)),
        rst_rcvd: Some(Sourced::new(-9, Provenance::Received)),
        start_utc: 1_790_000_010.0,
        end_utc: 1_790_000_184.0,
        dial_hz: Some(Sourced::new(14_076_000.0, Provenance::ReportedByRig)),
        tx_audio_hz: Some(1400.0),
        band: Some("20m".into()),
        my_call: "G4XYZ".into(),
        my_grid: Some("IO91".into()),
        tx_power_w: None,
        ap_assisted: false,
        comment: String::new(),
    }
}

#[test]
fn adif_with_a_character_counted_length_does_not_panic() {
    let t = "<EOH><CALL:5>K1ABC<NAME:4>José<QSO_DATE:8>20260901<TIME_ON:4>1200<EOR>";
    let r = parse_adif(t);
    assert_eq!(r.len(), 1);
    assert_eq!(r[0]["CALL"], "K1ABC");
    assert_eq!(r[0]["QSO_DATE"], "20260901", "the field after the short one");
}

#[test]
fn adif_with_an_absurd_length_does_not_panic() {
    let _ = parse_adif("<EOH><CALL:5>K1ABC<NAME:18446744073709551615>x<EOR>");
}

#[test]
fn importing_our_own_export_adds_no_duplicates() {
    let mut b = Logbook::in_memory().unwrap();
    b.insert(&rec()).unwrap();
    let mut r = Report::default();
    import_adif(&to_adif(&b.all().unwrap()), &mut b, &mut r);
    assert_eq!(b.all().unwrap().len(), 1, "{}", r.text());
}

#[test]
fn an_imported_ssb_contact_is_not_exported_as_a_z30_contact() {
    let mut b = Logbook::in_memory().unwrap();
    let mut r = Report::default();
    import_adif("<EOH><CALL:5>K1ABC<MODE:3>SSB<QSO_DATE:8>20260901<TIME_ON:4>1200<FREQ:6>14.250<COMMENT:9>nice chat<EOR>", &mut b, &mut r);
    let out = b.export_adif().unwrap();
    assert!(!out.contains("APP_Z30_MODE"), "{out}");
}

#[test]
fn a_legacy_grid_with_a_non_ascii_character_does_not_panic_the_first_start() {
    let d = std::env::temp_dir().join(format!("z30-zz-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(d.join("station_config.json"), r#"{"myCall":"G4XYZ","myGrid":"IO9é"}"#).unwrap();
    let (cfg, _) = migrate_config(&d);
    std::fs::remove_dir_all(&d).unwrap();
    assert_eq!(cfg.station.grid, "IO9é");
}

fn import(text: &str) -> (Vec<QsoRecord>, Report) {
    let mut b = Logbook::in_memory().unwrap();
    let mut r = Report::default();
    import_adif(text, &mut b, &mut r);
    (b.all().unwrap(), r)
}

const LEGACY_HEADER: &str = "z-30 log <PROGRAMID:4>z-30 <EOH>";

#[test]
fn our_own_and_the_legacy_export_are_accepted() {
    let (book, r) = import(&to_adif(&[rec()]));
    assert_eq!(book.len(), 1, "our own export: {}", r.text());
    let legacy = "<CALL:5>K1ABC<MODE:4>MFSK<SUBMODE:3>Z30<QSO_DATE:8>20260901<TIME_ON:4>1200<EOR>";
    let (book, r) = import(&format!("{LEGACY_HEADER}{legacy}"));
    assert_eq!(book.len(), 1, "the legacy export: {}", r.text());
    // A record that names no mode claims no other one.
    let (book, r) = import("<EOH><CALL:5>K1ABC<QSO_DATE:8>20260901<TIME_ON:4>1200<EOR>");
    assert_eq!(book.len(), 1, "no MODE: {}", r.text());
}

#[test]
fn a_skipped_mode_is_reported() {
    for (mode, fields) in [("SSB", "<MODE:3>SSB"), ("MFSK", "<MODE:4>MFSK<SUBMODE:3>JS8"), ("MFSK", "<MODE:4>MFSK")] {
        let (book, r) = import(&format!("<EOH><CALL:5>K1ABC{fields}<QSO_DATE:8>20260901<TIME_ON:4>1200<EOR>"));
        assert!(book.is_empty(), "{fields}");
        assert_eq!(r.log_skipped, [format!("K1ABC: mode {mode} is not z-30")]);
    }
}

#[test]
fn a_records_own_comment_is_kept_unless_the_legacy_app_wrote_it() {
    let record = "<CALL:5>K1ABC<QSO_DATE:8>20260901<TIME_ON:4>1200<COMMENT:9>nice chat<EOR>";
    assert_eq!(import(&format!("<EOH>{record}")).0[0].comment, "nice chat");
    assert!(import(&format!("{LEGACY_HEADER}{record}")).0[0].comment.contains("verify before uploading"));
}

#[test]
fn an_out_of_range_port_is_skipped_and_reported() {
    let d = std::env::temp_dir().join(format!("z30-port-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(
        d.join("station_config.json"),
        r#"{"myCall":"G4XYZ","catMethod":"Hamlib","catEnabled":true,"hamlibPort":70000,"watchdogCycles":4294967298}"#,
    )
    .unwrap();
    let (cfg, rep) = migrate_config(&d);
    std::fs::remove_dir_all(&d).unwrap();
    assert_eq!(cfg.rig.rigctld_port, 4532, "70000 became another port");
    assert_eq!(cfg.operating.watchdog_cycles, z30_engine::config::Config::default().operating.watchdog_cycles);
    let text = rep.text();
    assert!(text.contains("70000") && text.contains("4294967298"), "{text}");
}
