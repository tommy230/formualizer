use super::*;
use crate::workbook::{Workbook, WorkbookConfig};
use crate::{LoadStrategy, SpreadsheetReader};
use formualizer_common::RangeAddress;
use std::io::{Cursor, Write};

const MAIN_NS: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
const REL_NS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";

/// Minimal in-memory XLSX package builder.
struct Package {
    sheets: Vec<(String, String, &'static str)>,
    /// `(sheet index, table XML)`.
    tables: Vec<(usize, String)>,
    workbook_pr: String,
    workbook_tail: String,
    metadata: Option<String>,
    shared_strings: Option<String>,
}

impl Package {
    fn new() -> Self {
        Self {
            sheets: Vec::new(),
            tables: Vec::new(),
            workbook_pr: String::new(),
            workbook_tail: String::new(),
            metadata: None,
            shared_strings: None,
        }
    }

    /// Adds a worksheet whose `<worksheet>` body is `body`.
    fn sheet(mut self, name: &str, body: &str) -> Self {
        self.sheets
            .push((name.to_string(), body.to_string(), "worksheet"));
        self
    }

    /// Attaches a table part (`<table>` XML) to the last added sheet. The
    /// sheet body must reference it as `<tablePart r:id="rIdT{n}"/>`, `n`
    /// being the 1-based table number.
    fn table(mut self, xml: &str) -> Self {
        self.tables.push((self.sheets.len() - 1, xml.to_string()));
        self
    }

    fn chartsheet(mut self, name: &str) -> Self {
        self.sheets
            .push((name.to_string(), String::new(), "chartsheet"));
        self
    }

    fn workbook_pr(mut self, xml: &str) -> Self {
        self.workbook_pr = xml.to_string();
        self
    }

    /// XML placed after `</sheets>` (`<definedNames>`, `<calcPr>`).
    fn workbook_tail(mut self, xml: &str) -> Self {
        self.workbook_tail = xml.to_string();
        self
    }

    fn metadata(mut self, xml: &str) -> Self {
        self.metadata = Some(xml.to_string());
        self
    }

    fn shared_strings(mut self, xml: &str) -> Self {
        self.shared_strings = Some(xml.to_string());
        self
    }

