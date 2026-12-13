//! MEDIAN / STDEV / VAR Excel parity: direct text arguments, overflow and
//! underflow of the midpoint and of squared deviations, and the exact
//! (mean-refined, two-pass) sum of squares.

use crate::test_workbook::TestWorkbook;
use formualizer_common::{ExcelErrorKind, LiteralValue};

fn eval(formula: &str) -> LiteralValue {
    crate::builtins::load_builtins();
    let ast = formualizer_parse::parser::parse(formula).unwrap();
    match TestWorkbook::new().interpreter().evaluate_ast(&ast) {
        Ok(value) => value.into_literal(),
        Err(error) => LiteralValue::Error(error),
    }
}

#[track_caller]
fn assert_bits(cases: &[(&str, f64)]) {
    for &(formula, expected) in cases {
        match eval(formula) {
            LiteralValue::Number(got) => {
                assert_eq!(got.to_bits(), expected.to_bits(), "{formula}: {got:e}")
            }
            other => panic!("{formula}: expected {expected:e}, got {other:?}"),
        }
    }
}

#[track_caller]
fn assert_error(cases: &[(&str, ExcelErrorKind)]) {
    for &(formula, kind) in cases {
        match eval(formula) {
            LiteralValue::Error(e) => assert_eq!(e.kind, kind, "{formula}"),
            other => panic!("{formula}: expected {kind:?}, got {other:?}"),
        }
    }
}

#[test]
fn direct_non_numeric_text_is_value_error() {
    assert_error(&[
        ("=MEDIAN(1,\"abc\")", ExcelErrorKind::Value),
        ("=STDEV.S(1,\"abc\")", ExcelErrorKind::Value),
        ("=STDEV.P(1,\"abc\")", ExcelErrorKind::Value),
        ("=VAR.S(1,2,\"abc\")", ExcelErrorKind::Value),
    ]);
    // Numeric text and logicals typed as arguments still coerce.
    assert_bits(&[("=MEDIAN(1,\"12\",TRUE,FALSE)", 1.0)]);
}

#[test]
fn median_midpoint_does_not_overflow() {
    assert_bits(&[
        ("=MEDIAN(1E308,1E308)", 1e308),
        ("=MEDIAN(-1E308,-1E308)", -1e308),
        ("=MEDIAN(1,2,10,12)", 6.0),
        ("=MEDIAN(-5E-324,0)", 0.0),
    ]);
}

#[test]
fn stdev_and_var_use_the_refined_two_pass_sum_of_squares() {
    assert_bits(&[
        (
            "=STDEV.S(-1000,200,300,400,500,100,-50)",
            503.91325784163627,
        ),
        ("=STDEV(-1000,200,300,400,500,100,-50)", 503.91325784163627),
        (
            "=STDEV.P(-1000,200,300,400,500,100,-50)",
            466.53302265165513,
        ),
        ("=STDEVP(-1000,200,300,400,500,100,-50)", 466.53302265165513),
        ("=STDEV.S(2,4,6)", 2.0),
    ]);
    // Identical values have no spread at all (the naive mean of 0.1 x3 is
    // one ULP above 0.1).
    for f in ["STDEV.S", "STDEV", "STDEV.P", "STDEVP", "VAR.S", "VAR.P"] {
        assert_bits(&[(&format!("={f}(0.1,0.1,0.1)"), 0.0)]);
    }
}

#[test]
fn stdev_rescales_huge_and_tiny_values() {
    assert_bits(&[
        ("=STDEV.S(1E308,-1E308,1E308)", 1.1547005383792517e308),
        ("=STDEV(1E-300,-1E-300,1E-300)", 1.1547005383792516e-300),
        ("=STDEV.P(1E308,-1E308,1E308)", 9.428090415820635e307),
        ("=STDEVP(1E-300,-1E-300,1E-300)", 9.428090415820633e-301),
    ]);
    // A variance past the f64 range is a true #NUM!.
    assert_error(&[("=VAR.S(1E200,-1E200)", ExcelErrorKind::Num)]);
}

