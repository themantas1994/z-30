//! Configuration model. Persisted as TOML by `z30-io`; validated here.
//!
//! Protocol constants are not configuration (they live in `z30-protocol`); safety limits are
//! not configuration either (compile-time constants in `ptt.rs`), so nothing here can raise
//! them at runtime.

use crate::bandplan::{LicenseClass, Region};
use crate::runtime::{clamp_poll_interval_ms, MAX_POLL_INTERVAL_MS, MIN_POLL_INTERVAL_MS};
use serde::{Deserialize, Deserializer, Serialize};

/// Which slots this station transmits in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum TxSlot {
    /// Slots starting at second 0 of the minute.
    #[default]
    Even,
    /// Slots starting at second 30.
    Odd,
}

impl TxSlot {
    /// Whether slot `n` (seconds since epoch / 30) is ours.
    pub fn matches(self, slot: i64) -> bool {
        (slot.rem_euclid(2) == 0) == (self == TxSlot::Even)
    }
}

/// Station identity and licence. The default is unconfigured, which the gate refuses.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct StationConfig {
    /// Operator callsign. Empty = unconfigured (transmit refused).
    pub callsign: String,
    /// Maidenhead locator (4 or 6 characters). v1 transmits its 4-character square, and only if
    /// that square is in the v1 grid table.
    pub grid: String,
    /// Regulatory region. None = transmit refused.
    pub region: Option<Region>,
    /// Licence class. None = transmit refused.
    pub license_class: Option<LicenseClass>,
    /// The power the operator has SET on the radio, W. Configuration, never displayed or logged
    /// as a measurement (audit M13).
    pub configured_tx_power_w: Option<f64>,
}

/// How PTT is keyed.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(tag = "method", rename_all = "snake_case")]
pub enum PttConfig {
    /// Not configured: transmit refused.
    #[default]
    None,
    /// The radio keys on audio. Nothing to verify; the audio carrier is the key.
    Vox,
    /// CAT via rigctld (`T 1` / `T 0`).
    Cat,
    /// A serial control line.
    Serial {
        /// Port name.
        port: String,
        /// `rts` or `dtr`.
        line: SerialLine,
        /// Whether asserting the line keys (active high) or releasing it does.
        active_high: bool,
    },
    /// C-Media CM108/CM119 GPIO over HID.
    Cm108 {
        /// HID device path (empty = first CM108 found).
        device: String,
        /// GPIO number (1-8).
        pin: u8,
        /// Polarity.
        active_high: bool,
    },
}

/// RTS or DTR.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SerialLine {
    /// Request To Send.
    Rts,
    /// Data Terminal Ready.
    Dtr,
}

/// Rig control.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RigConfig {
    /// rigctld host; empty = no CAT (dial unverified, readback check does not apply).
    pub rigctld_host: String,
    /// rigctld port.
    pub rigctld_port: u16,
    /// Poll interval, ms, within `MIN_POLL_INTERVAL_MS..=MAX_POLL_INTERVAL_MS`. A value outside
    /// that range in a configuration file is brought to the nearer bound when it is read, as the
    /// rig thread would; `Config::validate` refuses one set any other way.
    #[serde(deserialize_with = "poll_interval_within_bounds")]
    pub poll_interval_ms: u64,
}

fn poll_interval_within_bounds<'de, D: Deserializer<'de>>(d: D) -> Result<u64, D::Error> {
    u64::deserialize(d).map(clamp_poll_interval_ms)
}

impl Default for RigConfig {
    fn default() -> Self {
        RigConfig { rigctld_host: String::new(), rigctld_port: 4532, poll_interval_ms: crate::rig::DEFAULT_POLL_INTERVAL_MS }
    }
}

/// Audio devices.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct AudioConfig {
    /// Input device name (None = system default).
    pub input_device: Option<String>,
    /// Output device name (None = system default).
    pub output_device: Option<String>,
    /// TX drive level, 0..1 of full scale.
    pub tx_level: f32,
}

