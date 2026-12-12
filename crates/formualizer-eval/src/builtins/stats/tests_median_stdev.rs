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
