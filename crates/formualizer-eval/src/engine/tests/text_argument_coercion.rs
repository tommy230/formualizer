//! Text in scalar arguments converts as Excel converts a cell entry: numeric
//! text with the cell-entry grammar (`"1,000"`, `"$45000"`, `"(3)"`,
//! `"1 1/2"`, `"5%"`), date text to its serial, and `"TRUE"` / `"FALSE"` to a
//! logical where a logical is expected.

use crate::engine::{Engine, EvalConfig};
use crate::test_workbook::TestWorkbook;
use formualizer_common::{ExcelErrorKind, LiteralValue};
use formualizer_parse::parser::parse;

fn eval(formula: &str) -> LiteralValue {
    let mut engine = Engine::new(TestWorkbook::new(), EvalConfig::default());
    engine
        .set_cell_formula("Sheet1", 1, 1, parse(formula).unwrap())
        .unwrap();
    engine.evaluate_all().unwrap();
    engine
        .get_cell_value("Sheet1", 1, 1)
        .unwrap_or(LiteralValue::Empty)
}

fn number(formula: &str) -> f64 {
    match eval(formula) {
        LiteralValue::Number(n) => n,
        LiteralValue::Int(i) => i as f64,
        other => panic!("{formula}: expected a number, got {other:?}"),
    }
}

fn error(formula: &str) -> ExcelErrorKind {
    match eval(formula) {
        LiteralValue::Error(e) => e.kind,
        other => panic!("{formula}: expected an error, got {other:?}"),
    }
}

#[test]
fn value_and_arithmetic_read_the_cell_entry_grammar() {
    for (formula, expected) in [
        ("=VALUE(\"(3)\")", -3.0),
        ("=VALUE(\"1 1/2\")", 1.5),
        ("=VALUE(\"$-5\")", -5.0),
        ("=VALUE(\"($1,234.50)\")", -1234.5),
        ("=\"(3)\"+0", -3.0),
        ("=\"1 1/2\"+0", 1.5),
        ("=\"$-5\"+0", -5.0),
    ] {
        assert_eq!(number(formula), expected, "{formula}");
    }
    for formula in [
        "=VALUE(\"((3))\")",
        "=VALUE(\"(-3)\")",
        "=VALUE(\"$$3\")",
        "=\"1 1/0\"+0",
    ] {
        assert_eq!(error(formula), ExcelErrorKind::Value, "{formula}");
    }
}

#[test]
fn date_arguments_read_numeric_text_before_date_text() {
    for (formula, expected) in [
        ("=DATEDIF(\"1,000\",2958465,\"d\")", 2957465.0),
        ("=DATEDIF(1,\"1,000\",\"md\")", 25.0),
        ("=DATEDIF(\"$45000\",2958465,\"d\")", 2913465.0),
        ("=DATEDIF(1,\"$45000\",\"md\")", 14.0),
        ("=DATEDIF(\"1 1/2\",50,\"d\")", 49.0),
        ("=DATEDIF(1,\"1 1/2\",\"md\")", 0.0),
        ("=YEAR(\"1,000\")", 1902.0),
    ] {
        assert_eq!(number(formula), expected, "{formula}");
    }
    // `"(3)"` is the serial -3, which no date function accepts.
    assert_eq!(
        error("=DATEDIF(\"(3)\",2958465,\"d\")"),
        ExcelErrorKind::Num
    );
    assert_eq!(error("=DATEDIF(1,\"(3)\",\"md\")"), ExcelErrorKind::Num);
}

#[test]
fn yearfrac_basis_reads_numeric_text() {
    assert_eq!(
        number("=YEARFRAC(45000,45351,\"1\")"),
        number("=YEARFRAC(45000,45351,1)")
    );
    assert_eq!(error("=YEARFRAC(45000,45351,\"x\")"), ExcelErrorKind::Value);
    assert_eq!(error("=YEARFRAC(45000,45351,\"9\")"), ExcelErrorKind::Num);
}

