//! Drive health: is this disk dying, and is it safe to keep reading it?

use serde::Serialize;
use serde_json::Value;

use crate::bytes::{le16, slice, u8_at};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Verdict {
    Good,
    /// Works, but has signs of wear or damage. Image it before a long scan.
    Caution,
    /// Failing or predicted to fail. Copy it to an image first.
    Bad,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Attribute {
    pub id: u8,
    pub name: String,
    pub value: Option<u8>,
    pub worst: Option<u8>,
    pub threshold: Option<u8>,
    pub raw: u64,
    /// This attribute is a reason for the verdict.
    pub alarming: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Health {
    pub verdict: Verdict,
    /// "nvme", "ata" or "smartctl".
    pub source: &'static str,
    pub temperature: Option<i32>,
    pub power_on_hours: Option<u64>,
    pub power_cycles: Option<u64>,
    /// Endurance used, percent; may exceed 100.
    pub wear: Option<u32>,
    pub spare: Option<u32>,
    pub bytes_written: Option<u64>,
    pub bytes_read: Option<u64>,
    pub media_errors: Option<u64>,
    pub unsafe_shutdowns: Option<u64>,
    pub reallocated: Option<u64>,
    pub pending: Option<u64>,
    pub attributes: Vec<Attribute>,
}

impl Health {
    fn new(source: &'static str) -> Self {
        Self {
            verdict: Verdict::Good,
            source,
            temperature: None,
            power_on_hours: None,
            power_cycles: None,
            wear: None,
            spare: None,
            bytes_written: None,
            bytes_read: None,
            media_errors: None,
            unsafe_shutdowns: None,
            reallocated: None,
            pending: None,
            attributes: Vec::new(),
        }
    }
}

/// 128-bit counters are clamped: no drive has written 2^64 units.
fn u128_at(b: &[u8], off: usize) -> Option<u64> {
    let v = u128::from_le_bytes(slice(b, off, 16)?.try_into().ok()?);
    Some(v.min(u64::MAX as u128) as u64)
}

/// The NVMe "SMART / Health Information" log page (NVMe base spec, log 02h).
pub fn from_nvme(log: &[u8]) -> Option<Health> {
    let kelvin = le16(log, 1)?;
    if crate::bytes::is_zero(slice(log, 0, 192)?) {
        return None;
    }
    let mut h = Health::new("nvme");
    let warning = u8_at(log, 0)?;
    let (spare, threshold) = (u8_at(log, 3)?, u8_at(log, 4)?);
    h.temperature = (kelvin > 0).then(|| kelvin as i32 - 273);
    h.spare = Some(spare as u32);
    h.wear = Some(u8_at(log, 5)? as u32);
    // One data unit is 1000 sectors of 512 bytes.
    h.bytes_read = u128_at(log, 32).map(|v| v.saturating_mul(512_000));
    h.bytes_written = u128_at(log, 48).map(|v| v.saturating_mul(512_000));
    h.power_cycles = u128_at(log, 112);
    h.power_on_hours = u128_at(log, 128);
    h.unsafe_shutdowns = u128_at(log, 144);
    h.media_errors = u128_at(log, 160);
    // Bit 1 is only temperature; the others mean failing media or lost reliability.
    h.verdict = if warning & !0b10 != 0 {
        Verdict::Bad
    } else if h.media_errors > Some(0) || spare < threshold || h.wear >= Some(100) || warning != 0 {
        Verdict::Caution
    } else {
        Verdict::Good
    };
    Some(h)
}

fn ata_name(id: u8) -> &'static str {
    match id {
        1 => "Read error rate",
        2 => "Throughput performance",
        3 => "Spin-up time",
        4 => "Start/stop count",
        5 => "Reallocated sectors",
        7 => "Seek error rate",
        8 => "Seek time performance",
        9 => "Power-on hours",
        10 => "Spin retries",
        11 => "Recalibration retries",
        12 => "Power cycles",
        13 => "Soft read error rate",
        170 => "Reserved blocks available",
        171 => "Program failures",
        172 => "Erase failures",
        173 => "Average erase count",
        174 => "Unexpected power loss",
        175 => "Power-loss protection",
        177 => "Wear leveling count",
        179 => "Used reserved blocks",
        180 => "Unused reserved blocks",
        181 => "Program failures, total",
        182 => "Erase failures, total",
        183 => "Runtime bad blocks",
        184 => "End-to-end errors",
        187 => "Reported uncorrectable errors",
        188 => "Command timeouts",
        189 => "High fly writes",
        190 => "Airflow temperature",
        191 => "Shock events",
        192 => "Unsafe shutdowns",
        193 => "Load cycles",
        194 => "Temperature",
        195 => "ECC recovered",
        196 => "Reallocation events",
        197 => "Pending sectors",
        198 => "Uncorrectable sectors",
        199 => "Interface CRC errors",
        200 => "Write error rate",
        202 => "Lifetime used",
        220 => "Disk shift",
        222 => "Loaded hours",
        223 => "Load retries",
        226 => "Load-in time",
        231 => "SSD life left",
        232 => "Endurance remaining",
        233 => "Media wearout",
        235 => "Good block count",
        240 => "Head flying hours",
        241 => "Host writes",
        242 => "Host reads",
        254 => "Free-fall events",
        _ => "Vendor specific",
    }
}

/// Attributes whose non-zero raw value means damage on any drive.
const DAMAGE: &[u8] = &[5, 184, 187, 197, 198];

/// The 512-byte ATA SMART data sector: 30 entries of 12 bytes from offset 2.
pub fn from_ata(data: &[u8], thresholds: Option<&[u8]>, failing: bool) -> Option<Health> {
    let mut h = Health::new("ata");
    for i in 0..30 {
        let e = slice(data, 2 + i * 12, 12)?;
        let id = e[0];
        if id == 0 {
            continue;
        }
        let raw = u64::from_le_bytes([e[5], e[6], e[7], e[8], e[9], e[10], 0, 0]);
        let threshold = thresholds.and_then(|t| (0..30).find_map(|k| slice(t, 2 + k * 12, 12).filter(|x| x[0] == id).map(|x| x[1])));
        // Several vendors pack three 16-bit counters into error attributes;
        // the total is in the low word.
        let count = raw & 0xffff_ffff;
        let below = threshold.is_some_and(|t| t > 0 && e[3] <= t);
        let alarming = below || (DAMAGE.contains(&id) && count > 0);
        match id {
            5 => h.reallocated = Some(count),
            9 => h.power_on_hours = Some(count),
            12 => h.power_cycles = Some(count),
            190 | 194 => h.temperature = h.temperature.filter(|_| id == 190).or(Some((raw & 0xff) as i32)),
            197 => h.pending = Some(count),
            187 | 198 => h.media_errors = Some(h.media_errors.unwrap_or(0).max(count)),
            174 | 192 => h.unsafe_shutdowns = Some(count),
            _ => {}
        }
        h.attributes.push(Attribute { id, name: ata_name(id).into(), value: Some(e[3]), worst: Some(e[4]), threshold, raw, alarming });
    }
    if h.attributes.is_empty() {
        return None;
    }
    h.verdict = grade(&h, failing);
    Some(h)
}

fn grade(h: &Health, failing: bool) -> Verdict {
    let below = h.attributes.iter().any(|a| a.threshold.zip(a.value).is_some_and(|(t, v)| t > 0 && v <= t));
    if failing || below || h.pending >= Some(100) || h.reallocated >= Some(1000) {
        Verdict::Bad
    } else if h.attributes.iter().any(|a| a.alarming) || h.media_errors > Some(0) || h.wear >= Some(100) {
        Verdict::Caution
    } else {
        Verdict::Good
    }
}

/// `smartctl --json --all`.
pub fn from_smartctl(v: &Value) -> Option<Health> {
    let mut h = Health::new("smartctl");
    let num = |p: &str| v.pointer(p).and_then(Value::as_u64);
    let passed = v.pointer("/smart_status/passed").and_then(Value::as_bool);
    h.temperature = v.pointer("/temperature/current").and_then(Value::as_i64).map(|t| t as i32);
    h.power_on_hours = num("/power_on_time/hours");
    h.power_cycles = num("/power_cycle_count");
    if v.pointer("/nvme_smart_health_information_log").is_some() {
        let n = |k: &str| num(&format!("/nvme_smart_health_information_log/{k}"));
        h.wear = n("percentage_used").map(|x| x as u32);
        h.spare = n("available_spare").map(|x| x as u32);
        h.bytes_read = n("data_units_read").map(|x| x.saturating_mul(512_000));
        h.bytes_written = n("data_units_written").map(|x| x.saturating_mul(512_000));
        h.media_errors = n("media_errors");
        h.unsafe_shutdowns = n("unsafe_shutdowns");
    }
    for a in v.pointer("/ata_smart_attributes/table").and_then(Value::as_array).into_iter().flatten() {
        let g = |k: &str| a.get(k).and_then(Value::as_u64);
        let (Some(id), Some(raw)) = (g("id"), a.pointer("/raw/value").and_then(Value::as_u64)) else { continue };
        let id = id as u8;
        let count = raw & 0xffff_ffff;
        match id {
            5 => h.reallocated = Some(count),
            197 => h.pending = Some(count),
            187 | 198 => h.media_errors = Some(h.media_errors.unwrap_or(0).max(count)),
            _ => {}
        }
        let small = |k: &str| g(k).map(|x| x.min(255) as u8);
        h.attributes.push(Attribute {
            id,
            name: ata_name(id).into(),
            value: small("value"),
            worst: small("worst"),
            threshold: small("thresh"),
            raw,
            alarming: DAMAGE.contains(&id) && count > 0,
        });
    }
    if passed.is_none() && h.temperature.is_none() && h.attributes.is_empty() && h.wear.is_none() {
        return None;
    }
    h.verdict = grade(&h, passed == Some(false));
    Some(h)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nvme_log() {
        let mut l = [0u8; 512];
        l[1..3].copy_from_slice(&(273u16 + 41).to_le_bytes());
        l[3] = 100;
        l[4] = 10;
        l[5] = 7;
        l[48] = 2;
        l[128] = 200;
        let h = from_nvme(&l).unwrap();
        assert_eq!((h.temperature, h.wear, h.bytes_written, h.power_on_hours), (Some(41), Some(7), Some(1_024_000), Some(200)));
        assert_eq!(h.verdict, Verdict::Good);
        l[160] = 3;
        assert_eq!(from_nvme(&l).unwrap().verdict, Verdict::Caution);
        l[0] = 4;
        assert_eq!(from_nvme(&l).unwrap().verdict, Verdict::Bad);
        assert!(from_nvme(&[0; 512]).is_none());
        assert!(from_nvme(&[0; 3]).is_none());
    }

    #[test]
    fn ata_pending_sectors_raise_caution() {
        let mut d = [0u8; 512];
        d[2..14].copy_from_slice(&[9, 0, 0, 90, 90, 0x10, 0x27, 0, 0, 0, 0, 0]);
        assert_eq!(from_ata(&d, None, false).unwrap().verdict, Verdict::Good);
        d[14..26].copy_from_slice(&[197, 0, 0, 100, 100, 8, 0, 0, 0, 0, 0, 0]);
        let h = from_ata(&d, None, false).unwrap();
        assert_eq!((h.power_on_hours, h.pending, h.verdict), (Some(10_000), Some(8), Verdict::Caution));
        assert_eq!(from_ata(&d, None, true).unwrap().verdict, Verdict::Bad);
    }
}