/// Operating frequencies and sequencing.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct OperatingConfig {
    /// Dial frequency, Hz (USB), as the operator set it. None = not set: the gate refuses to
    /// transmit (the emission cannot be placed) and a contact logs no frequency unless the radio
    /// reports one. There is no default: a default dial was logged as the contact's frequency,
    /// labelled "commanded", on stations with no rig control (post-remediation audit, N-05).
    pub dial_hz: Option<u64>,
    /// Receive tone-0 audio frequency, Hz (the "worked" frequency AP gates on).
    pub rx_audio_hz: f64,
    /// Transmit tone-0 audio frequency, Hz.
    pub tx_audio_hz: f64,
    /// Our transmit slot parity.
    pub tx_slot: TxSlot,
    /// Advance the QSO automatically.
    pub auto_sequence: bool,
    /// Stop transmitting after this many consecutive transmissions without progress.
    pub watchdog_cycles: u32,
    /// Log a completed QSO automatically (only received/measured fields; see `qso.rs`).
    pub auto_log: bool,
}

impl Default for OperatingConfig {
    fn default() -> Self {
        OperatingConfig {
            dial_hz: None,
            rx_audio_hz: 1250.0,
            tx_audio_hz: 1250.0,
            tx_slot: TxSlot::Even,
            auto_sequence: true,
            watchdog_cycles: 6,
            auto_log: true,
        }
    }
}

/// Receiver tuning (advanced).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ReceiverConfig {
    /// Lowest audio frequency searched.
    pub band_lo_hz: f64,
    /// Highest audio frequency searched.
    pub band_hi_hz: f64,
    /// Candidates per pass.
    pub max_candidates: usize,
    /// Decode passes (1 = no SIC).
    pub passes: u8,
    /// Drift search, Hz across the frame.
    pub max_drift_hz: f64,
    /// A priori decoding. Off by default: every hypothesis is another 2^-14 roll of the CRC.
    pub ap_enabled: bool,
}

impl Default for ReceiverConfig {
    fn default() -> Self {
        let d = z30_dsp::slot::RxConfig::default();
        ReceiverConfig {
            band_lo_hz: d.band_lo_hz,
            band_hi_hz: d.band_hi_hz,
            max_candidates: d.max_candidates,
            passes: d.passes,
            max_drift_hz: d.max_drift_hz,
            ap_enabled: false,
        }
    }
}

impl ReceiverConfig {
    /// The settings no decoder can use, each named with its range: an inverted band panicked the
    /// decoder every slot, and a huge drift search never ends.
    pub fn problems(&self) -> Vec<String> {
        let mut bad = Vec::new();
        let (lo, hi) = (self.band_lo_hz, self.band_hi_hz);
        if !((0.0..=3000.0).contains(&lo) && (0.0..=3000.0).contains(&hi) && hi - lo >= 50.0) {
            bad.push(format!("[receiver] band_lo_hz {lo} to band_hi_hz {hi} is not a band of at least 50 Hz within 0..=3000"));
        }
        if !(1..=500).contains(&self.max_candidates) {
            bad.push(format!("[receiver] max_candidates {} is outside 1..=500", self.max_candidates));
        }
        if !(1..=3).contains(&self.passes) {
            bad.push(format!("[receiver] passes {} is outside 1..=3", self.passes));
        }
        if !(0.0..=8.0).contains(&self.max_drift_hz) {
            bad.push(format!("[receiver] max_drift_hz {} is outside 0..=8", self.max_drift_hz));
        }
        bad
    }
}

/// Everything.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Config {
    /// Identity and licence.
    pub station: StationConfig,
    /// Frequencies and sequencing.
    pub operating: OperatingConfig,
    /// Keying.
    pub ptt: PttConfig,
    /// CAT.
    pub rig: RigConfig,
    /// Audio.
    pub audio: AudioConfig,
    /// Receiver.
    pub receiver: ReceiverConfig,
}

