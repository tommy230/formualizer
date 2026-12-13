/// Locale contract for the engine.
///
/// Milestone 0 intentionally uses an invariant locale:
///
/// - Numeric parsing is ASCII/invariant only (`.` decimal separator; no thousands separators),
///   with support for trailing percent suffix (`"90%" -> 0.9`).
/// - Strings are case-folded with ASCII-only rules (`to_ascii_lowercase`).
///
/// This means locale-dependent inputs like `"1.234,56"` are *not* interpreted as numbers.
/// Callers should surface `#VALUE!` for locale-dependent numeric coercions (e.g. `VALUE()`)
/// rather than silently producing a wrong number.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct Locale;

impl Locale {
    pub const fn invariant() -> Self {
        Locale
    }

    /// Parse a number using invariant rules (ASCII, dot decimal separator).
    ///
    /// Also supports percent-suffixed numeric text (e.g. "90%" -> 0.9),
    /// matching spreadsheet numeric-coercion behavior in numeric contexts.
    ///
    /// Only finite numbers are numbers to Excel: the spellings Rust's float
    /// parser also accepts (`"NaN"`, `"inf"`, `"-Infinity"`) and text that
    /// overflows (`"1e400"`) are rejected, so they stay text (`#VALUE!` in
    /// arithmetic).
    pub fn parse_number_invariant(&self, s: &str) -> Option<f64> {
        let trimmed = s.trim();
        let n = if let Some(without_pct) = trimmed.strip_suffix('%') {
            without_pct.trim().parse::<f64>().ok()? / 100.0
        } else {
            trimmed.parse::<f64>().ok()?
        };
        n.is_finite().then_some(n)
    }

    /// Parse numeric text with Excel's en-US cell-entry grammar, the one the
    /// arithmetic operators and `VALUE` share ("text that would be accepted
    /// as a number in a cell"): plain or percent numbers, thousands groups
    /// (`"1,000"`), a currency sign before or after the sign (`"$3"`,
    /// `"-$5"`, `"$-5"`), accounting negatives (`"(3)"`, `"($1,234.50)"`)
    /// and mixed fractions (`"1 1/2"`, `"-1 1/2"`). Malformed spellings
    /// (`"1,23"`, `"$$3"`, `"((3))"`, `"(-3)"`, `"1 1/0"`) are `None`.
    /// Date and time text is left to the caller.
    pub(crate) fn parse_formatted_number(&self, text: &str) -> Option<f64> {
        let n = if let Some(n) = self.parse_signed_grouped_number(text) {
            n
        } else {
            let t = text.trim();
            if let Some(inner) = t.strip_prefix('(').and_then(|r| r.strip_suffix(')')) {
                // The parenthesised amount is unsigned and unpadded.
                let amount = inner.strip_prefix('$').unwrap_or(inner);
                if amount.starts_with(['-', '+', '$', '('])
                    || amount.starts_with(char::is_whitespace)
                    || amount.ends_with(char::is_whitespace)
                    || inner.starts_with(char::is_whitespace)
                {
                    return None;
                }
                // `0.0 - n`, not `-n`: `"(0)"` is 0, never a negative zero.
                0.0 - self.parse_signed_grouped_number(amount)?
            } else if let Some(rest) = t.strip_prefix('$') {
                // A sign after the currency sign: `"$-5"`, `"$+5"`.
                let (negative, amount) = match rest.strip_prefix('-') {
                    Some(amount) => (true, amount),
                    None => (false, rest.strip_prefix('+')?),
                };
                if amount.starts_with(['-', '+', '$']) || amount.starts_with(char::is_whitespace) {
                    return None;
                }
                let n = self.parse_signed_grouped_number(amount)?;
                if negative { 0.0 - n } else { n }
            } else {
                mixed_fraction(t)?
            }
        };
        n.is_finite().then_some(n)
    }