#[test]
fn financial_scalar_arguments_read_numeric_text() {
    assert_eq!(number("=FV(\"5%\",10,-100)"), number("=FV(0.05,10,-100)"));
    assert_eq!(number("=FV(\"5%\",10,-100)"), 1257.789253554884);
    assert_eq!(
        number("=PMT(0.05,\"10\",-1000)"),
        number("=PMT(0.05,10,-1000)")
    );
    assert_eq!(error("=FV(\"bad\",10,-100)"), ExcelErrorKind::Value);
    assert_eq!(error("=FV(0.05,\"bad\",-100)"), ExcelErrorKind::Value);
}

#[test]
fn cumulative_flag_reads_true_false_text() {
    assert_eq!(
        number("=NORM.DIST(1,0,1,\"true\")"),
        number("=NORM.DIST(1,0,1,TRUE)")
    );
    assert_eq!(
        number("=NORM.DIST(1,0,1,\"FALSE\")"),
        number("=NORM.DIST(1,0,1,FALSE)")
    );
    assert_eq!(
        number("=NORM.S.DIST(0.3,\"FALSE\")"),
        number("=NORM.S.DIST(0.3,FALSE)")
    );
    assert_eq!(error("=NORM.S.DIST(0.3,\"no\")"), ExcelErrorKind::Value);
    for (text, logical) in [
        ("=LOGNORM.DIST(2,0,1,\"true\")", "=LOGNORM.DIST(2,0,1,TRUE)"),
        ("=T.DIST(1,5,\"TRUE\")", "=T.DIST(1,5,TRUE)"),
        ("=CHISQ.DIST(2,3,\"false\")", "=CHISQ.DIST(2,3,FALSE)"),
        ("=F.DIST(1,2,3,\"TRUE\")", "=F.DIST(1,2,3,TRUE)"),
        (
            "=BINOM.DIST(3,10,0.5,\"TRUE\")",
            "=BINOM.DIST(3,10,0.5,TRUE)",
        ),
        ("=POISSON.DIST(2,3,\"false\")", "=POISSON.DIST(2,3,FALSE)"),
        ("=EXPON.DIST(1,2,\"TRUE\")", "=EXPON.DIST(1,2,TRUE)"),
        ("=GAMMA.DIST(2,3,1,\"TRUE\")", "=GAMMA.DIST(2,3,1,TRUE)"),
        (
            "=WEIBULL.DIST(1,2,3,\"FALSE\")",
            "=WEIBULL.DIST(1,2,3,FALSE)",
        ),
        ("=BETA.DIST(0.5,2,3,\"TRUE\")", "=BETA.DIST(0.5,2,3,TRUE)"),
        (
            "=NEGBINOM.DIST(2,3,0.5,\"TRUE\")",
            "=NEGBINOM.DIST(2,3,0.5,TRUE)",
        ),
        (
            "=HYPGEOM.DIST(1,4,8,20,\"false\")",
            "=HYPGEOM.DIST(1,4,8,20,FALSE)",
        ),
    ] {
        assert_eq!(number(text), number(logical), "{text}");
    }
}

/// Accepting `"TRUE"` text for the cumulative flag happens in validation
/// only: the documented schema (and so the generated function reference)
/// keeps the flag as the lenient number it was declared.
#[test]
fn cumulative_flag_schema_stays_number() {
    use formualizer_common::{ArgKind, CoercionPolicy};
    crate::builtins::load_builtins();
    for (name, flag) in [
        ("NORM.S.DIST", 1),
        ("NORM.DIST", 3),
        ("LOGNORM.DIST", 3),
        ("T.DIST", 2),
        ("CHISQ.DIST", 2),
        ("F.DIST", 3),
        ("BINOM.DIST", 3),
        ("POISSON.DIST", 2),
        ("EXPON.DIST", 2),
        ("GAMMA.DIST", 3),
        ("WEIBULL.DIST", 3),
        ("BETA.DIST", 3),
        ("NEGBINOM.DIST", 3),
        ("HYPGEOM.DIST", 4),
    ] {
        let function = crate::function_registry::get("", name).expect(name);
        let schema = &function.arg_schema()[flag];
        assert_eq!(schema.kinds.as_slice(), &[ArgKind::Number], "{name}");
        assert_eq!(schema.coercion, CoercionPolicy::NumberLenientText, "{name}");
    }
}
