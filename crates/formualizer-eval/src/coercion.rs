use formualizer_common::{DateSystem, ExcelError, ExcelErrorKind, LiteralValue};

/// Centralized coercion and error policy utilities (Milestone 7).
/// These functions implement invariant, Excel-compatible coercions and
/// numeric sanitization. They should be used by the interpreter, builtins,
/// and evaluation pipelines (map/fold/window) instead of ad-hoc parsing.
/// Strict numeric coercion.
/// - Accepts Number/Int/Boolean/Empty/Date-like serial-bearing variants
/// - Rejects Text (returns #VALUE!)
pub fn to_number_strict(value: &LiteralValue) -> Result<f64, ExcelError> {
    match value {
        LiteralValue::Number(n) => Ok(*n),
        LiteralValue::Int(i) => Ok(*i as f64),
        LiteralValue::Boolean(b) => Ok(if *b { 1.0 } else { 0.0 }),
        LiteralValue::Empty => Ok(0.0),
        // Date/time/duration map to serials
        other if other.as_serial_number().is_some() => Ok(other.as_serial_number().unwrap()),
        LiteralValue::Error(e) => Err(e.clone()),
        _ => Err(ExcelError::new(ExcelErrorKind::Value)
            .with_message("Cannot convert to number (strict)")),
    }
}

/// Lenient numeric coercion.
/// - As strict, but also parses numeric text using ASCII/invariant rules
pub fn to_number_lenient(value: &LiteralValue) -> Result<f64, ExcelError> {
    match value {
        LiteralValue::Text(s) => crate::locale::Locale::invariant()
            .parse_number_invariant(s)
            .ok_or_else(|| {
                ExcelError::new(ExcelErrorKind::Value)
                    .with_message(format!("Cannot convert '{s}' to number"))
            }),
        _ => to_number_strict(value),
    }
}

/// Date or time text as a serial, the way arithmetic, date functions,
/// holiday lists and criteria read a text cell, so `YEAR(A1)` and `A1+0`
/// agree. The text is read uppercased, so that the result does not depend on
/// case: the parser takes only an uppercase ISO `T`, while month names and
/// AM/PM are case-insensitive anyway, and lowercased copies of a cell (as
/// criteria fast paths hold) read alike. So `"1999-10-26t00:00"` is a date,
/// as in Google Sheets.
///
/// Where Excel 2609 errors but Google Sheets reads the text, this follows
/// Sheets (#576): ISO text with a `T` separator (`"1999-10-26T00:00"`) is a
/// date. A date before the epoch (`"1/1/1899"`) is not, as in Excel: it is
/// `#VALUE!` in arithmetic and the date functions.
///
/// Text naming the 1900 date system's fictitious 1900-02-29 is serial 60.
pub(crate) fn date_text_serial(system: DateSystem, text: &str) -> Option<f64> {
    if !text.bytes().any(|b| b.is_ascii_digit()) {
        return None;
    }
    let text = if text.contains('t') {
        std::borrow::Cow::Owned(text.to_ascii_uppercase())
    } else {
        std::borrow::Cow::Borrowed(text)
    };
    formualizer_common::parse_excel_datetime_text_to_serial_for(system, &text)
}

/// Lenient serial coercion for arguments that Excel reads as a date.
///
/// As [`to_number_lenient`], except that date-bearing literals are converted
/// to serials in the workbook's date system, and text that is not a number is
/// parsed as date/time text (`"10/26/1999"`, `"1999-10-27"`), as Excel's date
/// functions do (`YEAR("10/26/1999")` is 1999). Numeric text is read with the
/// cell-entry grammar (`"1,000"`, `"$45000"`, `"(3)"`, `"1 1/2"`) first. Both
/// parses are the ones the arithmetic operators use, so `YEAR(A1)` and `A1+0`
/// agree on what a text cell means.
pub fn to_serial_lenient(value: &LiteralValue, system: DateSystem) -> Result<f64, ExcelError> {
    match value {
        LiteralValue::Date(_)
        | LiteralValue::DateTime(_)
        | LiteralValue::Time(_)
        | LiteralValue::Duration(_) => value.as_serial_number_for(system).ok_or_else(|| {
            ExcelError::new(ExcelErrorKind::Value)
                .with_message("Cannot convert to date/time serial")
        }),
        LiteralValue::Text(s) => crate::locale::Locale::invariant()
            .parse_formatted_number(s)
            .or_else(|| date_text_serial(system, s))
            .ok_or_else(|| {
                ExcelError::new(ExcelErrorKind::Value)
                    .with_message(format!("Cannot convert '{s}' to a date serial"))
            }),
        _ => to_number_lenient(value),
    }
}