    /// Plain, percent, grouped (`"1,000"`) and currency (`"$3"`, `"-$3"`)
    /// numbers.
    fn parse_signed_grouped_number(&self, text: &str) -> Option<f64> {
        if let Some(n) = self.parse_number_invariant(text) {
            return Some(n);
        }

        let text = text.trim();
        let (negative, text) = match text.strip_prefix('-') {
            Some(rest) => (true, rest),
            None => (false, text.strip_prefix('+').unwrap_or(text)),
        };
        let text = text.strip_prefix('$').unwrap_or(text).trim_start();
        if text.starts_with(['+', '-']) {
            return None;
        }
        let integer_end = text.find(['.', 'e', 'E', '%']).unwrap_or(text.len());
        let (integer, suffix) = text.split_at(integer_end);
        if integer.contains(',') {
            let mut groups = integer.split(',');
            let first = groups.next()?;
            if first.is_empty()
                || first.len() > 3
                || !first.bytes().all(|b| b.is_ascii_digit())
                || !groups.all(|g| g.len() == 3 && g.bytes().all(|b| b.is_ascii_digit()))
            {
                return None;
            }
        }
        let mut normalized = integer.replace(',', "");
        normalized.push_str(suffix);
        self.parse_number_invariant(&normalized)
            .map(|n| if negative { -n } else { n })
    }

    /// Case folding for comparisons; invariant = ASCII lower.
    pub fn fold_case_invariant(&self, s: &str) -> String {
        s.to_ascii_lowercase()
    }
}

/// Excel's mixed fraction: `"1 1/2"` is 1.5 and `"-1 1/2"` is -1.5. An
/// optionally signed whole number, exactly one space, then unsigned
/// `numerator/denominator` digits; a zero denominator is not a number.
fn mixed_fraction(t: &str) -> Option<f64> {
    let (negative, body) = match t.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, t.strip_prefix('+').unwrap_or(t)),
    };
    let (whole, fraction) = body.split_once(' ')?;
    let (numerator, denominator) = fraction.split_once('/')?;
    let digits = |p: &str| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit());
    if !(digits(whole) && digits(numerator) && digits(denominator)) {
        return None;
    }
    let denominator: f64 = denominator.parse().ok()?;
    if denominator == 0.0 {
        return None;
    }
    let n = whole.parse::<f64>().ok()? + numerator.parse::<f64>().ok()? / denominator;
    Some(if negative { 0.0 - n } else { n })
}

#[cfg(test)]
mod tests {
    use super::Locale;

    #[test]
    fn parse_number_invariant_supports_percent_suffix() {
        let loc = Locale::invariant();
        assert_eq!(loc.parse_number_invariant("90%"), Some(0.9));
        assert_eq!(loc.parse_number_invariant(" 90.5% "), Some(0.905));
        assert_eq!(loc.parse_number_invariant("90 %"), Some(0.9));
    }

    #[test]
    fn parse_number_invariant_rejects_non_finite_spellings() {
        let loc = Locale::invariant();
        for text in [
            "NaN",
            "nan",
            "-NaN",
            "inf",
            "+inf",
            "-inf",
            "Infinity",
            "-infinity",
            "nan%",
            "1e400",
            "-1e400",
        ] {
            assert_eq!(loc.parse_number_invariant(text), None, "{text}");
        }
        assert_eq!(loc.parse_number_invariant("1e5"), Some(100_000.0));
        assert_eq!(loc.parse_number_invariant("-.5"), Some(-0.5));
    }

    #[test]
    fn parse_number_invariant_rejects_invalid_percent_text() {
        let loc = Locale::invariant();
        assert_eq!(loc.parse_number_invariant("abc%"), None);
        assert_eq!(loc.parse_number_invariant("%"), None);
        assert_eq!(loc.parse_number_invariant("90% trailing"), None);
    }

    #[test]
    fn parse_formatted_number_reads_the_cell_entry_grammar() {
        let loc = Locale::invariant();
        for (text, expected) in [
            ("1,000", 1000.0),
            ("$45000", 45000.0),
            ("-$5", -5.0),
            ("$-5", -5.0),
            ("$+5", 5.0),
            ("(3)", -3.0),
            ("($1,234.50)", -1234.5),
            ("(0)", 0.0),
            ("1 1/2", 1.5),
            ("-1 1/2", -1.5),
            ("50%", 0.5),
        ] {
            assert_eq!(loc.parse_formatted_number(text), Some(expected), "{text}");
        }
        assert!(
            loc.parse_formatted_number("(0)")
                .unwrap()
                .is_sign_positive()
        );
        for text in [
            "1,23", "$$3", "((3))", "(-3)", "( 3)", "(3 )", "$--1", "$ -1", "1 1/0", "1  1/2",
            "1 -1/2", "abc", "",
        ] {
            assert_eq!(loc.parse_formatted_number(text), None, "{text}");
        }
    }
}
