//! Units in Spotlight: "5 km in miles", "72 f to c", or just "2.5 kg".

/// The names of a unit, what it measures, and how many of the smallest
/// steps of that make one.
type Unit = (&'static [&'static str], Measure, i128);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Measure {
    /// In nanometres.
    Length,
    /// In micrograms.
    Weight,
    /// In nanolitres.
    Volume,
    /// In nanometres an hour.
    Speed,
    /// In bytes.
    Data,
    /// In milliseconds.
    Time,
    /// By `kelvin`, not by a factor.
    Temperature,
}

const UNITS: [Unit; 44] = {
    use Measure::*;
    [
        (&["mm", "millimeters", "millimetres"], Length, 1_000_000),
        (&["cm", "centimeters", "centimetres"], Length, 10_000_000),
        (
            &["m", "meters", "metres", "meter", "metre"],
            Length,
            1_000_000_000,
        ),
        (
            &["km", "kilometers", "kilometres"],
            Length,
            1_000_000_000_000,
        ),
        (&["inches", "in", "inch"], Length, 25_400_000),
        (&["ft", "feet", "foot"], Length, 304_800_000),
        (&["yd", "yards", "yard"], Length, 914_400_000),
        (&["miles", "mi", "mile"], Length, 1_609_344_000_000),
        (&["nmi"], Length, 1_852_000_000_000),
        (&["mg", "milligrams"], Weight, 1_000),
        (&["g", "grams", "gram"], Weight, 1_000_000),
        (&["kg", "kilos", "kilo", "kilograms"], Weight, 1_000_000_000),
        (
            &["t", "tons", "tonnes", "ton", "tonne"],
            Weight,
            1_000_000_000_000,
        ),
        (&["oz", "ounces", "ounce"], Weight, 28_349_523),
        (&["lb", "lbs", "pounds", "pound"], Weight, 453_592_370),
        (&["st", "stone"], Weight, 6_350_293_180),
        (&["ml", "milliliters", "millilitres"], Volume, 1_000_000),
        (&["cl"], Volume, 10_000_000),
        (&["dl"], Volume, 100_000_000),
        (
            &["l", "liters", "litres", "liter", "litre"],
            Volume,
            1_000_000_000,
        ),
        (&["tsp", "teaspoons", "teaspoon"], Volume, 4_928_922),
        (&["tbsp", "tablespoons", "tablespoon"], Volume, 14_786_765),
        (&["cups", "cup"], Volume, 236_588_237),
        (&["gal", "gallons", "gallon"], Volume, 3_785_411_784),
        (&["km/h", "kmh", "kph"], Speed, 1_000_000_000_000),
        (&["mph"], Speed, 1_609_344_000_000),
        (&["m/s"], Speed, 3_600_000_000_000),
        (&["knots", "knot", "kn"], Speed, 1_852_000_000_000),
        (&["bytes", "byte", "b"], Data, 1),
        (&["kb"], Data, 1_000),
        (&["mb"], Data, 1_000_000),
        (&["gb"], Data, 1_000_000_000),
        (&["tb"], Data, 1_000_000_000_000),
        (&["mib"], Data, 1 << 20),
        (&["gib"], Data, 1 << 30),
        (&["s", "seconds", "second", "sec"], Time, 1_000),
        (&["min", "minutes", "minute", "mins"], Time, 60_000),
        (&["h", "hours", "hour", "hr", "hrs"], Time, 3_600_000),
        (&["days", "day", "d"], Time, 86_400_000),
        (&["weeks", "week"], Time, 604_800_000),
        (&["years", "year"], Time, 31_557_600_000),
        (&["\u{b0}C", "c", "celsius"], Temperature, 0),
        (&["\u{b0}F", "f", "fahrenheit"], Temperature, 1),
        (&["K", "kelvin"], Temperature, 2),
    ]
};

fn unit(name: &str) -> Option<&'static Unit> {
    UNITS
        .iter()
        .find(|(names, ..)| names.iter().any(|known| known.eq_ignore_ascii_case(name)))
}

/// What a unit is mostly wanted in when nothing is said.
const USUAL: [(&str, &str); 26] = [
    ("mm", "in"),
    ("cm", "in"),
    ("m", "ft"),
    ("km", "miles"),
    ("in", "cm"),
    ("ft", "m"),
    ("yd", "m"),
    ("miles", "km"),
    ("nmi", "km"),
    ("g", "oz"),
    ("kg", "lb"),
    ("oz", "g"),
    ("lb", "kg"),
    ("st", "kg"),
    ("l", "gal"),
    ("gal", "l"),
    ("cups", "ml"),
    ("tbsp", "ml"),
    ("tsp", "ml"),
    ("km/h", "mph"),
    ("mph", "km/h"),
    ("m/s", "km/h"),
    ("knots", "km/h"),
    ("c", "f"),
    ("f", "c"),
    ("k", "c"),
];