/// Strict numeric coercion that resolves temporal values in a date system.
///
/// Identical to [`to_number_strict`] except that date-bearing literals are
/// converted to serials using the workbook's date system instead of the
/// implicit Excel-1900 default. Unlike [`to_serial_lenient`] it does **not**
/// parse numeric text, so callers that reject text today keep rejecting it.
///
/// This is the coercion financial builtins want for arguments Excel treats as
/// plain numbers on the sheet: a date cell *is* a number there, so a
/// `Date`/`DateTime`/`Time`/`Duration` literal must become its serial rather
/// than being dropped or rejected.
pub(crate) fn to_serial_strict(
    value: &LiteralValue,
    system: DateSystem,
) -> Result<f64, ExcelError> {
    match value {
        LiteralValue::Date(_)
        | LiteralValue::DateTime(_)
        | LiteralValue::Time(_)
        | LiteralValue::Duration(_) => value.as_serial_number_for(system).ok_or_else(|| {
            ExcelError::new(ExcelErrorKind::Value)
                .with_message("Cannot convert to date/time serial")
        }),
        _ => to_number_strict(value),
    }
}

/// A scalar numeric argument of a function that does not take arrays, such
/// as FV's `rate` or PRICE's `settlement`.
///
/// Excel converts text in such an argument as it would in a cell: numeric
/// text with the cell-entry grammar (`FV("5%",10,-100)` uses a rate of 0.05)
/// and date/time text to its serial, exactly as the arithmetic operators do;
/// other text is `#VALUE!`. Date-bearing literals are serials in `system`
/// ([`to_serial_strict`]).
pub(crate) fn to_number_arg(value: &LiteralValue, system: DateSystem) -> Result<f64, ExcelError> {
    match value {
        LiteralValue::Text(_) => {
            to_arithmetic_number_with_locale(value, &crate::locale::Locale::invariant(), system)
                .map_err(|_| {
                    ExcelError::new(ExcelErrorKind::Value)
                        .with_message("Cannot convert text argument to number")
                })
        }
        _ => to_serial_strict(value, system),
    }
}

/// Context-aware lenient numeric coercion using locale.
pub fn to_number_lenient_with_locale(
    value: &LiteralValue,
    loc: &crate::locale::Locale,
) -> Result<f64, ExcelError> {
    match value {
        LiteralValue::Text(s) => loc.parse_number_invariant(s).ok_or_else(|| {
            ExcelError::new(ExcelErrorKind::Value)
                .with_message(format!("Cannot convert '{s}' to number"))
        }),
        _ => to_number_strict(value),
    }
}

/// Numeric coercion for arithmetic operators.
///
/// This deliberately extends only the operator boundary: numeric text is
/// parsed first with Excel's cell-entry grammar
/// ([`Locale::parse_formatted_number`](crate::locale::Locale::parse_formatted_number):
/// `"1,000"+0` is 1000, `"(3)"+0` is -3, `"1 1/2"+0` is 1.5), then date/time text is
/// parsed by `formualizer-common` and encoded in the workbook's date system.
/// Aggregate arguments, comparisons, criteria, and functions such as `N`
/// continue to use their existing coercion policies.
pub(crate) fn to_arithmetic_number_with_locale(
    value: &LiteralValue,
    loc: &crate::locale::Locale,
    system: DateSystem,
) -> Result<f64, ExcelError> {
    match value {
        LiteralValue::Text(s) => loc
            .parse_formatted_number(s)
            .or_else(|| date_text_serial(system, s))
            .ok_or_else(|| {
                ExcelError::new(ExcelErrorKind::Value)
                    .with_message(format!("Cannot convert '{s}' to arithmetic operand"))
            }),
        LiteralValue::Date(_)
        | LiteralValue::DateTime(_)
        | LiteralValue::Time(_)
        | LiteralValue::Duration(_) => value.as_serial_number_for(system).ok_or_else(|| {
            ExcelError::new(ExcelErrorKind::Value)
                .with_message("Cannot convert date/time to arithmetic operand")
        }),
        _ => to_number_strict(value),
    }
}

