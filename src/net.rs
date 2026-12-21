//! Network counter sampling and rate calculation.
//!
//! Win32 access is limited to [`read_interfaces`]. Filtering, counter-delta
//! handling, selection labels and formatting are pure and unit-tested.

use crate::config::{InterfaceSelection, RateUnit};
use std::collections::HashMap;
use std::time::Duration;
use windows_sys::Win32::NetworkManagement::IpHelper::{
    FreeMibTable, GetIfTable2, IF_TYPE_SOFTWARE_LOOPBACK, IF_TYPE_TUNNEL, MIB_IF_ROW2,
    MIB_IF_TABLE2,
};
use windows_sys::Win32::NetworkManagement::Ndis::IfOperStatusUp;

pub const MAX_SAMPLE_GAP: Duration = Duration::from_secs(10);
const MIN_SAMPLE_GAP: Duration = Duration::from_millis(20);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InterfaceRow {
    pub guid: String,
    pub alias: String,
    pub description: String,
    pub oper_up: bool,
    /// HardwareInterface bit from MIB_IF_ROW2.InterfaceAndOperStatusFlags.
    pub hardware: bool,
    pub filter: bool,
    pub loopback: bool,
    pub tunnel: bool,
    pub not_media_connected: bool,
    pub endpoint: bool,
    pub in_octets: u64,
    pub out_octets: u64,
}

impl InterfaceRow {
    /// Interface included in the automatic total. Tunnel/VPN and virtual
    /// interfaces are deliberately excluded to avoid double counting.
    pub fn auto_candidate(&self) -> bool {
        self.oper_up
            && self.hardware
            && !self.filter
            && !self.loopback
            && !self.tunnel
            && !self.endpoint
            && !self.not_media_connected
    }

    /// Interfaces offered in the manual-selection submenu. This includes
    /// virtual/tunnel interfaces on purpose: a user may want to watch a VPN.
    pub fn menu_candidate(&self) -> bool {
        !self.filter && !self.loopback && !self.alias.is_empty()
    }

