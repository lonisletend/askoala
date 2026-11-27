//! Common unit and number-base conversions (`10 km to mi`, `100 c to f`,
//! `255 to hex`, `10公里转米`).

use crate::expr;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Conversion {
    pub display: String,
    pub copy_value: String,
    pub subtitle: String,
    pub kind: &'static str,
}

/// Attempts to parse and evaluate a unit or base conversion.
#[must_use]
pub fn convert(input: &str) -> Option<Conversion> {
    let (lhs, rhs) = split_conversion(input)?;
    let to_unit = rhs.trim();
    if to_unit.is_empty() {
        return None;
    }

    // Number-base conversions: `255 to hex`, `0xff to bin`, `42 in oct`
    if let Some(base) = parse_base(to_unit) {
        let (value, _) = expr::evaluate(lhs)?;
        if value.fract().abs() > 1e-9 || !(0.0..=9_007_199_254_740_991.0).contains(&value) {
            return None;
        }
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "checked non-negative integer within f64 exact range"
        )]
        let integer = value.round() as u64;
        let formatted = match base {
            Base::Hex => format!("0x{integer:x}"),
            Base::Bin => format!("0b{integer:b}"),
            Base::Oct => format!("0o{integer:o}"),
            Base::Dec => integer.to_string(),
        };
        return Some(Conversion {
            display: formatted.clone(),
            copy_value: formatted,
            subtitle: format!("{} → {}", lhs.trim(), base.label()),
            kind: "Base Conversion",
        });
    }

    // Unit conversion: `<expr> <from_unit> to <to_unit>`
    let (value_part, from_unit_str) = split_value_and_unit(lhs)?;
    let (value, _) = expr::evaluate(value_part)?;
    let from = parse_unit(from_unit_str)?;
    let to = parse_unit(to_unit)?;
    if from.category() != to.category() {
        return None;
    }
    let converted = convert_value(value, from, to)?;
    let formatted_num = crate::format_number(converted);
    let display = format!("{formatted_num} {}", to.symbol());
    Some(Conversion {
        display,
        copy_value: formatted_num,
        subtitle: format!(
            "{} {} → {}",
            crate::format_number(value),
            from.symbol(),
            to.symbol()
        ),
        kind: "Unit Conversion",
    })
}

fn split_conversion(input: &str) -> Option<(&str, &str)> {
    // Explicit arrow or Chinese connectors work without surrounding spaces.
    for sep in ["->", "=>", "→", "换算成", "换算为", "转换为", "转成", "转"] {
        if let Some((lhs, rhs)) = input.split_once(sep) {
            return Some((lhs.trim(), rhs.trim()));
        }
    }
    // English keywords require whitespace boundaries so `10 in to cm` works.
    let lower = input.to_ascii_lowercase();
    for sep in [" to ", " in ", " as "] {
        if let Some(pos) = lower.rfind(sep) {
            let lhs = input[..pos].trim();
            let rhs = input[pos + sep.len()..].trim();
            if !lhs.is_empty() && !rhs.is_empty() {
                return Some((lhs, rhs));
            }
        }
    }
    None
}

/// Splits `10km`, `10 km`, `(2 + 3) kg`, `-40°C` into `(<expr>, <unit>)`.
fn split_value_and_unit(lhs: &str) -> Option<(&str, &str)> {
    let lhs = lhs.trim();
    if lhs.is_empty() {
        return None;
    }
    // Try splitting on the last whitespace first (`(10 + 5) km` or `10 m/s`).
    if let Some(pos) = lhs.rfind(char::is_whitespace) {
        let value_part = lhs[..pos].trim();
        let unit_part = lhs[pos..].trim();
        if !value_part.is_empty() && parse_unit(unit_part).is_some() {
            return Some((value_part, unit_part));
        }
    }
    // Otherwise split where the trailing unit suffix starts (`10km`, `32°C`, `500MB`).
    let mut split_at = None;
    for (idx, ch) in lhs.char_indices() {
        if ch.is_ascii_digit() || ch == '.' || ch == ')' {
            split_at = Some(idx + ch.len_utf8());
        }
    }
    let split_at = split_at?;
    if split_at >= lhs.len() {
        return None;
    }
    let value_part = lhs[..split_at].trim();
    let unit_part = lhs[split_at..].trim();
    if !value_part.is_empty() && !unit_part.is_empty() {
        Some((value_part, unit_part))
    } else {
        None
    }
}

