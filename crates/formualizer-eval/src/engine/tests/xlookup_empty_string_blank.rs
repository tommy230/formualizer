//! Exact-match behavior for an empty-string XLOOKUP needle.

use crate::engine::{Engine, EvalConfig};
use crate::test_workbook::TestWorkbook;
use formualizer_common::LiteralValue;
use formualizer_parse::parser::parse;

#[test]
fn xlookup_empty_string_needle_matches_blank_cell() {
    let mut engine = Engine::new(TestWorkbook::new(), EvalConfig::default());
    engine
        .set_cell_value("Sheet1", 2, 2, LiteralValue::Text("x".into()))
        .unwrap();
    engine
        .set_cell_value("Sheet1", 3, 2, LiteralValue::Text("y".into()))
        .unwrap();
    for (row, value) in [(1u32, 7.0), (2, 8.0), (3, 9.0)] {
        engine
            .set_cell_value("Sheet1", row, 3, LiteralValue::Number(value))
            .unwrap();
    }
    engine
        .set_cell_formula(
            "Sheet1",
            10,
            1,
            parse("=XLOOKUP(\"\",B1:B3,C1:C3)").unwrap(),
        )
        .unwrap();
    engine
        .set_cell_formula(
            "Sheet1",
            11,
            1,
            parse("=XLOOKUP(\"x\",B1:B3,C1:C3)").unwrap(),
        )
        .unwrap();

    engine.evaluate_all().unwrap();

    assert_eq!(
        engine.get_cell_value("Sheet1", 10, 1),
        Some(LiteralValue::Number(7.0))
    );
    assert_eq!(
        engine.get_cell_value("Sheet1", 11, 1),
        Some(LiteralValue::Number(8.0))
    );
}