    pub fn display_name(&self) -> String {
        if !self.alias.is_empty() {
            self.alias.clone()
        } else if !self.description.is_empty() {
            self.description.clone()
        } else {
            self.guid.clone()
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Rates {
    /// Received bytes per second (download).
    pub down: f64,
    /// Sent bytes per second (upload).
    pub up: f64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct RateResult {
    pub rates: Rates,
    /// Bytes received during this valid measurement interval.
    pub down_bytes: u64,
    /// Bytes sent during this valid measurement interval.
    pub up_bytes: u64,
    pub auto_interface_count: usize,
    pub manual_interface_found: bool,
}

#[derive(Debug, Clone, Copy, Default)]
struct Counters {
    in_octets: u64,
    out_octets: u64,
}

/// Pure counter-delta calculator. The caller supplies a monotonic timestamp.
#[derive(Debug, Default)]
pub struct RateCalculator {
    previous: HashMap<String, Counters>,
    last_at: Option<Duration>,
    last_selection: Option<InterfaceSelection>,
}

impl RateCalculator {
    pub fn reset_baseline(&mut self) {
        self.previous.clear();
        self.last_at = None;
        self.last_selection = None;
    }

    pub fn update(
        &mut self,
        rows: &[InterfaceRow],
        selection: &InterfaceSelection,
        now: Duration,
    ) -> RateResult {
        let selected: Vec<&InterfaceRow> = match selection {
            InterfaceSelection::Auto => rows.iter().filter(|row| row.auto_candidate()).collect(),
            InterfaceSelection::Manual { guid } => {
                rows.iter().filter(|row| &row.guid == guid).collect()
            }
        };

        let auto_interface_count = rows.iter().filter(|row| row.auto_candidate()).count();
        let manual_interface_found = match selection {
            InterfaceSelection::Auto => true,
            InterfaceSelection::Manual { guid } => rows.iter().any(|row| &row.guid == guid),
        };

        let selection_changed = self.last_selection.as_ref() != Some(selection);
        let elapsed = self.last_at.and_then(|last| now.checked_sub(last));
        let usable_elapsed = if selection_changed {
            None
        } else {
            elapsed.filter(|dt| *dt >= MIN_SAMPLE_GAP && *dt <= MAX_SAMPLE_GAP)
        };

        let mut in_delta: u128 = 0;
        let mut out_delta: u128 = 0;
        if usable_elapsed.is_some() {
            for row in &selected {
                let Some(previous) = self.previous.get(&row.guid) else {
                    continue;
                };
                // A decreasing counter means the adapter was reinitialized.
                // Skip this interval for that adapter and re-baseline below.
                if row.in_octets >= previous.in_octets {
                    in_delta += (row.in_octets - previous.in_octets) as u128;
                }
                if row.out_octets >= previous.out_octets {
                    out_delta += (row.out_octets - previous.out_octets) as u128;
                }
            }
        }

        let rates = match usable_elapsed {
            Some(dt) if dt.as_secs_f64() > 0.0 => Rates {
                down: in_delta as f64 / dt.as_secs_f64(),
                up: out_delta as f64 / dt.as_secs_f64(),
            },
            _ => Rates::default(),
        };

        // Only the current selection is retained. Returning to a previously
        // selected adapter therefore starts with a fresh baseline instead of
        // charging its traffic during the whole time it was unselected.
        self.previous = selected
            .iter()
            .map(|row| {
                (
                    row.guid.clone(),
                    Counters {
                        in_octets: row.in_octets,
                        out_octets: row.out_octets,
                    },
                )
            })
            .collect();
        self.last_at = Some(now);
        self.last_selection = Some(selection.clone());

        RateResult {
            rates,
            down_bytes: in_delta.min(u64::MAX as u128) as u64,
            up_bytes: out_delta.min(u64::MAX as u128) as u64,
            auto_interface_count,
            manual_interface_found,
        }
    }
}

pub fn selection_label(selection: &InterfaceSelection, rows: &[InterfaceRow]) -> String {
    match selection {
        InterfaceSelection::Auto => {
            let count = rows.iter().filter(|row| row.auto_candidate()).count();
            if count == 0 {
                "自动选择 · 未发现活动物理网卡".to_string()
            } else {
                format!("自动选择 · {count} 张物理网卡")
            }
        }
        InterfaceSelection::Manual { guid } => rows
            .iter()
            .find(|row| &row.guid == guid)
            .map(InterfaceRow::display_name)
            .unwrap_or_else(|| "手动选择的网卡当前不可用".to_string()),
    }
}

/// Sorted list for the manual interface submenu.
pub fn menu_interfaces(rows: &[InterfaceRow]) -> Vec<&InterfaceRow> {
    let mut list: Vec<&InterfaceRow> = rows.iter().filter(|row| row.menu_candidate()).collect();
    list.sort_by_key(|a| a.display_name().to_lowercase());
    list
}

const BYTE_RATE_UNITS: [&str; 5] = ["B/s", "KB/s", "MB/s", "GB/s", "TB/s"];
const BIT_RATE_UNITS: [&str; 5] = ["bps", "Kbps", "Mbps", "Gbps", "Tbps"];

#[derive(Debug, Clone, Copy, PartialEq)]
struct ScaledDisplay<'a> {
    /// The numeric value after display rounding, in `unit`.
    value: f64,
    unit_index: usize,
    unit: &'a str,
}

/// Pick the display unit and numeric value using the same rounding/promotion
/// rules as the text formatter. Rounding across a unit boundary promotes to the
/// next unit (for example 1023.99 KB/s becomes 1.0 MB/s).
fn scaled_display<'a>(value: f64, base: f64, units: &'a [&'a str]) -> Option<ScaledDisplay<'a>> {
    if !value.is_finite() || value <= 0.0 || units.is_empty() {
        return None;
    }

    let mut value = value;
    let mut index = 0usize;
    while value >= base && index + 1 < units.len() {
        value /= base;
        index += 1;
    }

    if index == 0 {
        let rounded = value.round();
        if rounded < base {
            return Some(ScaledDisplay {
                value: rounded,
                unit_index: 0,
                unit: units[0],
            });
        }
        value = rounded / base;
        index = 1;
    }

    let mut tenths = (value * 10.0).round() / 10.0;
    if tenths >= base && index + 1 < units.len() {
        value /= base;
        index += 1;
        tenths = (value * 10.0).round() / 10.0;
    }

    if tenths < 100.0 {
        return Some(ScaledDisplay {
            value: tenths,
            unit_index: index,
            unit: units[index],
        });
    }

    let rounded = value.round();
    if rounded >= base && index + 1 < units.len() {
        Some(ScaledDisplay {
            value: rounded / base,
            unit_index: index + 1,
            unit: units[index + 1],
        })
    } else {
        Some(ScaledDisplay {
            value: rounded,
            unit_index: index,
            unit: units[index],
        })
    }
}

/// Scale `value` by `base` and format with one decimal below 100, then as a
/// rounded integer.
fn format_scaled(value: f64, base: f64, units: &[&str]) -> String {
    let Some(display) = scaled_display(value, base, units) else {
        return format!("0 {}", units.first().copied().unwrap_or(""));
    };
    if display.unit_index == 0 || display.value >= 100.0 {
        format!("{:.0} {}", display.value, display.unit)
    } else {
        format!("{:.1} {}", display.value, display.unit)
    }
}

/// Format a byte rate. Byte units use binary prefixes (1024); bit units use
/// decimal prefixes (1000), matching how network link rates are normally shown.
pub fn format_rate(bytes_per_sec: f64, unit: RateUnit) -> String {
    match unit {
        RateUnit::BytesPerSecond => format_scaled(bytes_per_sec, 1024.0, &BYTE_RATE_UNITS),
        RateUnit::BitsPerSecond => format_scaled(bytes_per_sec * 8.0, 1000.0, &BIT_RATE_UNITS),
    }
}

/// Largest Y-axis value rounded up to one significant digit. For example:
/// 5.8 → 6, 58 → 60, 585 → 600. Single-digit odd maxima are raised to the next
/// even integer so that the midpoint label is also an integer.
fn nice_axis_max(value: f64) -> f64 {
    if !value.is_finite() || value <= 0.0 {
        return 0.0;
    }
    let value = value.max(1.0);
    let exponent = value.log10().floor() as i32;
    let scale = 10f64.powi(exponent);
    let mut leading = (value / scale).floor();
    if value - leading * scale > scale * 1e-9 {
        leading += 1.0;
    }
    let mut max = if leading >= 10.0 {
        scale * 10.0
    } else {
        leading * scale
    };
    if max < 10.0 && (max.round() as i64) % 2 == 1 {
        max += 1.0;
    }
    max
}

#[derive(Debug, Clone, PartialEq)]
pub struct RateAxis {
    pub top: String,
    pub middle: String,
    /// The rounded-up upper bound in the display unit shown by the peak caption.
    pub max: f64,
    /// Bytes per second represented by one numeric unit on this axis.
    pub bytes_per_second_per_unit: f64,
}

impl RateAxis {
    /// Fraction of the rounded Y-axis range occupied by `bytes_per_sec`.
    /// Plot data must use this mapping, not `value / peak`, because the top
    /// tick is deliberately larger than the peak (e.g. peak 580 → top 600).
    pub fn fraction(&self, bytes_per_sec: f64) -> f64 {
        if !bytes_per_sec.is_finite()
            || bytes_per_sec <= 0.0
            || self.max <= 0.0
            || self.bytes_per_second_per_unit <= 0.0
        {
            return 0.0;
        }
        ((bytes_per_sec / self.bytes_per_second_per_unit) / self.max).clamp(0.0, 1.0)
    }
}

/// Numeric-only Y-axis labels for the 60-second chart, in the same display unit
/// as `format_rate(peak, unit)`. The unit itself is shown by the peak caption.
pub fn rate_axis(peak_bytes_per_sec: f64, unit: RateUnit) -> RateAxis {
    let display = match unit {
        RateUnit::BytesPerSecond => scaled_display(peak_bytes_per_sec, 1024.0, &BYTE_RATE_UNITS),
        RateUnit::BitsPerSecond => {
            scaled_display(peak_bytes_per_sec * 8.0, 1000.0, &BIT_RATE_UNITS)
        }
    };
    let Some(display) = display else {
        return RateAxis {
            top: "0".to_string(),
            middle: "0".to_string(),
            max: 0.0,
            bytes_per_second_per_unit: 1.0,
        };
    };
    let max = nice_axis_max(display.value);
    let bytes_per_second_per_unit = match unit {
        RateUnit::BytesPerSecond => 1024f64.powi(display.unit_index as i32),
        RateUnit::BitsPerSecond => 1000f64.powi(display.unit_index as i32) / 8.0,
    };
    RateAxis {
        top: format!("{max:.0}"),
        middle: format!("{:.0}", max / 2.0),
        max,
        bytes_per_second_per_unit,
    }
}

/// Format a traffic volume (today's totals) using binary byte units.
pub fn format_bytes(bytes: u64) -> String {
    format_scaled(bytes as f64, 1024.0, &["B", "KB", "MB", "GB", "TB"])
}

fn format_guid(guid: &windows_sys::core::GUID) -> String {
    format!(
        "{:08x}-{:04x}-{:04x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        guid.data1,
        guid.data2,
        guid.data3,
        guid.data4[0],
        guid.data4[1],
        guid.data4[2],
        guid.data4[3],
        guid.data4[4],
        guid.data4[5],
        guid.data4[6],
        guid.data4[7],
    )
}

fn wide_string(bytes: &[u16]) -> String {
    let end = bytes.iter().position(|&c| c == 0).unwrap_or(bytes.len());
    String::from_utf16_lossy(&bytes[..end])
}

fn row_from_win32(row: &MIB_IF_ROW2) -> InterfaceRow {
    let flags = row.InterfaceAndOperStatusFlags._bitfield;
    InterfaceRow {
        guid: format_guid(&row.InterfaceGuid),
        alias: wide_string(&row.Alias),
        description: wide_string(&row.Description),
        oper_up: row.OperStatus == IfOperStatusUp,
        hardware: flags & 0x01 != 0,
        filter: flags & 0x02 != 0,
        not_media_connected: flags & 0x10 != 0,
        endpoint: flags & 0x80 != 0,
        loopback: row.Type == IF_TYPE_SOFTWARE_LOOPBACK,
        tunnel: row.Type == IF_TYPE_TUNNEL,
        in_octets: row.InOctets,
        out_octets: row.OutOctets,
    }
}

/// Enumerate Windows interfaces and copy the fields needed by the app.
///
/// # Safety
/// Calls the documented IP Helper APIs; the table returned by `GetIfTable2`
/// is always freed with `FreeMibTable` before returning.
pub fn read_interfaces() -> Result<Vec<InterfaceRow>, String> {
    let mut table: *mut MIB_IF_TABLE2 = std::ptr::null_mut();
    let status = unsafe { GetIfTable2(&mut table) };
    if status != 0 {
        return Err(format!("GetIfTable2 failed with Win32 error {status}"));
    }
    if table.is_null() {
        return Err("GetIfTable2 returned a null table".to_string());
    }

    let rows = unsafe {
        let count = (*table).NumEntries as usize;
        let first = std::ptr::addr_of!((*table).Table) as *const MIB_IF_ROW2;
        let slice = std::slice::from_raw_parts(first, count);
        let result: Vec<InterfaceRow> = slice.iter().map(row_from_win32).collect();
        FreeMibTable(table.cast());
        result
    };
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(
        guid: &str,
        hardware: bool,
        oper_up: bool,
        in_octets: u64,
        out_octets: u64,
    ) -> InterfaceRow {
        InterfaceRow {
            guid: guid.into(),
            alias: format!("iface-{guid}"),
            description: String::new(),
            oper_up,
            hardware,
            filter: false,
            loopback: false,
            tunnel: false,
            not_media_connected: false,
            endpoint: false,
            in_octets,
            out_octets,
        }
    }

    #[test]
    fn formats_zero_and_unit_boundaries() {
        let bytes = RateUnit::BytesPerSecond;
        assert_eq!(format_rate(0.0, bytes), "0 B/s");
        assert_eq!(format_rate(-1.0, bytes), "0 B/s");
        assert_eq!(format_rate(f64::NAN, bytes), "0 B/s");
        assert_eq!(format_rate(1.0, bytes), "1 B/s");
        assert_eq!(format_rate(1023.0, bytes), "1023 B/s");
        assert_eq!(format_rate(1023.6, bytes), "1.0 KB/s");
        assert_eq!(format_rate(1024.0, bytes), "1.0 KB/s");
        assert_eq!(format_rate(100.0 * 1024.0, bytes), "100 KB/s");
        assert_eq!(format_rate(1024.0 * 1024.0, bytes), "1.0 MB/s");
        assert_eq!(format_rate(1024.0 * 1024.0 * 1024.0, bytes), "1.0 GB/s");
        assert_eq!(format_rate(1023.99 * 1024.0, bytes), "1.0 MB/s");
        assert_eq!(format_rate(1500.5 * 1024.0 * 1024.0, bytes), "1.5 GB/s");
    }

    #[test]
    fn formats_bits_with_decimal_prefixes_and_traffic_volumes_with_binary_prefixes() {
        let bits = RateUnit::BitsPerSecond;
        assert_eq!(format_rate(0.0, bits), "0 bps");
        assert_eq!(format_rate(124.0, bits), "992 bps");
        assert_eq!(format_rate(125.0, bits), "1.0 Kbps");
        assert_eq!(format_rate(125_000.0, bits), "1.0 Mbps");
        assert_eq!(format_rate(125_000_000.0, bits), "1.0 Gbps");
        assert_eq!(format_rate(124_995.0, bits), "1.0 Mbps");
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(1023), "1023 B");
        assert_eq!(format_bytes(1024), "1.0 KB");
        assert_eq!(format_bytes(1500 * 1024 * 1024), "1.5 GB");
    }

    #[test]
    fn axis_max_rounds_up_to_one_significant_digit_with_integer_midpoints() {
        assert_eq!(nice_axis_max(5.8), 6.0);
        assert_eq!(nice_axis_max(58.0), 60.0);
        assert_eq!(nice_axis_max(585.0), 600.0);
        assert_eq!(nice_axis_max(60.0), 60.0);
        assert_eq!(nice_axis_max(30.0), 30.0);
        assert_eq!(nice_axis_max(9.2), 10.0);
        // 6.1 would round up to 7, whose midpoint 3.5 would be a decimal.
        // Bump single-digit odd maxima to the next even number instead.
        assert_eq!(nice_axis_max(6.1), 8.0);
        assert_eq!(nice_axis_max(7.0), 8.0);
        assert_eq!(nice_axis_max(0.0), 0.0);
    }

    #[test]
    fn axis_labels_are_unitless_numbers_in_the_peak_display_unit() {
        let mib = 1024.0 * 1024.0;
        let five_point_eight = rate_axis(5.8 * mib, RateUnit::BytesPerSecond);
        assert_eq!(
            (
                five_point_eight.top.as_str(),
                five_point_eight.middle.as_str()
            ),
            ("6", "3")
        );
        assert_eq!(format_rate(5.8 * mib, RateUnit::BytesPerSecond), "5.8 MB/s");

        let fifty_eight = rate_axis(58.0 * mib, RateUnit::BytesPerSecond);
        assert_eq!(
            (fifty_eight.top.as_str(), fifty_eight.middle.as_str()),
            ("60", "30")
        );
        let five_eighty_five = rate_axis(585.0 * mib, RateUnit::BytesPerSecond);
        assert_eq!(
            (
                five_eighty_five.top.as_str(),
                five_eighty_five.middle.as_str()
            ),
            ("600", "300")
        );

        let bits_58mbps = rate_axis(58_000_000.0 / 8.0, RateUnit::BitsPerSecond);
        assert_eq!(
            (bits_58mbps.top.as_str(), bits_58mbps.middle.as_str()),
            ("60", "30")
        );

        // 1023.99 KB/s is displayed as 1.0 MB/s by the text formatter; the
        // axis must use the same promoted unit and stay decimal-free.
        let promoted_peak = 1023.99 * 1024.0;
        assert_eq!(
            format_rate(promoted_peak, RateUnit::BytesPerSecond),
            "1.0 MB/s"
        );
        let promoted_axis = rate_axis(promoted_peak, RateUnit::BytesPerSecond);
        assert_eq!(
            (promoted_axis.top.as_str(), promoted_axis.middle.as_str()),
            ("2", "1")
        );

        let zero = rate_axis(0.0, RateUnit::BytesPerSecond);
        assert_eq!((zero.top.as_str(), zero.middle.as_str()), ("0", "0"));
    }

    #[test]
    fn chart_values_map_against_the_rounded_axis_maximum_not_the_raw_peak() {
        let mib = 1024.0 * 1024.0;
        let axis = rate_axis(580.0 * mib, RateUnit::BytesPerSecond);
        assert_eq!(axis.top, "600");
        assert_eq!(axis.middle, "300");
        assert!((axis.fraction(580.0 * mib) - 580.0 / 600.0).abs() < 1e-12);
        assert!((axis.fraction(300.0 * mib) - 0.5).abs() < 1e-12);
        assert!((axis.fraction(600.0 * mib) - 1.0).abs() < 1e-12);
        assert_eq!(axis.fraction(0.0), 0.0);
        assert_eq!(axis.fraction(700.0 * mib), 1.0);

        let bits = rate_axis(580_000_000.0 / 8.0, RateUnit::BitsPerSecond);
        assert_eq!((bits.top.as_str(), bits.middle.as_str()), ("600", "300"));
        assert!((bits.fraction(580_000_000.0 / 8.0) - 580.0 / 600.0).abs() < 1e-12);
        assert!((bits.fraction(300_000_000.0 / 8.0) - 0.5).abs() < 1e-12);

        let small = rate_axis(5.8 * mib, RateUnit::BytesPerSecond);
        assert_eq!(small.top, "6");
        assert!((small.fraction(5.8 * mib) - 5.8 / 6.0).abs() < 1e-12);
    }

    #[test]
    fn first_sample_only_establishes_a_baseline() {
        let rows = vec![row("a", true, true, 1000, 4000)];
        let mut calc = RateCalculator::default();
        let first = calc.update(&rows, &InterfaceSelection::Auto, Duration::from_secs(2));
        assert_eq!(first.rates, Rates::default());
        let second = calc.update(&rows, &InterfaceSelection::Auto, Duration::from_secs(4));
        assert_eq!(second.rates, Rates::default());
        assert_eq!(second.auto_interface_count, 1);

        let rows = vec![row("a", true, true, 3000, 8000)];
        let third = calc.update(&rows, &InterfaceSelection::Auto, Duration::from_secs(5));
        assert_eq!(third.rates.down, 2000.0);
        assert_eq!(third.rates.up, 4000.0);
        assert_eq!(third.down_bytes, 2000);
        assert_eq!(third.up_bytes, 4000);
        assert_eq!(second.down_bytes, 0);
        assert_eq!(second.up_bytes, 0);
    }

    #[test]
    fn sums_candidates_and_skips_disconnected_or_virtual_interfaces() {
        let mut virtual_row = row("v", false, true, 0, 0);
        virtual_row.description = "virtual".into();
        let rows = vec![
            row("a", true, true, 100, 10),
            row("b", true, true, 500, 50),
            row("down", true, false, 0, 0),
            virtual_row,
        ];
        let mut calc = RateCalculator::default();
        calc.update(&rows, &InterfaceSelection::Auto, Duration::from_secs(1));
        let rows2 = vec![
            row("a", true, true, 1124, 30),
            row("b", true, true, 1524, 70),
            row("down", true, false, 99999, 99999),
            row("v", false, true, 99999, 99999),
        ];
        let result = calc.update(&rows2, &InterfaceSelection::Auto, Duration::from_secs(2));
        assert_eq!(result.auto_interface_count, 2);
        assert_eq!(result.rates.down, 2048.0);
        assert_eq!(result.rates.up, 40.0);
        assert_eq!(result.down_bytes, 2048);
        assert_eq!(result.up_bytes, 40);
    }

    #[test]
    fn counter_regression_is_not_a_negative_rate_or_a_spike() {
        let mut calc = RateCalculator::default();
        calc.update(
            &[row("a", true, true, 10_000, 10_000)],
            &InterfaceSelection::Manual { guid: "a".into() },
            Duration::from_secs(1),
        );
        let reset = calc.update(
            &[row("a", true, true, 10, 20)],
            &InterfaceSelection::Manual { guid: "a".into() },
            Duration::from_secs(2),
        );
        assert_eq!(reset.rates, Rates::default());
        assert_eq!((reset.down_bytes, reset.up_bytes), (0, 0));
        assert!(reset.manual_interface_found);
        let next = calc.update(
            &[row("a", true, true, 1034, 1044)],
            &InterfaceSelection::Manual { guid: "a".into() },
            Duration::from_secs(3),
        );
        assert_eq!(next.rates.down, 1024.0);
        assert_eq!(next.rates.up, 1024.0);
    }

    #[test]
    fn long_gap_is_discarded_and_rebaselined() {
        let mut calc = RateCalculator::default();
        calc.update(
            &[row("a", true, true, 0, 0)],
            &InterfaceSelection::Auto,
            Duration::from_secs(1),
        );
        let after_sleep = calc.update(
            &[row("a", true, true, 100_000, 99_000)],
            &InterfaceSelection::Auto,
            Duration::from_secs(60),
        );
        assert_eq!(after_sleep.rates, Rates::default());
        assert_eq!((after_sleep.down_bytes, after_sleep.up_bytes), (0, 0));
        let normal = calc.update(
            &[row("a", true, true, 101_024, 100_024)],
            &InterfaceSelection::Auto,
            Duration::from_secs(61),
        );
        assert_eq!(normal.rates.down, 1024.0);
        assert_eq!(normal.rates.up, 1024.0);
        assert_eq!((normal.down_bytes, normal.up_bytes), (1024, 1024));
    }

    #[test]
    fn switching_selection_starts_a_fresh_baseline() {
        let mut calc = RateCalculator::default();
        let first = vec![row("a", true, true, 0, 0), row("b", true, true, 500, 500)];
        calc.update(&first, &InterfaceSelection::Auto, Duration::from_secs(1));
        let next = vec![
            row("a", true, true, 100, 100),
            row("b", true, true, 1100, 1100),
        ];
        let manual = calc.update(
            &next,
            &InterfaceSelection::Manual { guid: "b".into() },
            Duration::from_secs(2),
        );
        assert_eq!(manual.rates, Rates::default());
        let next2 = vec![
            row("a", true, true, 200, 200),
            row("b", true, true, 1624, 1624),
        ];
        let manual2 = calc.update(
            &next2,
            &InterfaceSelection::Manual { guid: "b".into() },
            Duration::from_secs(3),
        );
        assert_eq!(manual2.rates.down, 524.0);
        assert_eq!(manual2.rates.up, 524.0);
    }

    #[test]
    fn manual_interface_that_is_missing_reports_zero() {
        let mut calc = RateCalculator::default();
        let result = calc.update(
            &[row("a", true, true, 100, 100)],
            &InterfaceSelection::Manual {
                guid: "missing".into(),
            },
            Duration::from_secs(1),
        );
        assert_eq!(result.rates, Rates::default());
        assert!(!result.manual_interface_found);
        assert_eq!(result.auto_interface_count, 1);
    }

    #[test]
    fn menu_includes_virtual_interfaces_but_auto_does_not() {
        let mut virtual_row = row("v", false, true, 0, 0);
        virtual_row.description = "VPN".into();
        let mut tunnel = row("t", false, true, 0, 0);
        tunnel.tunnel = true;
        let rows = vec![row("a", true, true, 0, 0), virtual_row, tunnel];
        assert_eq!(menu_interfaces(&rows).len(), 3);
        assert!(rows[0].auto_candidate());
        assert!(!rows[1].auto_candidate());
        assert!(!rows[2].auto_candidate());
    }

    #[test]
    fn labels_describe_auto_count_and_missing_manual_selection() {
        let rows = vec![row("a", true, true, 0, 0)];
        assert_eq!(
            selection_label(&InterfaceSelection::Auto, &rows),
            "自动选择 · 1 张物理网卡"
        );
        assert_eq!(
            selection_label(
                &InterfaceSelection::Manual {
                    guid: "none".into()
                },
                &rows
            ),
            "手动选择的网卡当前不可用"
        );
    }

    #[test]
    fn win32_interface_table_is_readable() {
        let rows = read_interfaces().expect("GetIfTable2 should work on Windows");
        assert!(
            !rows.is_empty(),
            "Windows always exposes at least the loopback row"
        );
        assert!(rows.iter().all(|row| !row.guid.is_empty()));
        assert!(rows.iter().any(|row| row.loopback));
    }
}