#[derive(Clone, Copy)]
enum Base {
    Hex,
    Bin,
    Oct,
    Dec,
}

impl Base {
    const fn label(self) -> &'static str {
        match self {
            Self::Hex => "hex",
            Self::Bin => "bin",
            Self::Oct => "oct",
            Self::Dec => "dec",
        }
    }
}

fn parse_base(text: &str) -> Option<Base> {
    match text.to_ascii_lowercase().as_str() {
        "hex" | "hexadecimal" | "十六进制" => Some(Base::Hex),
        "bin" | "binary" | "二进制" => Some(Base::Bin),
        "oct" | "octal" | "八进制" => Some(Base::Oct),
        "dec" | "decimal" | "十进制" => Some(Base::Dec),
        _ => None,
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Category {
    Length,
    Mass,
    Temperature,
    Data,
    Time,
    Speed,
    Area,
    Volume,
    Angle,
}

#[derive(Clone, Copy)]
enum Unit {
    // Length (base: meter)
    Mm,
    Cm,
    Dm,
    M,
    Km,
    Inch,
    Foot,
    Yard,
    Mile,
    NauticalMile,
    // Mass (base: gram)
    Mg,
    G,
    Kg,
    Tonne,
    Ounce,
    Pound,
    Jin,
    // Temperature (affine)
    Celsius,
    Fahrenheit,
    Kelvin,
    // Data (base: byte)
    Bit,
    Byte,
    Kb,
    Mb,
    Gb,
    Tb,
    Pb,
    Kib,
    Mib,
    Gib,
    Tib,
    Pib,
    // Time (base: second)
    Ms,
    Sec,
    Min,
    Hour,
    Day,
    Week,
    Month,
    Year,
    // Speed (base: m/s)
    Mps,
    Kph,
    Mph,
    Knot,
    // Area (base: m²)
    Mm2,
    Cm2,
    Dm2,
    M2,
    Km2,
    Hectare,
    Acre,
    SqIn,
    SqFt,
    Mu,
    // Volume (base: liter)
    Mm3,
    Cm3,
    Dm3,
    Ml,
    Liter,
    Gallon,
    Quart,
    Pint,
    Cup,
    FlOz,
    CuIn,
    CuFt,
    M3,
    Km3,
    // Angle (base: radian)
    Degree,
    Radian,
}

impl Unit {
    const fn category(self) -> Category {
        match self {
            Self::Mm
            | Self::Cm
            | Self::Dm
            | Self::M
            | Self::Km
            | Self::Inch
            | Self::Foot
            | Self::Yard
            | Self::Mile
            | Self::NauticalMile => Category::Length,
            Self::Mg | Self::G | Self::Kg | Self::Tonne | Self::Ounce | Self::Pound | Self::Jin => {
                Category::Mass
            }
            Self::Celsius | Self::Fahrenheit | Self::Kelvin => Category::Temperature,
            Self::Bit
            | Self::Byte
            | Self::Kb
            | Self::Mb
            | Self::Gb
            | Self::Tb
            | Self::Pb
            | Self::Kib
            | Self::Mib
            | Self::Gib
            | Self::Tib
            | Self::Pib => Category::Data,
            Self::Ms
            | Self::Sec
            | Self::Min
            | Self::Hour
            | Self::Day
            | Self::Week
            | Self::Month
            | Self::Year => Category::Time,
            Self::Mps | Self::Kph | Self::Mph | Self::Knot => Category::Speed,
            Self::Mm2
            | Self::Cm2
            | Self::Dm2
            | Self::M2
            | Self::Km2
            | Self::Hectare
            | Self::Acre
            | Self::SqIn
            | Self::SqFt
            | Self::Mu => Category::Area,
            Self::Mm3
            | Self::Cm3
            | Self::Dm3
            | Self::Ml
            | Self::Liter
            | Self::Gallon
            | Self::Quart
            | Self::Pint
            | Self::Cup
            | Self::FlOz
            | Self::CuIn
            | Self::CuFt
            | Self::M3
            | Self::Km3 => Category::Volume,
            Self::Degree | Self::Radian => Category::Angle,
        }
    }

    const fn symbol(self) -> &'static str {
        match self {
            Self::Mm => "mm",
            Self::Cm => "cm",
            Self::Dm => "dm",
            Self::M => "m",
            Self::Km => "km",
            Self::Inch => "in",
            Self::Foot => "ft",
            Self::Yard => "yd",
            Self::Mile => "mi",
            Self::NauticalMile => "nmi",
            Self::Mg => "mg",
            Self::G => "g",
            Self::Kg => "kg",
            Self::Tonne => "t",
            Self::Ounce => "oz",
            Self::Pound => "lb",
            Self::Jin => "斤",
            Self::Celsius => "°C",
            Self::Fahrenheit => "°F",
            Self::Kelvin => "K",
            Self::Bit => "bit",
            Self::Byte => "B",
            Self::Kb => "KB",
            Self::Mb => "MB",
            Self::Gb => "GB",
            Self::Tb => "TB",
            Self::Pb => "PB",
            Self::Kib => "KiB",
            Self::Mib => "MiB",
            Self::Gib => "GiB",
            Self::Tib => "TiB",
            Self::Pib => "PiB",
            Self::Ms => "ms",
            Self::Sec => "s",
            Self::Min => "min",
            Self::Hour => "h",
            Self::Day => "d",
            Self::Week => "wk",
            Self::Month => "mo",
            Self::Year => "yr",
            Self::Mps => "m/s",
            Self::Kph => "km/h",
            Self::Mph => "mph",
            Self::Knot => "kn",
            Self::Mm2 => "mm²",
            Self::Cm2 => "cm²",
            Self::Dm2 => "dm²",
            Self::M2 => "m²",
            Self::Km2 => "km²",
            Self::Hectare => "ha",
            Self::Acre => "acre",
            Self::SqIn => "in²",
            Self::SqFt => "ft²",
            Self::Mu => "亩",
            Self::Mm3 => "mm³",
            Self::Cm3 => "cm³",
            Self::Dm3 => "dm³",
            Self::Ml => "mL",
            Self::Liter => "L",
            Self::Gallon => "gal",
            Self::Quart => "qt",
            Self::Pint => "pt",
            Self::Cup => "cup",
            Self::FlOz => "fl oz",
            Self::CuIn => "in³",
            Self::CuFt => "ft³",
            Self::M3 => "m³",
            Self::Km3 => "km³",
            Self::Degree => "°",
            Self::Radian => "rad",
        }
    }

    /// Factor to convert 1 unit into its category's SI base unit.
    #[allow(
        clippy::match_same_arms,
        reason = "grouped by unit category for readability"
    )]
    const fn to_base_factor(self) -> f64 {
        match self {
            // Length -> meters
            Self::Mm => 1e-3,
            Self::Cm => 1e-2,
            Self::Dm => 0.1,
            Self::M => 1.0,
            Self::Km => 1e3,
            Self::Inch => 0.0254,
            Self::Foot => 0.3048,
            Self::Yard => 0.9144,
            Self::Mile => 1609.344,
            Self::NauticalMile => 1852.0,
            // Mass -> grams
            Self::Mg => 1e-3,
            Self::G => 1.0,
            Self::Kg => 1e3,
            Self::Tonne => 1e6,
            Self::Ounce => 28.349_523_125,
            Self::Pound => 453.592_37,
            Self::Jin => 500.0,
            // Data -> bytes (1024-based, matching OS & Raycast conventions)
            Self::Bit => 0.125,
            Self::Byte => 1.0,
            Self::Kb | Self::Kib => 1024.0,
            Self::Mb | Self::Mib => 1_048_576.0,
            Self::Gb | Self::Gib => 1_073_741_824.0,
            Self::Tb | Self::Tib => 1_099_511_627_776.0,
            Self::Pb | Self::Pib => 1_125_899_906_842_624.0,
            // Time -> seconds
            Self::Ms => 1e-3,
            Self::Sec => 1.0,
            Self::Min => 60.0,
            Self::Hour => 3600.0,
            Self::Day => 86_400.0,
            Self::Week => 604_800.0,
            Self::Month => 2_629_746.0,
            Self::Year => 31_556_952.0,
            // Speed -> m/s
            Self::Mps => 1.0,
            Self::Kph => 1.0 / 3.6,
            Self::Mph => 0.447_04,
            Self::Knot => 1852.0 / 3600.0,
            // Area -> m²
            Self::Mm2 => 1e-6,
            Self::Cm2 => 1e-4,
            Self::Dm2 => 1e-2,
            Self::M2 => 1.0,
            Self::Km2 => 1e6,
            Self::Hectare => 1e4,
            Self::Acre => 4_046.856_422_4,
            Self::SqIn => 0.000_645_16,
            Self::SqFt => 0.092_903_04,
            Self::Mu => 2000.0 / 3.0,
            // Volume -> liters (1 dm³ = 1 L, 1 m³ = 1000 L)
            Self::Mm3 => 1e-6,
            Self::Cm3 | Self::Ml => 1e-3,
            Self::Dm3 | Self::Liter => 1.0,
            Self::Gallon => 3.785_411_784,
            Self::Quart => 0.946_352_946,
            Self::Pint => 0.473_176_473,
            Self::Cup => 0.236_588_236_5,
            Self::FlOz => 0.029_573_529_562_5,
            Self::CuIn => 0.016_387_064,
            Self::CuFt => 28.316_846_592,
            Self::M3 => 1e3,
            Self::Km3 => 1e12,
            // Angle -> radians
            Self::Degree => std::f64::consts::PI / 180.0,
            Self::Radian => 1.0,
            // Temperature handled separately
            Self::Celsius | Self::Fahrenheit | Self::Kelvin => 1.0,
        }
    }
}