/// Logical coercion.
/// - Accepts Boolean
/// - Numbers: nonzero → true, zero → false
/// - Text: "TRUE"/"FALSE" (ASCII case-insensitive)
pub fn to_logical(value: &LiteralValue) -> Result<bool, ExcelError> {
    match value {
        LiteralValue::Boolean(b) => Ok(*b),
        LiteralValue::Number(n) => Ok(*n != 0.0),
        LiteralValue::Int(i) => Ok(*i != 0),
        LiteralValue::Text(s) => match s.to_ascii_lowercase().as_str() {
            "true" => Ok(true),
            "false" => Ok(false),
            _ => Err(ExcelError::new(ExcelErrorKind::Value)
                .with_message("Cannot convert text to logical")),
        },
        LiteralValue::Empty => Ok(false),
        LiteralValue::Error(e) => Err(e.clone()),
        _ => Err(ExcelError::new(ExcelErrorKind::Value).with_message("Cannot convert to logical")),
    }
}

/// A number as Excel turns it into text (`=A1&""`, `LEN`, `EXACT`, ...):
/// the General format without a column width, i.e. C's `%.15G`.
///
/// - At most 15 significant digits, rounded from the binary value, with
///   trailing fractional zeros dropped: `0.1+0.2` is `"0.3"` and `1/3` is
///   `"0.333333333333333"`.
/// - E notation when the (rounded) decimal exponent is outside `-4..15`,
///   with a sign and at least two exponent digits: `1E+15`, `1E-05`,
///   `1.23456789012346E+17`, `1E+100`, while `100000000000000` (1E14) and
///   `0.0001` stay plain. (A 16-digit card number concatenated in Excel
///   famously becomes `1.23456789012346E+15`.)
/// - Excel has no negative zero: `-0` is `"0"`.
pub(crate) fn number_to_text(n: f64) -> String {
    if n == 0.0 {
        return "0".to_string();
    }
    if !n.is_finite() {
        return n.to_string();
    }
    // Whole numbers below 1E15 print exactly: every such value has at most
    // 15 digits and converts to `i64` without loss.
    if n.fract() == 0.0 && n.abs() < 1e15 {
        return (n as i64).to_string();
    }
    // Round to 15 significant digits first: the exponent is the rounded one
    // (9.999999999999999E14 prints as 1E+15).
    let sci = format!("{n:.14e}");
    let Some((mantissa, exponent)) = sci.split_once('e') else {
        return sci;
    };
    let Ok(exponent) = exponent.parse::<i32>() else {
        return sci;
    };
    fn trim_fraction(s: &str) -> &str {
        if s.contains('.') {
            s.trim_end_matches('0').trim_end_matches('.')
        } else {
            s
        }
    }
    if (-4..15).contains(&exponent) {
        let decimals = (14 - exponent) as usize;
        trim_fraction(&format!("{n:.decimals$}")).to_string()
    } else {
        let sign = if exponent < 0 { '-' } else { '+' };
        format!(
            "{}E{sign}{:02}",
            trim_fraction(mantissa),
            exponent.unsigned_abs()
        )
    }
}

/// Invariant textification for comparisons/concatenation.
pub fn to_text_invariant(value: &LiteralValue) -> String {
    match value {
        LiteralValue::Text(s) => s.clone(),
        LiteralValue::Number(n) => number_to_text(*n),
        LiteralValue::Int(i) => number_to_text(*i as f64),
        LiteralValue::Boolean(b) => if *b { "TRUE" } else { "FALSE" }.into(),
        LiteralValue::Error(e) => e.to_string(),
        LiteralValue::Empty => "".into(),
        // Dates/times/durations are stored as serial numbers in spreadsheet engines.
        // Use invariant numeric serialization so downstream consumers (e.g., criteria strings
        // like ">="&A1) parse consistently.
        LiteralValue::Date(_)
        | LiteralValue::DateTime(_)
        | LiteralValue::Time(_)
        | LiteralValue::Duration(_) => value.as_serial_number().unwrap_or(0.0).to_string(),
        other => format!("{other:?}"),
    }
}

/// Numeric sanitization: NaN/Inf → #NUM!, `-0.0` → `+0.0` (Excel never exposes negative zero).
pub fn sanitize_numeric(n: f64) -> Result<f64, ExcelError> {
    if n.is_nan() || n.is_infinite() {
        return Err(ExcelError::new_num());
    }
    Ok(if n == 0.0 { 0.0 } else { n })
}

