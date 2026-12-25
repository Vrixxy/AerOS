//! The battery as the desktop shows it. Reading it runs the firmware's AML,
//! so it is read at most every half minute (sooner when the firmware reports
//! a change) and drawing a frame only looks at the cached value.

use crate::acpi_devices::{self, MAX_BATTERIES};
use crate::sync::TicketLock;
use core::fmt::Write;

const REFRESH_NS: u64 = 30_000_000_000;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Level {
    pub percent: u8,
    pub charging: bool,
    /// It runs the machine now. A full battery on mains does neither.
    pub discharging: bool,
    /// Until empty (or full while charging), when the firmware says.
    pub minutes: Option<u32>,
    /// What a full charge holds now, as a share of what it held new.
    pub health: Option<u8>,
    pub cycles: Option<u32>,
    /// Power going in while charging, in milliwatts, when the firmware says.
    pub charge_mw: Option<u32>,
}

struct Cache {
    scanned: bool,
    nodes: [u16; MAX_BATTERIES],
    count: usize,
    read_ns: u64,
    changes: u32,
    level: Option<Level>,
}

static CACHE: TicketLock<Cache> = TicketLock::new(Cache {
    scanned: false,
    nodes: [0; MAX_BATTERIES],
    count: 0,
    read_ns: 0,
    changes: 0,
    level: None,
});

/// The battery's charge, or nothing on a machine without one.
pub fn level(now: u64) -> Option<Level> {
    let changes = crate::acpi_events::device_changes();
    let (scanned, nodes, count) = {
        let cache = CACHE.lock();
        if cache.scanned && cache.count == 0 {
            return None;
        }
        let fresh = cache.read_ns != 0
            && now.saturating_sub(cache.read_ns) < REFRESH_NS
            && cache.changes == changes;
        if fresh {
            return cache.level;
        }
        (cache.scanned, cache.nodes, cache.count)
    };
    if !crate::acpi_ns::report().loaded {
        let mut cache = CACHE.lock();
        cache.scanned = true;
        cache.count = 0;
        return None;
    }
    let (nodes, count, level) = crate::acpi_ns::with(|aml| {
        let (nodes, count) = if scanned {
            (nodes, count)
        } else {
            let inventory = acpi_devices::scan(aml);
            (inventory.batteries, inventory.battery_count)
        };
        let mut level = None;
        for node in &nodes[..count] {
            let battery = acpi_devices::read_battery(aml, *node);
            if let Some(percent) = battery.percent() {
                let health =
                    (battery.design_capacity != 0 && battery.full_capacity != 0).then(|| {
                        (battery.full_capacity as u64 * 100 / battery.design_capacity as u64)
                            .min(100) as u8
                    });
                let charge_mw = (battery.charging && battery.rate != 0).then(|| {
                    if battery.current_units {
                        (battery.rate as u64 * battery.voltage_mv as u64 / 1000) as u32
                    } else {
                        battery.rate
                    }
                });
                level = Some(Level {
                    percent,
                    charging: battery.charging,
                    discharging: battery.discharging,
                    minutes: battery.minutes(),
                    health,
                    cycles: battery.cycles,
                    charge_mw,
                });
                break;
            }
        }
        (nodes, count, level)
    });
    if !scanned {
        crate::serial::format(format_args!(
            "AEROS_BATTERY batteries={count} level={level:?}\n"
        ));
    }
    let mut cache = CACHE.lock();
    cache.scanned = true;
    cache.nodes = nodes;
    cache.count = count;
    cache.read_ns = now.max(1);
    cache.changes = changes;
    cache.level = level;
    level
}

/// Whether the machine runs from its battery now.
pub fn in_use(now: u64) -> bool {
    drains(level(now))
}

fn drains(level: Option<Level>) -> bool {
    level.is_some_and(|level| level.discharging)
}