impl Config {
    /// Why this configuration cannot be applied, if it cannot: a value no setting can mean. What
    /// the transmit gate refuses (no callsign, no PTT method, a zero level, ...) is not refused
    /// here: an unconfigured station is a valid configuration that cannot transmit.
    pub fn validate(&self) -> Result<(), String> {
        let mut bad = Vec::new();
        let poll = self.rig.poll_interval_ms;
        if !(MIN_POLL_INTERVAL_MS..=MAX_POLL_INTERVAL_MS).contains(&poll) {
            bad.push(format!("[rig] poll_interval_ms {poll} is outside {MIN_POLL_INTERVAL_MS}..={MAX_POLL_INTERVAL_MS}"));
        }
        let level = self.audio.tx_level;
        if !(0.0..=1.0).contains(&level) {
            bad.push(format!("[audio] tx_level {level} is not between 0 and 1 of full scale"));
        }
        for (name, hz) in [("rx_audio_hz", self.operating.rx_audio_hz), ("tx_audio_hz", self.operating.tx_audio_hz)] {
            if !hz.is_finite() {
                bad.push(format!("[operating] {name} {hz} is not a frequency"));
            }
        }
        if let Some(w) = self.station.configured_tx_power_w.filter(|w| !(w.is_finite() && *w > 0.0)) {
            bad.push(format!("[station] configured_tx_power_w {w} is not a power"));
        }
        bad.extend(self.receiver.problems());
        if bad.is_empty() {
            Ok(())
        } else {
            Err(bad.join("; "))
        }
    }

    /// The receiver configuration for `decode_slot`.
    pub fn rx_config(&self) -> z30_dsp::slot::RxConfig {
        z30_dsp::slot::RxConfig {
            band_lo_hz: self.receiver.band_lo_hz,
            band_hi_hz: self.receiver.band_hi_hz,
            max_candidates: self.receiver.max_candidates,
            passes: self.receiver.passes,
            max_drift_hz: self.receiver.max_drift_hz,
            ..Default::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_installation_is_unconfigured_and_cannot_transmit() {
        // Audit C-04: the legacy bundle shipped the real station W1AW as its default callsign.
        // A new vNext installation has no callsign, region, licence class or PTT method, and
        // the gate refuses every one of those (tests/safety.rs g1/g2/h1).
        let c = Config::default();
        assert_eq!(c.station.callsign, "");
        assert_eq!(c.station.region, None);
        assert_eq!(c.station.license_class, None);
        assert_eq!(c.ptt, PttConfig::None);
        assert_eq!(c.station.configured_tx_power_w, None);
        assert!(!c.receiver.ap_enabled);
        // No dial either (N-05): a default frequency is not the station's frequency.
        assert_eq!(c.operating.dial_hz, None);
        // And no transmit level (N-09): the gate refuses 0.
        assert_eq!(c.audio.tx_level, 0.0);
    }

    fn with(set: impl Fn(&mut ReceiverConfig)) -> Result<(), String> {
        let mut c = Config::default();
        set(&mut c.receiver);
        c.validate()
    }

    #[test]
    fn receiver_settings_no_decoder_can_use_are_refused() {
        for (lo, hi) in [(2000.0, 500.0), (1000.0, 1049.0), (-1.0, 2800.0), (200.0, 3001.0), (f64::NAN, 2800.0), (200.0, f64::NAN)] {
            let e = with(|r| (r.band_lo_hz, r.band_hi_hz) = (lo, hi)).unwrap_err();
            assert!(e.contains("[receiver] band_lo_hz") && e.contains("band_hi_hz"), "{lo}..{hi}: {e}");
        }
        for v in [-0.1, 8.1, 1e9, f64::INFINITY, f64::NAN] {
            let e = with(|r| r.max_drift_hz = v).unwrap_err();
            assert!(e.contains("[receiver] max_drift_hz"), "{e}");
        }
        for v in [0, 4, 5] {
            let e = with(|r| r.passes = v).unwrap_err();
            assert!(e.contains(&format!("[receiver] passes {v} is outside 1..=3")), "{e}");
        }
        for v in [0, 501] {
            let e = with(|r| r.max_candidates = v).unwrap_err();
            assert!(e.contains("[receiver] max_candidates"), "{e}");
        }
    }

    #[test]
    fn the_defaults_and_both_ends_of_each_receiver_range_are_accepted() {
        assert_eq!(Config::default().validate(), Ok(()));
        for (lo, hi, drift, passes, candidates) in [(0.0, 3000.0, 0.0, 1, 1), (1000.0, 1050.0, 8.0, 3, 500)] {
            let set = |r: &mut ReceiverConfig| {
                *r = ReceiverConfig {
                    band_lo_hz: lo,
                    band_hi_hz: hi,
                    max_drift_hz: drift,
                    passes,
                    max_candidates: candidates,
                    ap_enabled: false,
                }
            };
            assert_eq!(with(set), Ok(()));
        }
    }
}