fn convert_value(value: f64, from: Unit, to: Unit) -> Option<f64> {
    let result = if from.category() == Category::Temperature {
        let celsius = match from {
            Unit::Celsius => value,
            Unit::Fahrenheit => (value - 32.0) * 5.0 / 9.0,
            Unit::Kelvin => value - 273.15,
            _ => return None,
        };
        match to {
            Unit::Celsius => celsius,
            Unit::Fahrenheit => celsius * 9.0 / 5.0 + 32.0,
            Unit::Kelvin => celsius + 273.15,
            _ => return None,
        }
    } else {
        value * from.to_base_factor() / to.to_base_factor()
    };
    result.is_finite().then_some(result)
}

fn parse_unit(text: &str) -> Option<Unit> {
    let normalized = text.trim().to_ascii_lowercase();
    match normalized.as_str() {
        // Length
        "mm" | "millimeter" | "millimeters" | "毫米" => Some(Unit::Mm),
        "cm" | "centimeter" | "centimeters" | "厘米" => Some(Unit::Cm),
        "dm" | "decimeter" | "decimeters" | "分米" => Some(Unit::Dm),
        "m" | "meter" | "meters" | "metre" | "metres" | "米" => Some(Unit::M),
        "km" | "kilometer" | "kilometers" | "kilometre" | "公里" | "千米" => Some(Unit::Km),
        "in" | "inch" | "inches" | "英寸" => Some(Unit::Inch),
        "ft" | "foot" | "feet" | "英尺" => Some(Unit::Foot),
        "yd" | "yard" | "yards" | "码" => Some(Unit::Yard),
        "mi" | "mile" | "miles" | "英里" => Some(Unit::Mile),
        "nmi" | "nm" | "海里" => Some(Unit::NauticalMile),
        // Mass
        "mg" | "milligram" | "milligrams" | "毫克" => Some(Unit::Mg),
        "g" | "gram" | "grams" | "克" => Some(Unit::G),
        "kg" | "kilogram" | "kilograms" | "千克" | "公斤" => Some(Unit::Kg),
        "t" | "ton" | "tons" | "tonne" | "tonnes" | "吨" => Some(Unit::Tonne),
        "oz" | "ounce" | "ounces" | "盎司" => Some(Unit::Ounce),
        "lb" | "lbs" | "pound" | "pounds" | "磅" => Some(Unit::Pound),
        "jin" | "斤" => Some(Unit::Jin),
        // Temperature
        "c" | "°c" | "celsius" | "摄氏度" | "度" if normalized != "度" => Some(Unit::Celsius),
        "f" | "°f" | "fahrenheit" | "华氏度" => Some(Unit::Fahrenheit),
        "k" | "kelvin" | "开尔文" => Some(Unit::Kelvin),
        // Data
        "bit" | "bits" => Some(Unit::Bit),
        "b" | "byte" | "bytes" | "字节" => Some(Unit::Byte),
        "kb" => Some(Unit::Kb),
        "mb" => Some(Unit::Mb),
        "gb" => Some(Unit::Gb),
        "tb" => Some(Unit::Tb),
        "pb" => Some(Unit::Pb),
        "kib" => Some(Unit::Kib),
        "mib" => Some(Unit::Mib),
        "gib" => Some(Unit::Gib),
        "tib" => Some(Unit::Tib),
        "pib" => Some(Unit::Pib),
        // Time
        "ms" | "millisecond" | "milliseconds" | "毫秒" => Some(Unit::Ms),
        "s" | "sec" | "secs" | "second" | "seconds" | "秒" => Some(Unit::Sec),
        "min" | "mins" | "minute" | "minutes" | "分" | "分钟" => Some(Unit::Min),
        "h" | "hr" | "hrs" | "hour" | "hours" | "小时" | "时" => Some(Unit::Hour),
        "d" | "day" | "days" | "天" => Some(Unit::Day),
        "w" | "wk" | "wks" | "week" | "weeks" | "周" | "星期" => Some(Unit::Week),
        "mo" | "month" | "months" | "月" => Some(Unit::Month),
        "y" | "yr" | "yrs" | "year" | "years" | "年" => Some(Unit::Year),
        // Speed
        "m/s" | "mps" => Some(Unit::Mps),
        "km/h" | "kph" | "kmh" => Some(Unit::Kph),
        "mph" => Some(Unit::Mph),
        "kn" | "knot" | "knots" | "节" => Some(Unit::Knot),
        // Area
        "mm2" | "mm²" | "sqmm" | "平方毫米" => Some(Unit::Mm2),
        "cm2" | "cm²" | "sqcm" | "平方厘米" => Some(Unit::Cm2),
        "dm2" | "dm²" | "sqdm" | "平方分米" => Some(Unit::Dm2),
        "m2" | "m²" | "sqm" | "平方米" | "平米" => Some(Unit::M2),
        "km2" | "km²" | "sqkm" | "平方公里" | "平方千米" => Some(Unit::Km2),
        "ha" | "hectare" | "hectares" | "公顷" => Some(Unit::Hectare),
        "acre" | "acres" | "英亩" => Some(Unit::Acre),
        "sqin" | "in2" | "in²" | "平方英寸" => Some(Unit::SqIn),
        "sqft" | "ft2" | "ft²" | "平方英尺" => Some(Unit::SqFt),
        "mu" | "亩" => Some(Unit::Mu),
        // Volume
        "mm3" | "mm³" | "立方毫米" => Some(Unit::Mm3),
        "cm3" | "cm³" | "cc" | "立方厘米" => Some(Unit::Cm3),
        "dm3" | "dm³" | "立方分米" => Some(Unit::Dm3),
        "ml" | "milliliter" | "milliliters" | "毫升" => Some(Unit::Ml),
        "l" | "liter" | "liters" | "litre" | "litres" | "升" => Some(Unit::Liter),
        "gal" | "gallon" | "gallons" | "加仑" => Some(Unit::Gallon),
        "qt" | "quart" | "quarts" => Some(Unit::Quart),
        "pt" | "pint" | "pints" => Some(Unit::Pint),
        "cup" | "cups" => Some(Unit::Cup),
        "floz" | "fl.oz" => Some(Unit::FlOz),
        "in3" | "in³" | "cuin" | "立方英寸" => Some(Unit::CuIn),
        "ft3" | "ft³" | "cuft" | "立方英尺" => Some(Unit::CuFt),
        "m3" | "m³" | "立方米" | "方" => Some(Unit::M3),
        "km3" | "km³" | "立方千米" | "立方公里" => Some(Unit::Km3),
        // Angle
        "deg" | "°" | "degree" | "degrees" | "度" => Some(Unit::Degree),
        "rad" | "radian" | "radians" | "弧度" => Some(Unit::Radian),
        _ => None,
    }
}