/// A full battery on mains is "Full" and not in use; one that runs the
/// machine is in use at any charge; no battery is never in use.
#[cfg_attr(not(feature = "boot-test"), allow(dead_code))]
pub fn self_test() -> bool {
    let with = |percent, charging, discharging| {
        Some(Level {
            percent,
            charging,
            discharging,
            minutes: discharging.then_some(130),
            health: None,
            cycles: None,
            charge_mw: None,
        })
    };
    let says = |level, wanted: &str| {
        let mut text = alloc::string::String::new();
        describe(level, &mut text);
        text == wanted
    };
    let used = drains(with(100, false, true))
        && drains(with(40, false, true))
        && !drains(with(100, false, false))
        && !drains(with(40, true, false))
        && !drains(None);
    let text = says(with(100, false, false), "Full")
        && says(with(100, false, true), "100%, 2h 10m left")
        && says(with(40, true, false), "40%, charging")
        && says(None, "No battery");
    crate::serial::format(format_args!(
        "AEROS_BATTERY_STATE used={used} text={text} verified={}\n",
        used && text
    ));
    used && text
}

/// "Health 87%, 312 cycles" (or nothing known).
pub fn describe_health(level: Option<Level>, out: &mut impl Write) {
    let Some(level) = level else {
        return;
    };
    let _ = match (level.health, level.cycles) {
        (Some(health), Some(cycles)) if cycles > 0 => write!(out, "{health}%, {cycles} cycles"),
        (Some(health), _) => write!(out, "{health}%"),
        (None, _) => write!(out, "Unknown"),
    };
}

/// "76%, charging", "76%, 2h 10m left" or "No battery".
pub fn describe(level: Option<Level>, out: &mut impl Write) {
    let _ = match level {
        None => write!(out, "No battery"),
        Some(level) if !level.discharging && level.percent >= 100 => write!(out, "Full"),
        Some(level) if level.charging => write!(out, "{}%, charging", level.percent),
        Some(Level {
            percent,
            minutes: Some(minutes),
            ..
        }) => write!(
            out,
            "{percent}%, {}h {:02}m left",
            minutes / 60,
            minutes % 60
        ),
        Some(level) => write!(out, "{}%", level.percent),
    };
}

/// How often the lid is asked when the firmware announces nothing.
const LID_POLL_NS: u64 = 1_000_000_000;

struct Lid {
    scanned: bool,
    node: Option<u16>,
    read_ns: u64,
    changes: u32,
    closed: bool,
}

static LID: TicketLock<Lid> = TicketLock::new(Lid {
    scanned: false,
    node: None,
    read_ns: 0,
    changes: u32::MAX,
    closed: false,
});

/// Whether the laptop's lid is shut (false on a machine without one).
pub fn lid_closed(now: u64) -> bool {
    let changes = crate::acpi_events::device_changes();
    let (scanned, node) = {
        let lid = LID.lock();
        if lid.scanned && lid.node.is_none() {
            return false;
        }
        if lid.changes == changes && now.saturating_sub(lid.read_ns) < LID_POLL_NS {
            return lid.closed;
        }
        (lid.scanned, lid.node)
    };
    if !crate::acpi_ns::report().loaded {
        let mut lid = LID.lock();
        lid.scanned = true;
        lid.node = None;
        return false;
    }
    let (node, open) = crate::acpi_ns::with(|aml| {
        let inventory = if scanned {
            acpi_devices::Inventory {
                batteries: [0; MAX_BATTERIES],
                battery_count: 0,
                adapters: [0; acpi_devices::MAX_ADAPTERS],
                adapter_count: 0,
                lid: node,
                zones: [0; acpi_devices::MAX_ZONES],
                zone_count: 0,
            }
        } else {
            acpi_devices::scan(aml)
        };
        (inventory.lid, acpi_devices::lid_open(aml, &inventory))
    });
    let mut lid = LID.lock();
    lid.scanned = true;
    lid.node = node;
    lid.read_ns = now.max(1);
    lid.changes = changes;
    lid.closed = open == Some(false);
    lid.closed
}