fn usual(from: &Unit) -> Option<&'static Unit> {
    let (_, to) = USUAL
        .iter()
        .find(|(name, _)| from.0.iter().any(|known| known.eq_ignore_ascii_case(name)))?;
    unit(to)
}

/// Millionths of a degree of scale `scale` in millionths of a kelvin.
fn kelvin(value: i128, scale: i128) -> i128 {
    match scale {
        0 => value + 273_150_000,
        1 => (value + 459_670_000) * 5 / 9,
        _ => value,
    }
}

fn from_kelvin(value: i128, scale: i128) -> i128 {
    match scale {
        0 => value - 273_150_000,
        1 => divide(value * 9, 5) - 459_670_000,
        _ => value,
    }
}

/// To the nearest.
fn divide(value: i128, by: i128) -> i128 {
    (value + if value < 0 { -by / 2 } else { by / 2 }) / by
}

/// The answer in millionths and its unit; `value_of` reads the number, in
/// millionths too.
pub(super) fn convert(
    typed: &str,
    value_of: impl Fn(&str) -> Option<i64>,
) -> Option<(i64, &'static str)> {
    let words = [" in ", " to ", " as "];
    let split = typed
        .char_indices()
        .filter_map(|(at, _)| {
            let after = typed.get(at..at + 4)?;
            words
                .iter()
                .any(|word| word.eq_ignore_ascii_case(after))
                .then(|| (at, typed.get(at + 4..)))
        })
        .next_back();
    let (left, wanted) = match split {
        Some((at, wanted)) => (typed.get(..at)?.trim(), Some(unit(wanted?.trim())?)),
        None => (typed.trim(), None),
    };
    let name = left
        .rfind(|letter: char| !(letter.is_alphabetic() || matches!(letter, '/' | '\u{b0}')))
        .map_or(0, |last| last + 1);
    let from = unit(left.get(name..)?)?;
    let to = wanted.or_else(|| usual(from))?;
    let value = i128::from(value_of(left.get(..name)?.trim())?);
    if from.1 != to.1 {
        return None;
    }
    let answer = if from.1 == Measure::Temperature {
        let absolute = kelvin(value, from.2);
        if absolute < 0 {
            return None;
        }
        from_kelvin(absolute, to.2)
    } else {
        divide(value.checked_mul(from.2)?, to.2)
    };
    // Too small to show is not "0".
    if answer == 0 && value != 0 && from.1 != Measure::Temperature {
        return None;
    }
    Some((i64::try_from(answer).ok()?, to.0[0]))
}

#[cfg_attr(not(feature = "boot-test"), allow(dead_code))]
pub(super) fn self_test(value_of: impl Fn(&str) -> Option<i64> + Copy) -> bool {
    let is = |typed: &str, value: i64, name: &str| convert(typed, value_of) == Some((value, name));
    let right = is("5 km in miles", 3_106_856, "miles")
        && is("72 f to c", 22_222_222, "\u{b0}C")
        && is("-40c in f", -40_000_000, "\u{b0}F")
        && is("2.5 kg in lb", 5_511_557, "lb")
        && is("10 in in cm", 25_400_000, "cm")
        && is("1.5 h in min", 90_000_000, "min")
        && is("2*3 ft in IN", 72_000_000, "inches")
        && is("100 km/h to mph", 62_137_119, "mph")
        && is("1 gib in mb", 1_073_741_824, "mb")
        && is("5 km", 3_106_856, "miles")
        && is("5 in", 12_700_000, "cm")
        && is("20c", 68_000_000, "\u{b0}F")
        && USUAL.iter().all(|(from, to)| match (unit(from), unit(to)) {
            (Some(from), Some(to)) => from.1 == to.1 && from.0 != to.0,
            _ => false,
        });
    let refuses = [
        "5 km in kg",
        "km in miles",
        "km",
        "5 min",
        "3 gb",
        "5 km in",
        "made in china",
        "-300 c in f",
        "1 mm in",
        "",
    ]
    .iter()
    .all(|typed| convert(typed, value_of).is_none());
    crate::serial::format(format_args!(
        "AEROS_UNITS right={right} refuses={refuses} verified={}\n",
        right && refuses
    ));
    right && refuses
}