    fn build(self) -> Vec<u8> {
        use zip::write::SimpleFileOptions;
        use zip::{CompressionMethod, ZipWriter};

        let mut parts: Vec<(String, String)> = Vec::new();
        let mut overrides = String::new();
        let mut rels = String::new();
        let mut sheet_entries = String::new();
        for (index, (name, body, kind)) in self.sheets.iter().enumerate() {
            let n = index + 1;
            let (dir, root, content_type) = match *kind {
                "worksheet" => (
                    "worksheets",
                    format!(
                        r#"<worksheet xmlns="{MAIN_NS}" xmlns:r="{REL_NS}">{body}</worksheet>"#
                    ),
                    "application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml",
                ),
                _ => (
                    "chartsheets",
                    format!(
                        r#"<chartsheet xmlns="{MAIN_NS}" xmlns:r="{REL_NS}"><sheetViews><sheetView workbookViewId="0"/></sheetViews></chartsheet>"#
                    ),
                    "application/vnd.openxmlformats-officedocument.spreadsheetml.chartsheet+xml",
                ),
            };
            let file = if *kind == "worksheet" {
                "sheet"
            } else {
                "chart"
            };
            let path = format!("xl/{dir}/{file}{n}.xml");
            overrides.push_str(&format!(
                r#"<Override PartName="/{path}" ContentType="{content_type}"/>"#
            ));
            rels.push_str(&format!(
                r#"<Relationship Id="rId{n}" Type="{REL_NS}/{kind}" Target="{dir}/{file}{n}.xml"/>"#
            ));
            sheet_entries.push_str(&format!(
                r#"<sheet name="{name}" sheetId="{n}" r:id="rId{n}"/>"#
            ));
            parts.push((
                path,
                format!(r#"<?xml version="1.0" encoding="UTF-8"?>{root}"#),
            ));
        }
        for (index, (sheet, xml)) in self.tables.iter().enumerate() {
            let n = index + 1;
            parts.push((
                format!("xl/tables/table{n}.xml"),
                format!(r#"<?xml version="1.0" encoding="UTF-8"?>{xml}"#),
            ));
            overrides.push_str(&format!(
                r#"<Override PartName="/xl/tables/table{n}.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.table+xml"/>"#
            ));
            parts.push((
                format!("xl/worksheets/_rels/sheet{}.xml.rels", sheet + 1),
                format!(
                    r#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rIdT{n}" Type="{REL_NS}/table" Target="../tables/table{n}.xml"/></Relationships>"#
                ),
            ));
        }
        let mut next_rel = self.sheets.len() + 1;
        rels.push_str(&format!(
            r#"<Relationship Id="rId{next_rel}" Type="{REL_NS}/styles" Target="styles.xml"/>"#
        ));
        next_rel += 1;
        overrides.push_str(r#"<Override PartName="/xl/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml"/>"#);
        // Style 1 is a built-in date format (numFmtId 14).
        parts.push((
            "xl/styles.xml".to_string(),
            format!(
                r#"<?xml version="1.0" encoding="UTF-8"?><styleSheet xmlns="{MAIN_NS}"><fonts count="1"><font/></fonts><fills count="1"><fill/></fills><borders count="1"><border/></borders><cellStyleXfs count="1"><xf numFmtId="0"/></cellStyleXfs><cellXfs count="2"><xf numFmtId="0" xfId="0"/><xf numFmtId="14" xfId="0" applyNumberFormat="1"/></cellXfs></styleSheet>"#
            ),
        ));
        if let Some(sst) = &self.shared_strings {
            rels.push_str(&format!(
                r#"<Relationship Id="rId{next_rel}" Type="{REL_NS}/sharedStrings" Target="sharedStrings.xml"/>"#
            ));
            next_rel += 1;
            overrides.push_str(r#"<Override PartName="/xl/sharedStrings.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sharedStrings+xml"/>"#);
            parts.push((
                "xl/sharedStrings.xml".to_string(),
                format!(
                    r#"<?xml version="1.0" encoding="UTF-8"?><sst xmlns="{MAIN_NS}">{sst}</sst>"#
                ),
            ));
        }
        if let Some(metadata) = &self.metadata {
            rels.push_str(&format!(
                r#"<Relationship Id="rId{next_rel}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/sheetMetadata" Target="metadata.xml"/>"#
            ));
            overrides.push_str(r#"<Override PartName="/xl/metadata.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheetMetadata+xml"/>"#);
            parts.push(("xl/metadata.xml".to_string(), metadata.clone()));
        }

        parts.push((
            "[Content_Types].xml".to_string(),
            format!(
                r#"<?xml version="1.0" encoding="UTF-8"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>{overrides}</Types>"#
            ),
        ));
        parts.push((
            "_rels/.rels".to_string(),
            r#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/></Relationships>"#.to_string(),
        ));
        parts.push((
            "xl/workbook.xml".to_string(),
            format!(
                r#"<?xml version="1.0" encoding="UTF-8"?><workbook xmlns="{MAIN_NS}" xmlns:r="{REL_NS}">{}<sheets>{sheet_entries}</sheets>{}</workbook>"#,
                self.workbook_pr, self.workbook_tail
            ),
        ));
        parts.push((
            "xl/_rels/workbook.xml.rels".to_string(),
            format!(
                r#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{rels}</Relationships>"#
            ),
        ));

        let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        for (path, content) in parts {
            writer.start_file(path, options).unwrap();
            writer.write_all(content.as_bytes()).unwrap();
        }
        writer.finish().unwrap().into_inner()
    }
}

fn sheet_data(rows: &str) -> String {
    format!("<sheetData>{rows}</sheetData>")
}

fn snapshot(bytes: &[u8]) -> CompilerWorkbookSnapshot {
    crate::CalamineAdapter::read_compiler_snapshot_from_bytes(
        bytes.to_vec(),
        &WorkbookLoadLimits::default(),
    )
    .expect("compiler snapshot")
}

fn cell<'a>(
    snapshot: &'a CompilerWorkbookSnapshot,
    sheet: &str,
    row: u32,
    col: u32,
) -> &'a CompilerCell {
    snapshot
        .sheet(sheet)
        .unwrap_or_else(|| panic!("sheet {sheet}"))
        .cells
        .get(&(row, col))
        .unwrap_or_else(|| panic!("{sheet}!R{row}C{col} missing"))
}

fn formula<'a>(
    snapshot: &'a CompilerWorkbookSnapshot,
    sheet: &str,
    row: u32,
    col: u32,
) -> &'a CompilerFormula {
    cell(snapshot, sheet, row, col)
        .formula
        .as_ref()
        .unwrap_or_else(|| panic!("{sheet}!R{row}C{col} has no formula"))
}

const XLDAPR_METADATA: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<metadata xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:xda="http://schemas.microsoft.com/office/spreadsheetml/2017/dynamicarray">
  <metadataTypes count="1"><metadataType name="XLDAPR" minSupportedVersion="120000" cellMeta="1"/></metadataTypes>
  <futureMetadata name="XLDAPR" count="1"><bk><extLst><ext uri="{bdbb8cdc-fa1e-496e-a857-3c3f30c029c3}"><xda:dynamicArrayProperties fDynamic="1" fCollapsed="0"/></ext></extLst></bk></futureMetadata>
  <cellMetadata count="1"><bk><rc t="1" v="0"/></bk></cellMetadata>
</metadata>"#;

#[test]
fn values_are_raw_overlay_serials() {
    let bytes = Package::new()
        .shared_strings(r#"<si><t></t></si><si><t>hello</t></si>"#)
        .sheet(
            "Values",
            &sheet_data(concat!(
                r#"<row r="1">"#,
                r#"<c r="A1"><v>42</v></c>"#,
                r#"<c r="B1"><v>1.5</v></c>"#,
                // Date-formatted serials stay numbers, including serial 60.
                r#"<c r="C1" s="1"><v>45000</v></c>"#,
                r#"<c r="D1" s="1"><v>60</v></c>"#,
                r#"<c r="E1" t="b"><v>1</v></c>"#,
                r#"<c r="F1" t="e"><v>#DIV/0!</v></c>"#,
                r#"<c r="G1" t="s"><v>1</v></c>"#,
                // Empty shared and inline strings load as nothing.
                r#"<c r="H1" t="s"><v>0</v></c>"#,
                r#"<c r="I1" t="str"><v></v></c>"#,
                r#"<c r="J1" t="inlineStr"><is><t>inline</t></is></c>"#,
                r#"<c r="K1" s="1"/>"#,
                r#"</row>"#,
            )),
        )
        .build();
    let snapshot = snapshot(&bytes);
    let sheet = snapshot.sheet("Values").unwrap();
    let value = |col: u32| {
        sheet
            .cells
            .get(&(1, col))
            .map(|cell| (cell.value.clone(), cell.formula.is_none()))
    };
    assert_eq!(value(1), Some((CompilerCellValue::Number(42.0), true)));
    assert_eq!(value(2), Some((CompilerCellValue::Number(1.5), true)));
    assert_eq!(value(3), Some((CompilerCellValue::Number(45000.0), true)));
    assert!(sheet.cells[&(1, 3)].is_temporal_format);
    assert!(!sheet.cells[&(1, 1)].is_temporal_format);
    assert_eq!(value(4), Some((CompilerCellValue::Number(60.0), true)));
    assert_eq!(value(5), Some((CompilerCellValue::Bool(true), true)));
    assert_eq!(
        value(6),
        Some((CompilerCellValue::Error(ExcelErrorKind::Div), true))
    );
    assert_eq!(
        value(7),
        Some((CompilerCellValue::Text("hello".into()), true))
    );
    assert_eq!(
        value(10),
        Some((CompilerCellValue::Text("inline".into()), true))
    );
    // Empty shared and `str` strings stay the engine's empty text; a
    // valueless styled cell loads as nothing.
    assert_eq!(
        value(8),
        Some((CompilerCellValue::Text(String::new()), true))
    );
    assert_eq!(
        value(9),
        Some((CompilerCellValue::Text(String::new()), true))
    );
    assert!(!sheet.cells.contains_key(&(1, 11)));
    assert_eq!(sheet.cells.len(), 10);
    assert!(sheet.is_worksheet);
    assert_eq!(snapshot.date_system, DateSystem::Excel1900);
    assert!(!snapshot.iterative_calc_enabled);
    assert!(!snapshot.has_external_links);
    assert_eq!(snapshot.calc_settings, None);
}

#[test]
fn normal_and_shared_formulas_expand_like_the_engine() {
    let bytes = Package::new()
        .sheet(
            "F",
            &sheet_data(concat!(
                r#"<row r="1"><c r="A1"><v>1</v></c><c r="B1"><f t="shared" ref="B1:B3" si="0">A1*2</f><v>2</v></c><c r="C1"><f>SUM(A1:A3)</f><v>6</v></c></row>"#,
                r#"<row r="2"><c r="A2"><v>2</v></c><c r="B2"><f t="shared" si="0"/><v>4</v></c><c r="C2"><f>=$A$1+1</f></c></row>"#,
                r#"<row r="3"><c r="A3"><v>3</v></c><c r="B3"><f t="shared" si="0"/></c>"#,
                // A bodyless `<f/>` with a cached value loads as that value.
                r#"<c r="C3"><f></f><v>9</v></c></row>"#,
            )),
        )
        .build();
    let snapshot = snapshot(&bytes);
    let f = |row, col| formula(&snapshot, "F", row, col);
    assert_eq!(f(1, 2).text, "=A1*2");
    assert_eq!(f(2, 2).text, "=A2*2");
    assert_eq!(f(3, 2).text, "=A3*2");
    assert_eq!(f(1, 3).text, "=SUM(A1:A3)");
    assert_eq!(f(2, 3).text, "=$A$1+1");
    for (row, col) in [(1, 2), (2, 2), (3, 2), (1, 3), (2, 3)] {
        assert_eq!(f(row, col).kind, CompilerFormulaKind::Normal);
        assert_eq!(
            cell(&snapshot, "F", row, col).value,
            CompilerCellValue::Empty
        );
    }
    assert_eq!(f(1, 2).cached_value, CompilerCellValue::Number(2.0));
    assert_eq!(f(2, 2).cached_value, CompilerCellValue::Number(4.0));
    assert_eq!(f(3, 2).cached_value, CompilerCellValue::Empty);
    assert_eq!(
        cell(&snapshot, "F", 3, 3),
        &CompilerCell {
            value: CompilerCellValue::Number(9.0),
            formula: None,
            is_temporal_format: false,
        }
    );
}

#[test]
fn array_formulas_not_anchored_at_their_cell_keep_their_array_kind() {
    // `ref` names a fence that does not start at the formula's own cell, so no
    // array fence owns the record; it must still not read as `Normal`.
    let bytes = Package::new()
        .sheet(
            "Arr",
            &sheet_data(concat!(
                r#"<row r="1">"#,
                r#"<c r="A1"><v>1</v></c>"#,
                r#"<c r="C1"><f t="array" ref="D1">A1:A3*2</f><v>2</v></c>"#,
                r#"<c r="E1"><f t="array" ref="F1:F3">A1:A3*3</f><v>3</v></c>"#,
                r#"</row>"#,
                r#"<row r="2"><c r="A2"><v>2</v></c></row>"#,
                r#"<row r="3"><c r="A3"><v>3</v></c></row>"#,
            )),
        )
        .build();
    let snapshot = snapshot(&bytes);
    let f = |row, col| formula(&snapshot, "Arr", row, col);
    assert_eq!(f(1, 3).text, "=A1:A3*2");
    assert_eq!(
        f(1, 3).kind,
        CompilerFormulaKind::LegacyCseArray {
            ref_rect: Some((1, 4, 1, 4))
        }
    );
    assert_eq!(
        f(1, 5).kind,
        CompilerFormulaKind::LegacyCseArray {
            ref_rect: Some((1, 6, 3, 6))
        }
    );
}

#[test]
fn dynamic_arrays_legacy_cse_arrays_and_data_tables_are_distinguished() {
    let bytes = Package::new()
        .metadata(XLDAPR_METADATA)
        .sheet(
            "Arr",
            &sheet_data(concat!(
                r#"<row r="1">"#,
                r#"<c r="A1"><v>1</v></c>"#,
                r#"<c r="B1" cm="1"><f t="array" ref="B1:B3">SEQUENCE(3)</f><v>1</v></c>"#,
                r#"<c r="C1"><f t="array" ref="C1:C3">A1:A3*2</f><v>2</v></c>"#,
                r#"<c r="D1"><f t="array" ref="D1">SUM(A1:A3)</f><v>6</v></c>"#,
                r#"</row>"#,
                r#"<row r="2"><c r="A2"><v>2</v></c><c r="B2"><v>2</v></c><c r="C2"><v>4</v></c></row>"#,
                r#"<row r="3"><c r="A3"><v>3</v></c><c r="B3"><v>3</v></c><c r="C3"><v>6</v></c></row>"#,
                // A one-variable data table: E5 anchors ref E5:E6.
                r#"<row r="5"><c r="E5"><f t="dataTable" ref="E5:E6" dt2D="0" dtr="0" r1="A1"/><v>10</v></c></row>"#,
                r#"<row r="6"><c r="E6"><v>20</v></c></row>"#,
            )),
        )
        .build();
    let snapshot = snapshot(&bytes);
    let f = |row, col| formula(&snapshot, "Arr", row, col);

    assert_eq!(f(1, 2).text, "=SEQUENCE(3)");
    assert_eq!(
        f(1, 2).kind,
        CompilerFormulaKind::DynamicArray {
            ref_rect: Some((1, 2, 3, 2))
        }
    );
    assert_eq!(f(1, 2).cached_value, CompilerCellValue::Number(1.0));
    assert_eq!(f(1, 3).text, "=A1:A3*2");
    assert_eq!(
        f(1, 3).kind,
        CompilerFormulaKind::LegacyCseArray {
            ref_rect: Some((1, 3, 3, 3))
        }
    );
    assert_eq!(
        f(1, 4).kind,
        CompilerFormulaKind::LegacyCseArray {
            ref_rect: Some((1, 4, 1, 4))
        }
    );
    // Array members' cached spill values are not engine inputs.
    let sheet = snapshot.sheet("Arr").unwrap();
    for member in [(2, 2), (3, 2), (2, 3), (3, 3)] {
        assert!(!sheet.cells.contains_key(&member), "{member:?}");
    }

    // Every data-table cell is a data-table formula (never `Normal`): the
    // engine evaluates the table, so its saved values are not inputs.
    let kind = CompilerFormulaKind::DataTable {
        ref_rect: Some((5, 5, 6, 5)),
    };
    for row in [5, 6] {
        let table = f(row, 5);
        assert_eq!(table.kind, kind);
        assert!(
            table.text.starts_with("=_FZ_XLSX_DATA_TABLE("),
            "{}",
            table.text
        );
        assert_eq!(
            cell(&snapshot, "Arr", row, 5).value,
            CompilerCellValue::Empty
        );
    }
    assert!(
        sheet
            .cells
            .values()
            .filter_map(|cell| cell.formula.as_ref())
            .filter(|f| f.text.contains("_FZ_XLSX_DATA_TABLE"))
            .all(|f| matches!(f.kind, CompilerFormulaKind::DataTable { .. }))
    );
}

#[test]
fn date1904_and_iterative_calc_pr_are_reported() {
    let bytes = Package::new()
        .workbook_pr(r#"<workbookPr date1904="1"/>"#)
        .workbook_tail(r#"<calcPr calcId="191029" iterate="1" iterateCount="50"/>"#)
        .sheet(
            "S",
            &sheet_data(r#"<row r="1"><c r="A1" s="1"><v>100</v></c></row>"#),
        )
        .build();
    let snapshot = snapshot(&bytes);
    assert_eq!(snapshot.date_system, DateSystem::Excel1904);
    assert!(snapshot.iterative_calc_enabled);
    let settings = snapshot.calc_settings.as_ref().unwrap();
    assert!(settings.iterate);
    assert_eq!(settings.iterate_count, Some(50));
    assert_eq!(
        cell(&snapshot, "S", 1, 1).value,
        CompilerCellValue::Number(100.0)
    );

    let plain = Package::new()
        .workbook_tail(r#"<calcPr calcId="191029"/>"#)
        .sheet("S", &sheet_data(""))
        .build();
    let plain = self::snapshot(&plain);
    assert_eq!(plain.date_system, DateSystem::Excel1900);
    assert!(!plain.iterative_calc_enabled);
}

#[test]
fn legacy_formulas_carry_the_engine_lowered_text() {
    // A non-array legacy formula over a range is implicitly intersected; the
    // snapshot reports the engine's lowered evaluation text, not the source.
    let bytes = Package::new()
        .sheet(
            "L",
            &sheet_data(concat!(
                r#"<row r="1"><c r="A1"><v>1</v></c><c r="B1"><f>A1:A3</f><v>1</v></c></row>"#,
                r#"<row r="2"><c r="A2"><v>2</v></c></row>"#,
            )),
        )
        .build();
    let snapshot = snapshot(&bytes);
    let adapter = crate::CalamineAdapter::open_bytes(bytes).unwrap();
    let workbook =
        Workbook::from_reader(adapter, LoadStrategy::EagerAll, WorkbookConfig::ephemeral())
            .unwrap();
    let text = &formula(&snapshot, "L", 1, 2).text;
    let canonical = formualizer_parse::pretty::canonical_formula(
        &formualizer_parse::parser::parse(text).unwrap(),
    );
    assert_eq!(
        workbook.get_formula("L", 1, 2).as_deref(),
        Some(canonical.as_str())
    );
}

#[test]
fn hostile_dimension_is_never_padded() {
    let bytes = Package::new()
        .sheet(
            "Huge",
            &format!(
                r#"<dimension ref="A1:XFD1048576"/>{}"#,
                sheet_data(concat!(
                    r#"<row r="1"><c r="A1"><v>1</v></c></row>"#,
                    r#"<row r="1048576"><c r="XFD1048576"><f>A1+1</f><v>2</v></c></row>"#,
                ))
            ),
        )
        .build();
    let started = std::time::Instant::now();
    let snapshot = snapshot(&bytes);
    let elapsed = started.elapsed();
    let sheet = snapshot.sheet("Huge").unwrap();
    assert_eq!(sheet.cells.len(), 2);
    assert_eq!(sheet.cells[&(1, 1)].value, CompilerCellValue::Number(1.0));
    assert_eq!(
        sheet.cells[&(1_048_576, 16_384)]
            .formula
            .as_ref()
            .unwrap()
            .text,
        "=A1+1"
    );
    assert!(
        elapsed < std::time::Duration::from_secs(5),
        "hostile dimension took {elapsed:?}"
    );
}

#[test]
fn row_budget_fails_like_the_engine() {
    let limits = WorkbookLoadLimits {
        max_sheet_rows: 100,
        ..WorkbookLoadLimits::default()
    };
    let bytes = Package::new()
        .sheet(
            "S",
            &sheet_data(r#"<row r="1"><c r="A1"><v>1</v></c></row><row r="101"><c r="A101"><v>1</v></c></row>"#),
        )
        .build();
    let error = crate::CalamineAdapter::read_compiler_snapshot_from_bytes(bytes.clone(), &limits)
        .unwrap_err();
    let mut engine = Engine::new(
        crate::workbook::WBResolver::default(),
        EvalConfig::default(),
    );
    engine.set_workbook_load_limits(limits);
    let mut adapter = crate::CalamineAdapter::open_bytes(bytes).unwrap();
    let engine_error = formualizer_eval::engine::ingest::EngineLoadStream::stream_into_engine(
        &mut adapter,
        &mut engine,
    )
    .unwrap_err();
    assert_eq!(error.to_string(), engine_error.to_string());
}

#[test]
fn logical_cell_budget_fails_like_the_engine() {
    let limits = WorkbookLoadLimits {
        max_sheet_logical_cells: 2,
        ..WorkbookLoadLimits::default()
    };
    let bytes = Package::new()
        .sheet(
            "S",
            &sheet_data(r#"<row r="1"><c r="A1"><v>1</v></c><c r="B1"><v>2</v></c><c r="C1"><f>A1+B1</f><v>3</v></c></row>"#),
        )
        .build();
    let error = crate::CalamineAdapter::read_compiler_snapshot_from_bytes(bytes.clone(), &limits)
        .unwrap_err();
    assert!(error.to_string().contains("logical-cell budget"), "{error}");
    let mut engine = Engine::new(
        crate::workbook::WBResolver::default(),
        EvalConfig::default(),
    );
    engine.set_workbook_load_limits(limits);
    let mut adapter = crate::CalamineAdapter::open_bytes(bytes).unwrap();
    let engine_error = formualizer_eval::engine::ingest::EngineLoadStream::stream_into_engine(
        &mut adapter,
        &mut engine,
    )
    .unwrap_err();
    assert_eq!(error.to_string(), engine_error.to_string());
}

#[test]
fn chart_sheets_are_empty_non_worksheets_in_workbook_order() {
    let bytes = Package::new()
        .sheet(
            "First",
            &sheet_data(r#"<row r="1"><c r="A1"><v>1</v></c></row>"#),
        )
        .chartsheet("Chart")
        .sheet("Last", &sheet_data(""))
        .build();
    let snapshot = snapshot(&bytes);
    let order: Vec<_> = snapshot
        .sheets
        .iter()
        .map(|sheet| (sheet.name.as_str(), sheet.is_worksheet, sheet.cells.len()))
        .collect();
    assert_eq!(
        order,
        vec![("First", true, 1), ("Chart", false, 0), ("Last", true, 0)]
    );
}

#[test]
fn duplicate_case_insensitive_sheet_names_fail() {
    let bytes = Package::new()
        .sheet(
            "Data",
            &sheet_data(r#"<row r="1"><c r="A1"><v>1</v></c></row>"#),
        )
        .sheet(
            "DATA",
            &sheet_data(r#"<row r="1"><c r="A1"><v>2</v></c></row>"#),
        )
        .build();
    let error = crate::CalamineAdapter::read_compiler_snapshot_from_bytes(
        bytes.clone(),
        &WorkbookLoadLimits::default(),
    )
    .unwrap_err();
    assert!(
        error.to_string().contains("Duplicate sheet name"),
        "{error}"
    );
    let adapter = crate::CalamineAdapter::open_bytes(bytes).unwrap();
    assert!(
        Workbook::from_reader(adapter, LoadStrategy::EagerAll, WorkbookConfig::ephemeral())
            .is_err()
    );
}

#[test]
fn external_links_are_flagged() {
    let bytes = Package::new()
        .sheet(
            "S",
            &sheet_data(r#"<row r="1"><c r="A1"><v>1</v></c></row>"#),
        )
        .workbook_tail(
            r#"<externalReferences><externalReference r:id="rId99"/></externalReferences>"#,
        )
        .build();
    // The external reference is not resolvable; only the flag matters.
    if let Ok(snapshot) = crate::CalamineAdapter::read_compiler_snapshot_from_bytes(
        bytes,
        &WorkbookLoadLimits::default(),
    ) {
        assert!(snapshot.has_external_links);
    }
}

#[test]
fn unconvertible_names_cover_every_name_the_engine_does_not_hold_as_a_reference() {
    let bytes = Package::new()
        .sheet("Data", &sheet_data(r#"<row r="1"><c r="A1"><v>1</v></c><c r="B1"><f>One+Block+Lower+Calc+Rel+Ghost+Local+Konst</f></c></row>"#))
        .sheet("Other", &sheet_data(r#"<row r="1"><c r="A1"><f>Local</f></c></row>"#))
        .workbook_tail(concat!(
            "<definedNames>",
            r#"<definedName name="One">Data!$A$1</definedName>"#,
            r#"<definedName name="Block">Data!$A$1:$B$3</definedName>"#,
            // The engine does not ground a case-mismatched sheet reference:
            // it registers `#NAME?`, and the snapshot fails closed on it.
            r#"<definedName name="Lower">data!$A$1:$B$3</definedName>"#,
            r#"<definedName name="Local" localSheetId="1">Other!$B$2</definedName>"#,
            r#"<definedName name="Konst">42</definedName>"#,
            r#"<definedName name="Ghost">Missing!$A$1</definedName>"#,
            r#"<definedName name="Calc">Data!$A$1*2</definedName>"#,
            r#"<definedName name="Rel">Data!A1</definedName>"#,
            "</definedNames>",
        ))
        .build();
    let snapshot = snapshot(&bytes);
    let registered: Vec<_> = snapshot
        .defined_names
        .iter()
        .map(|name| {
            (
                name.name.as_str(),
                name.scope_sheet.as_deref(),
                name.definition.clone(),
            )
        })
        .collect();
    assert!(registered.contains(&(
        "One",
        None,
        CompilerDefinedNameDefinition::Cell {
            sheet: "Data".into(),
            row: 1,
            col: 1
        }
    )));
    assert!(registered.contains(&(
        "Block",
        None,
        CompilerDefinedNameDefinition::Range {
            sheet: "Data".into(),
            start_row: 1,
            start_col: 1,
            end_row: 3,
            end_col: 2
        }
    )));
    assert!(registered.contains(&(
        "Local",
        Some("Other"),
        CompilerDefinedNameDefinition::Cell {
            sheet: "Other".into(),
            row: 2,
            col: 2
        }
    )));
    let dropped: Vec<_> = snapshot
        .unconvertible_defined_names
        .iter()
        .map(|name| name.name.as_str())
        .collect();
    assert!(registered.contains(&(
        "Konst",
        None,
        CompilerDefinedNameDefinition::Literal(LiteralValue::Number(42.0))
    )));
    for name in ["Calc", "Rel", "Ghost", "Lower"] {
        assert!(
            dropped.contains(&name),
            "{name} must fail closed: {dropped:?}"
        );
    }
    for name in ["One", "Block", "Local", "Konst"] {
        assert!(
            !dropped.contains(&name),
            "{name} is a plain reference: {dropped:?}"
        );
    }
}

/// Differential equivalence: the snapshot matches what `stream_into_engine`
/// actually loads (formula coordinates and texts, value-plane values, defined
/// names and tables).
#[test]
fn snapshot_matches_stream_into_engine() {
    use formualizer_eval::engine::named_range::{NameScope, NamedDefinition};

    let bytes = Package::new()
        .metadata(XLDAPR_METADATA)
        .shared_strings(r#"<si><t></t></si><si><t>label</t></si><si><t>Key</t></si><si><t>Val</t></si>"#)
        .sheet(
            "Main",
            &sheet_data(concat!(
                r#"<row r="1"><c r="A1"><v>1</v></c><c r="B1" s="1"><v>45000.25</v></c><c r="C1" t="s"><v>1</v></c><c r="D1" t="b"><v>0</v></c><c r="E1" t="e"><v>#N/A</v></c><c r="F1" t="s"><v>0</v></c></row>"#,
                r#"<row r="2"><c r="A2"><v>2</v></c><c r="B2"><f t="shared" ref="B2:B4" si="0">A2*10</f><v>20</v></c><c r="C2"><f>SUM(A1:A4)</f><v>10</v></c><c r="F2"><f>A1:A4</f><v>2</v></c></row>"#,
                r#"<row r="3"><c r="A3"><v>3</v></c><c r="B3"><f t="shared" si="0"/><v>30</v></c><c r="C3" cm="1"><f t="array" ref="C3:C4">A1:A2*2</f><v>2</v></c></row>"#,
                r#"<row r="4"><c r="A4"><v>4</v></c><c r="B4"><f t="shared" si="0"/><v>40</v></c><c r="C4"><v>4</v></c><c r="D4"><f t="array" ref="D4:E4">A1:B1</f><v>1</v></c><c r="E4"><v>2</v></c></row>"#,
                r#"<row r="6"><c r="A6"><f t="dataTable" ref="A6:A7" dt2D="0" dtr="0" r1="A1"/><v>5</v></c><c r="B6"><f>SUM(Tbl[Val])</f></c></row>"#,
                r#"<row r="7"><c r="A7"><v>6</v></c></row>"#,
            )),
        )
        .sheet(
            "Second",
            &format!(
                "{}{}",
                sheet_data(concat!(
                    r#"<row r="2"><c r="B2"><f>Main!A1+Inputs</f><v>2</v></c><c r="C2" s="1"><v>60</v></c></row>"#,
                    r#"<row r="4"><c r="A4" t="s"><v>2</v></c><c r="B4" t="s"><v>3</v></c></row>"#,
                    r#"<row r="5"><c r="A5"><v>1</v></c><c r="B5"><v>10</v></c></row>"#,
                    r#"<row r="6"><c r="A6"><v>2</v></c><c r="B6"><f>A6*Seed</f><v>4</v></c></row>"#,
                )),
                r#"<tableParts count="1"><tablePart r:id="rIdT1"/></tableParts>"#
            ),
        )
        .table(&format!(
            r#"<table xmlns="{MAIN_NS}" id="1" name="Tbl" displayName="Tbl" ref="A4:B6"><tableColumns count="2"><tableColumn id="1" name="Key"/><tableColumn id="2" name="Val"/></tableColumns></table>"#
        ))
        .chartsheet("Chart")
        .workbook_tail(concat!(
            "<definedNames>",
            r#"<definedName name="Inputs">Main!$A$1:$A$4</definedName>"#,
            r#"<definedName name="Seed">Second!$C$2</definedName>"#,
            r#"<definedName name="Konst">7</definedName>"#,
            r#"<definedName name="Calc">Main!$A$1*2</definedName>"#,
            "</definedNames>",
        ))
        .build();
    let snapshot = snapshot(&bytes);

    let mut config = WorkbookConfig::ephemeral();
    config.eval.temporal_egress = formualizer_eval::engine::TemporalEgress::Serial;
    let adapter = crate::CalamineAdapter::open_bytes(bytes).unwrap();
    let workbook = Workbook::from_reader(adapter, LoadStrategy::EagerAll, config).unwrap();
    let engine = workbook.engine();

    // Sheets: the engine's worksheets, in order, plus inert sheets.
    assert_eq!(
        workbook.sheet_names(),
        snapshot
            .sheets
            .iter()
            .filter(|sheet| sheet.is_worksheet)
            .map(|sheet| sheet.name.clone())
            .collect::<Vec<_>>()
    );
    assert_eq!(
        snapshot
            .sheets
            .iter()
            .map(|s| (s.name.as_str(), s.is_worksheet))
            .collect::<Vec<_>>(),
        vec![("Main", true), ("Second", true), ("Chart", false)]
    );

    let engine_number = |value: &LiteralValue| match value {
        LiteralValue::Number(n) => Some(*n),
        LiteralValue::Int(i) => Some(*i as f64),
        _ => None,
    };
    let (mut formula_cells, mut value_cells) = (0, 0);
    for sheet in snapshot.sheets.iter().filter(|sheet| sheet.is_worksheet) {
        for row in 1..=8 {
            for col in 1..=7 {
                let engine_formula = workbook.get_formula(&sheet.name, row, col);
                let engine_value = workbook
                    .get_value(&sheet.name, row, col)
                    .filter(|value| !matches!(value, LiteralValue::Empty));
                let at = format!("{}!R{row}C{col}", sheet.name);
                let Some(cell) = sheet.cells.get(&(row, col)) else {
                    assert_eq!(
                        (engine_formula.as_deref(), engine_value.as_ref()),
                        (None, None),
                        "{at} missing from snapshot"
                    );
                    continue;
                };
                match &cell.formula {
                    Some(formula) => {
                        formula_cells += 1;
                        assert!(formula.text.starts_with('='), "{at}: {}", formula.text);
                        let canonical = formualizer_parse::pretty::canonical_formula(
                            &formualizer_parse::parser::parse(&formula.text).unwrap(),
                        );
                        assert_eq!(
                            engine_formula.as_deref(),
                            Some(canonical.as_str()),
                            "{at} formula {}",
                            formula.text
                        );
                        let data_table = engine_formula
                            .as_deref()
                            .is_some_and(|f| f.contains("_FZ_XLSX_DATA_TABLE"));
                        assert_eq!(
                            data_table,
                            matches!(formula.kind, CompilerFormulaKind::DataTable { .. }),
                            "{at}"
                        );
                    }
                    None => {
                        value_cells += 1;
                        assert_eq!(engine_formula, None, "{at}");
                        let engine_value =
                            engine_value.unwrap_or_else(|| panic!("{at} engine value missing"));
                        match &cell.value {
                            CompilerCellValue::Number(n) => {
                                assert_eq!(engine_number(&engine_value), Some(*n), "{at}")
                            }
                            CompilerCellValue::Bool(b) => {
                                assert_eq!(engine_value, LiteralValue::Boolean(*b), "{at}")
                            }
                            CompilerCellValue::Text(t) => {
                                assert_eq!(engine_value, LiteralValue::Text(t.clone()), "{at}")
                            }
                            CompilerCellValue::Error(kind) => match &engine_value {
                                LiteralValue::Error(error) => assert_eq!(error.kind, *kind, "{at}"),
                                other => panic!("{at}: expected error, engine has {other:?}"),
                            },
                            CompilerCellValue::Empty => panic!("{at}: value cell without a value"),
                        }
                    }
                }
            }
        }
    }
    assert_eq!(formula_cells, 12);
    assert_eq!(value_cells, 15);
    assert_eq!(
        formula(&snapshot, "Main", 3, 3).kind,
        CompilerFormulaKind::DynamicArray {
            ref_rect: Some((3, 3, 4, 3))
        }
    );
    assert_eq!(
        formula(&snapshot, "Main", 4, 4).kind,
        CompilerFormulaKind::LegacyCseArray {
            ref_rect: Some((4, 4, 4, 5))
        }
    );

    // Names: the engine's registrations, one for one.
    let describe =
        |scope: &NameScope, definition: &NamedDefinition| -> Option<(Option<String>, String)> {
            let scope = match scope {
                NameScope::Workbook => None,
                NameScope::Sheet(id) => Some(engine.sheet_name(*id).to_owned()),
            };
            let text = match definition {
                NamedDefinition::Cell(cell) => format!(
                    "{}!R{}C{}",
                    engine.sheet_name(cell.sheet_id),
                    cell.coord.row() + 1,
                    cell.coord.col() + 1
                ),
                NamedDefinition::Range(range) => format!(
                    "{}!R{}C{}:R{}C{}",
                    engine.sheet_name(range.start.sheet_id),
                    range.start.coord.row() + 1,
                    range.start.coord.col() + 1,
                    range.end.coord.row() + 1,
                    range.end.coord.col() + 1
                ),
                NamedDefinition::Literal(value) => format!("{value:?}"),
                NamedDefinition::Formula { .. } => return None,
            };
            Some((scope, text))
        };
    let mut engine_names: Vec<_> = engine
        .named_ranges_snapshot()
        .iter()
        .filter_map(|entry| {
            describe(&entry.scope, &entry.definition)
                .map(|(scope, text)| (entry.name.clone(), scope, text))
        })
        .collect();
    let mut snapshot_names: Vec<_> = snapshot
        .defined_names
        .iter()
        .map(|name| {
            let text = match &name.definition {
                CompilerDefinedNameDefinition::Cell { sheet, row, col } => {
                    format!("{sheet}!R{row}C{col}")
                }
                CompilerDefinedNameDefinition::Range {
                    sheet,
                    start_row,
                    start_col,
                    end_row,
                    end_col,
                }
                | CompilerDefinedNameDefinition::MissingSheetRef {
                    sheet,
                    start_row,
                    start_col,
                    end_row,
                    end_col,
                } => format!("{sheet}!R{start_row}C{start_col}:R{end_row}C{end_col}"),
                CompilerDefinedNameDefinition::Literal(value) => format!("{value:?}"),
            };
            (name.name.clone(), name.scope_sheet.clone(), text)
        })
        .collect();
    engine_names.sort();
    snapshot_names.sort();
    assert_eq!(snapshot_names, engine_names);
    for name in ["Inputs", "Seed", "Konst"] {
        assert!(
            snapshot.defined_names.iter().any(|n| n.name == name),
            "{name}"
        );
    }
    assert!(
        snapshot
            .unconvertible_defined_names
            .iter()
            .any(|n| n.name == "Calc"),
        "{:?}",
        snapshot.unconvertible_defined_names
    );
    assert!(
        !snapshot
            .unconvertible_defined_names
            .iter()
            .any(|n| ["Inputs", "Seed", "Konst"].contains(&n.name.as_str()))
    );
    let address = workbook.named_range_address("Inputs");
    assert_eq!(
        address,
        Some(RangeAddress::new("Main", 1, 1, 4, 1).unwrap())
    );

    // Tables: as registered.
    let tables: Vec<_> = snapshot
        .sheets
        .iter()
        .flat_map(|sheet| {
            sheet
                .tables
                .iter()
                .map(move |t| (sheet.name.clone(), t.clone()))
        })
        .collect();
    let engine_tables: Vec<_> = engine
        .tables()
        .into_iter()
        .map(|meta| {
            (
                meta.sheet.clone(),
                TableDefinition {
                    name: meta.name,
                    range: (meta.start_row, meta.start_col, meta.end_row, meta.end_col),
                    header_row: meta.header_row,
                    headers: meta.headers,
                    totals_row: meta.totals_row,
                },
            )
        })
        .collect();
    assert_eq!(tables, engine_tables);
    assert_eq!(tables.len(), 1);
    assert_eq!(tables[0].1.range, (4, 1, 6, 2));
}
