//! One vocabulary for alternative selection, explicit overrides and display.
//! Ratio and offset convert to the *opposite* system, never between dimensions.
#[derive(PartialEq, Eq)]
pub(crate) enum Dimension {
    Length,
    Mass,
    Volume,
    Temperature,
    Speed,
}
pub(crate) struct Unit {
    pub dimension: Dimension,
    pub metric: bool,
    // (numerator, additive numerator, denominator, destination)
    conversion: Option<(i128, i128, i128, &'static str)>,
}
pub(crate) fn unit(name: &str) -> Option<Unit> {
    use Dimension::*;
    let (dimension, metric, conversion) = match name {
        "mm" | "millimeter" | "millimeters" | "millimetre" | "millimetres" => {
            (Length, true, Some((10, 0, 254, "inches")))
        }
        "cm" | "centimeter" | "centimeters" | "centimetre" | "centimetres" => {
            (Length, true, Some((100, 0, 254, "inches")))
        }
        "m" | "meter" | "meters" | "metre" | "metres" => {
            (Length, true, Some((10000, 0, 3048, "ft")))
        }
        "km" | "kilometer" | "kilometers" | "kilometre" | "kilometres" => {
            (Length, true, Some((1000000, 0, 1609344, "miles")))
        }
        "ft" | "feet" | "foot" => (Length, false, Some((3048, 0, 100, "cm"))),
        "inch" | "inches" => (Length, false, Some((254, 0, 100, "cm"))),
        "yard" | "yards" => (Length, false, Some((9144, 0, 10000, "m"))),
        "mile" | "miles" => (Length, false, Some((1609344, 0, 1000000, "km"))),
        "kg" | "kilogram" | "kilograms" => (Mass, true, Some((100000000, 0, 45359237, "lb"))),
        "g" | "gram" | "grams" => (Mass, true, Some((1600000, 0, 45359237, "oz"))),
        "lb" | "lbs" | "pound" | "pounds" => (Mass, false, Some((45359237, 0, 100000000, "kg"))),
        "oz" | "ounce" | "ounces" => (Mass, false, Some((45359237, 0, 1600000, "g"))),
        // Do not guess US vs UK capacity measures.
        "litre" | "litres" | "liter" | "liters" | "ml" | "millilitre" | "millilitres"
        | "milliliter" | "milliliters" => (Volume, true, None),
        "gallon" | "gallons" | "pint" | "pints" => (Volume, false, None),
        "°c" | "celsius" => (Temperature, true, Some((9, 160, 5, "°F"))),
        "°f" | "fahrenheit" => (Temperature, false, Some((5, -160, 9, "°C"))),
        "mph" => (Speed, false, Some((1609344, 0, 1000000, "km/h"))),
        "km/h" | "kph" => (Speed, true, Some((1000000, 0, 1609344, "mph"))),
        _ => return None,
    };
    Some(Unit {
        dimension,
        metric,
        conversion,
    })
}
impl Unit {
    /// Bounded decimal arithmetic; round only once, to six decimal places.
    pub(crate) fn equivalent(&self, raw: &str) -> Option<String> {
        let (mul, add, div, suffix) = self.conversion?;
        let negative = raw.starts_with('-');
        if negative && self.dimension != Dimension::Temperature {
            return None;
        }
        let digits = raw.strip_prefix('-').unwrap_or(raw);
        let (whole, fraction) = match digits.split_once('.') {
            Some((_, "")) => return None,
            Some(pair) => pair,
            None => (digits, ""),
        };
        if whole.is_empty()
            || whole.len() > 7
            || fraction.len() > 6
            || (whole.len() > 1 && whole.starts_with('0'))
            || !whole
                .bytes()
                .chain(fraction.bytes())
                .all(|b| b.is_ascii_digit())
        {
            return None;
        }
        let scale = 10_i128.pow(fraction.len() as u32);
        let n = format!("{whole}{fraction}").parse::<i128>().ok()? * if negative { -1 } else { 1 };
        let top = (n * mul + add * scale) * 1_000_000;
        let bottom = div * scale;
        let rounded = (top.abs() + bottom / 2) / bottom;
        if rounded == 0 && top != 0 {
            return None;
        }
        let op = if top % bottom == 0 { "=" } else { "≈" };
        let sign = if top < 0 { "-" } else { "" };
        let display = format!("{}.{:06}", rounded / 1_000_000, rounded % 1_000_000);
        Some(format!(
            "{op} {sign}{} {suffix}",
            display.trim_end_matches('0').trim_end_matches('.')
        ))
    }
}