/// Coerce to Excel serial (date/time/duration) or error.
pub fn to_datetime_serial(value: &LiteralValue) -> Result<f64, ExcelError> {
    match value.as_serial_number() {
        Some(n) => Ok(n),
        None => Err(ExcelError::new(ExcelErrorKind::Value)
            .with_message("Cannot convert to date/time serial")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn number_to_text_uses_15_significant_digits() {
        assert_eq!(number_to_text(0.1 + 0.2), "0.3");
        assert_eq!(number_to_text(1.1 * 1.1), "1.21");
        assert_eq!(number_to_text(1.0 / 3.0), "0.333333333333333");
        assert_eq!(number_to_text(5.0), "5");
        assert_eq!(number_to_text(-2.5), "-2.5");
    }

    #[test]
    fn number_to_text_edge_values() {
        assert_eq!(number_to_text(-0.0), "0");
        assert_eq!(number_to_text(1e20), "1E+20");
        assert_eq!(number_to_text(f64::MAX), "1.79769313486232E+308");
        assert_eq!(number_to_text(f64::MIN), "-1.79769313486232E+308");
    }

    #[test]
    fn number_to_text_is_excel_general() {
        // C's `%.15G`: E notation outside 1E-4 <= |x| < 1E15.
        for (n, want) in [
            (1e14, "100000000000000"),
            (999_999_999_999_999.0, "999999999999999"),
            (1e15, "1E+15"),
            (1.23e15, "1.23E+15"),
            (9.999_999_999_999_999e14, "1E+15"),
            (1_234_567_890_123_456.0, "1.23456789012346E+15"),
            (123_456_789_012_345_678.0, "1.23456789012346E+17"),
            (1e19, "1E+19"),
            (-1e20, "-1E+20"),
            (1e100, "1E+100"),
            (0.0001, "0.0001"),
            (1.234_567_890_123_456_7e-4, "0.000123456789012346"),
            (1e-5, "1E-05"),
            (-2.5e-7, "-2.5E-07"),
            (1e-15, "1E-15"),
            (1e-19, "1E-19"),
            (1.0 / 3.0 * 1e-20, "3.33333333333333E-21"),
            (1e-300, "1E-300"),
            (f64::MIN_POSITIVE, "2.2250738585072E-308"),
            (5e-324, "4.94065645841247E-324"),
        ] {
            assert_eq!(number_to_text(n), want, "{n:e}");
        }
        assert_eq!(
            to_text_invariant(&LiteralValue::Int(1_000_000_000_000_000)),
            "1E+15"
        );
        assert_eq!(to_text_invariant(&LiteralValue::Int(-42)), "-42");
    }

    #[test]
    fn number_lenient_parses_text_and_booleans() {
        assert_eq!(
            to_number_lenient(&LiteralValue::Text(" 42 ".into())).unwrap(),
            42.0
        );
        assert_eq!(
            to_number_lenient(&LiteralValue::Boolean(true)).unwrap(),
            1.0
        );
        assert_eq!(to_number_lenient(&LiteralValue::Empty).unwrap(), 0.0);
    }

    #[test]
    fn number_lenient_parses_percent_text() {
        assert_eq!(
            to_number_lenient(&LiteralValue::Text("90%".into())).unwrap(),
            0.9
        );
        assert_eq!(
            to_number_lenient(&LiteralValue::Text(" 90.5% ".into())).unwrap(),
            0.905
        );
        assert!(to_number_lenient(&LiteralValue::Text("abc%".into())).is_err());
    }

    #[test]
    fn number_strict_rejects_text() {
        assert!(to_number_strict(&LiteralValue::Text("1".into())).is_err());
    }

    #[test]
    fn logical_from_number_and_text() {
        assert!(to_logical(&LiteralValue::Int(5)).unwrap());
        assert!(!to_logical(&LiteralValue::Number(0.0)).unwrap());
        assert!(to_logical(&LiteralValue::Text("TRUE".into())).unwrap());
        assert!(to_logical(&LiteralValue::Text("true".into())).unwrap());
        assert!(to_logical(&LiteralValue::Text(" True ".into())).is_err());
    }

    #[test]
    fn sanitize_numeric_nan_inf() {
        assert!(sanitize_numeric(f64::NAN).is_err());
        assert!(sanitize_numeric(f64::INFINITY).is_err());
        assert_eq!(sanitize_numeric(1.5).unwrap(), 1.5);
    }
}