#[track_caller]
fn assert_value(cases: &[(&str, LiteralValue)]) {
    for (formula, expected) in cases {
        assert_eq!(&eval(formula), expected, "{formula}");
    }
}

fn column(values: &[f64]) -> LiteralValue {
    LiteralValue::Array(
        values
            .iter()
            .map(|&v| vec![LiteralValue::Number(v)])
            .collect(),
    )
}

/// Direct text to an array/ref parameter is not a number list: the #VALUE!
/// rule above must not leak into LARGE, SMALL, RANK, PERCENTILE, QUARTILE or
/// FREQUENCY, which share the collector. A scalar passed for an array is a
/// one-element array and non-numeric text in an array is ignored, so these
/// keep their results from before the MEDIAN/STDEV/VAR change.
#[test]
fn array_parameters_ignore_direct_non_numeric_text() {
    assert_error(&[
        // No numeric data: #NUM!, not #VALUE!.
        ("=LARGE(\"abc\",1)", ExcelErrorKind::Num),
        ("=SMALL(\"abc\",1)", ExcelErrorKind::Num),
        ("=PERCENTILE(\"abc\",0.5)", ExcelErrorKind::Num),
        ("=PERCENTILE.INC(\"abc\",0.5)", ExcelErrorKind::Num),
        ("=PERCENTILE.EXC(\"abc\",0.5)", ExcelErrorKind::Num),
        ("=QUARTILE(\"abc\",1)", ExcelErrorKind::Num),
        // No value in ref equals the number: #N/A.
        ("=RANK(1,\"abc\")", ExcelErrorKind::Na),
        ("=RANK.EQ(1,\"abc\")", ExcelErrorKind::Na),
        ("=RANK.AVG(1,\"abc\")", ExcelErrorKind::Na),
        // A non-numeric number argument to RANK is still #N/A.
        ("=RANK(\"abc\",{1,2})", ExcelErrorKind::Na),
    ]);
    assert_bits(&[
        // Text inside an array is ignored; numbers around it still count.
        ("=LARGE({1,\"abc\",3},1)", 3.0),
        ("=SMALL({1,\"abc\",3},1)", 1.0),
        ("=PERCENTILE({1,\"abc\",3},0.5)", 2.0),
        ("=RANK(3,{1,\"abc\",3})", 1.0),
        // A scalar number or numeric text is a one-element array.
        ("=LARGE(5,1)", 5.0),
        ("=LARGE(\"5\",1)", 5.0),
        ("=PERCENTILE.INC(\"5\",0.5)", 5.0),
    ]);
    assert_value(&[
        // Text data counts nothing; one bin plus the overflow bucket.
        ("=FREQUENCY(\"abc\",1)", column(&[0.0, 0.0])),
        // Text bins are no bins: everything lands in the overflow bucket.
        ("=FREQUENCY({1,2,3},\"abc\")", column(&[3.0])),
        (
            "=FREQUENCY({1,\"abc\",12},{1,10})",
            column(&[1.0, 0.0, 1.0]),
        ),
    ]);
}

/// The number-list functions that share the collector still reject direct
/// non-numeric text.
#[test]
fn number_list_functions_reject_direct_non_numeric_text() {
    assert_error(&[
        ("=MEDIAN(\"abc\")", ExcelErrorKind::Value),
        ("=MODE.SNGL(1,1,\"abc\")", ExcelErrorKind::Value),
        ("=GEOMEAN(1,\"abc\")", ExcelErrorKind::Value),
        ("=DEVSQ(1,\"abc\")", ExcelErrorKind::Value),
    ]);
    // Text inside an array literal stays ignored for number lists too.
    assert_bits(&[("=MEDIAN({1,\"abc\",3})", 2.0)]);
}
