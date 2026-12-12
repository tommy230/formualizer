//! Engine-equivalent workbook snapshot for ahead-of-time compilers.
//!
//! [`NativeXlsxAdapter::read_compiler_snapshot`] reports, as plain owned data,
//! what [`EngineLoadStream::stream_into_engine`] hands to `formualizer-eval`:
//! cells, raw values, formula texts, formula authorship, tables, defined
//! names, the date system and the `<calcPr>` settings.
//!
//! It runs the engine load's own pipeline rather than a parallel one:
//!
//! - the same worksheet scan (`scan_sheet_produced`): XML scanner, styles,
//!   shared strings, `XLDAPR` dynamic-array metadata, data tables and legacy
//!   `@` implicit-intersection lowering, under the same [`WorkbookLoadLimits`]
//!   and the same workbook-wide text budget;
//! - the same admission checks: the first source refusal, the sheet
//!   dimension limits and the per-sheet logical-cell budget;
//! - the same formula replay ([`FormulaReplayState`]): shared formulas expand
//!   exactly as staged, and refused external-link formulas read `#REF!`;
//! - the same table and defined-name registration, run against a scratch
//!   [`Engine`] that only adopts the workbook's sheets. Names and tables are
//!   then read back from that engine, so they match by construction.
//!
//! [`EngineLoadStream::stream_into_engine`]: formualizer_eval::engine::ingest::EngineLoadStream::stream_into_engine

use super::{FormulaReplayState, NativeXlsxAdapter, ScanLimits};
use crate::IoError;
use crate::traits::{CalcSettings, DefinedNameScope, TableDefinition};
use crate::xlsx::worksheet;
use formualizer_common::{DateSystem, ExcelErrorKind, LiteralValue};
use formualizer_eval::engine::named_range::{NameScope, NamedDefinition};
use formualizer_eval::engine::{Engine, EvalConfig, WorkbookLoadLimits};
use std::collections::{BTreeMap, HashMap, HashSet};

/// A cell value exactly as the engine's value plane receives it.
///
/// - Numbers are raw `f64`: date/time-formatted cells stay their stored
///   serial (never a decoded date, including the fictitious 1900-02-29
///   serial 60), in the workbook's [`CompilerWorkbookSnapshot::date_system`].
/// - A stored empty string stays `Text("")` where the engine keeps one.
#[derive(Clone, Debug, PartialEq)]
pub enum CompilerCellValue {
    Empty,
    Number(f64),
    Bool(bool),
    Text(String),
    Error(ExcelErrorKind),
}

impl CompilerCellValue {
    fn from_literal(value: LiteralValue, date_system: DateSystem) -> Self {
        match value {
            LiteralValue::Empty | LiteralValue::Pending | LiteralValue::Array(_) => Self::Empty,
            LiteralValue::Number(n) => Self::Number(n),
            LiteralValue::Int(i) => Self::Number(i as f64),
            LiteralValue::Boolean(b) => Self::Bool(b),
            LiteralValue::Text(t) => Self::Text(t),
            LiteralValue::Error(e) => Self::Error(e.kind),
            other @ (LiteralValue::Date(_)
            | LiteralValue::DateTime(_)
            | LiteralValue::Time(_)
            | LiteralValue::Duration(_)) => other
                .as_serial_number_for(date_system)
                .map_or(Self::Empty, Self::Number),
        }
    }

    /// A formula cell's cached `<v>`, decoded as the value sink decodes it.
    pub(in crate::xlsx) fn from_cache(
        value: &worksheet::events::Value<'_>,
        strings: &crate::xlsx::metadata::SharedStringTable,
    ) -> Self {
        use crate::xlsx::types::CellErrorType;
        use worksheet::events::Value;
        match value {
            Value::Empty | Value::Unreadable => Self::Empty,
            Value::Number(n) if n.is_finite() => Self::Number(*n),
            Value::Number(_) => Self::Error(ExcelErrorKind::Num),
            Value::Boolean(b) => Self::Bool(*b),
            Value::Error(e) => Self::Error(match e {
                CellErrorType::Div0 => ExcelErrorKind::Div,
                CellErrorType::NA => ExcelErrorKind::Na,
                CellErrorType::Name => ExcelErrorKind::Name,
                CellErrorType::Null => ExcelErrorKind::Null,
                CellErrorType::Num => ExcelErrorKind::Num,
                CellErrorType::Ref => ExcelErrorKind::Ref,
                CellErrorType::Value => ExcelErrorKind::Value,
            }),
            Value::ExtendedError(kind) => Self::Error(*kind),
            Value::Text(text) => Self::Text(text.to_string()),
            Value::Shared(index) => strings
                .get(*index)
                .map_or(Self::Empty, |text| Self::Text(text.to_owned())),
        }
    }
}

/// How the authoring application stored a formula.
///
/// Rectangles are 1-based inclusive `(first_row, first_col, last_row,
/// last_col)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompilerFormulaKind {
    /// An ordinary scalar formula, including every expanded cell of a shared
    /// formula (`<f t="shared">`) family.
    Normal,
    /// `<f t="array" ref="…">` on a cell whose `cm` points at `XLDAPR`
    /// dynamic-array cell metadata. `ref_rect` is the saved spill extent.
    DynamicArray {
        ref_rect: Option<(u32, u32, u32, u32)>,
    },
    /// `<f t="array">` without `XLDAPR` metadata: a legacy Ctrl+Shift+Enter
    /// array fenced to `ref_rect`.
    LegacyCseArray {
        ref_rect: Option<(u32, u32, u32, u32)>,
    },
    /// A cell of a `<f t="dataTable" ref="…">` what-if data table (the
    /// anchor and every other cell of `ref_rect`). The engine evaluates these
    /// through an internal data-table call; compilers should refuse them.
    DataTable {
        ref_rect: Option<(u32, u32, u32, u32)>,
    },
}

/// A formula cell's formula.
#[derive(Clone, Debug, PartialEq)]
pub struct CompilerFormula {
    /// Formula text, **always with a leading `=`**, exactly as the engine
    /// stages it for parsing: shared-formula members carry their expanded
    /// text, ordinary formulas their legacy `@`-lowered evaluation text, and a
    /// refused external-link formula reads `=#REF!`. Not validated.
    pub text: String,
    pub kind: CompilerFormulaKind,
    /// The result cached in the file (`<v>`); [`CompilerCellValue::Empty`]
    /// when none was saved. It is not an input: the engine recomputes it.
    pub cached_value: CompilerCellValue,
}

/// One populated cell.
#[derive(Clone, Debug, PartialEq)]
pub struct CompilerCell {
    /// What the engine's value plane holds for the cell: the constant for a
    /// value cell, [`CompilerCellValue::Empty`] for a formula cell (see
    /// [`CompilerFormula::cached_value`]).
    pub value: CompilerCellValue,
    pub formula: Option<CompilerFormula>,
    /// `true` when the value carries an Excel date/time/duration number
    /// format, so the engine may egress it as a temporal literal.
    pub is_temporal_format: bool,
}

/// One sheet in workbook order.
#[derive(Clone, Debug, PartialEq)]
pub struct CompilerSheetSnapshot {
    pub name: String,
    /// `true` only for worksheets. Chart, dialog and macro sheets are listed
    /// (so 3-D sheet spans see them in workbook order) with no cells; the
    /// engine does not load them.
    pub is_worksheet: bool,
    /// Populated cells keyed by 1-based `(row, col)`: exactly the cells the
    /// engine loads, never padded to `<dimension>`. As in the engine load, the
    /// non-formula members of an array formula's rectangle are dropped (the
    /// array's result replaces them).
    pub cells: BTreeMap<(u32, u32), CompilerCell>,
    /// The tables on this sheet as the engine registered them, in
    /// relationship order.
    pub tables: Vec<TableDefinition>,
}

/// What a defined name registers in the engine. Coordinates are 1-based and
/// absolute.
#[derive(Clone, Debug, PartialEq)]
pub enum CompilerDefinedNameDefinition {
    /// A single-cell reference. `sheet` is the workbook's spelling.
    Cell { sheet: String, row: u32, col: u32 },
    /// A multi-cell rectangle (open rows/columns expanded to the sheet edge).
    Range {
        sheet: String,
        start_row: u32,
        start_col: u32,
        end_row: u32,
        end_col: u32,
    },
    /// A constant definition (including the `#NAME?` literal the engine
    /// registers for a name it could not evaluate).
    Literal(LiteralValue),
    /// A reference into a sheet the workbook does not contain. Such a name is
    /// also listed in [`CompilerWorkbookSnapshot::unconvertible_defined_names`].
    MissingSheetRef {
        sheet: String,
        start_row: u32,
        start_col: u32,
        end_row: u32,
        end_col: u32,
    },
}

/// A defined name the engine registers.
#[derive(Clone, Debug, PartialEq)]
pub struct CompilerDefinedName {
    pub name: String,
    pub scope: DefinedNameScope,
    /// The scope sheet's name for [`DefinedNameScope::Sheet`], else `None`.
    pub scope_sheet: Option<String>,
    pub definition: CompilerDefinedNameDefinition,
}

/// A calculation name in the workbook that the engine does **not** register
/// as a cell, range or constant: formula, caller-relative, union, external,
/// ungrounded, unevaluable or missing-sheet definitions.
///
/// A compiler must fail closed on any reference to one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompilerUnconvertibleName {
    pub name: String,
    /// The stored definition text, XML-unescaped, without an added `=`.
    pub formula: String,
    /// The `localSheetId` attribute, when present.
    pub local_sheet_id: Option<usize>,
    /// The sheet `local_sheet_id` designates, when it designates one.
    pub scope_sheet: Option<String>,
}

/// Everything the engine load feeds the engine for one workbook.
#[derive(Clone, Debug, PartialEq)]
pub struct CompilerWorkbookSnapshot {
    /// `<workbookPr date1904>`: the epoch of every numeric date serial.
    pub date_system: DateSystem,
    /// `<calcPr iterate="1">`: the engine iterates circular references.
    pub iterative_calc_enabled: bool,
    /// The full parsed `<calcPr>`, `None` when the element is absent.
    pub calc_settings: Option<CalcSettings>,
    /// The package links external workbooks (`xl/externalLinks/` parts or
    /// `<externalReferences>`). Formulas and names may read cached external
    /// values a compiler cannot reproduce: compilers should refuse.
    pub has_external_links: bool,
    /// Every sheet in workbook order.
    pub sheets: Vec<CompilerSheetSnapshot>,
    /// Defined names exactly as the engine registers them.
    pub defined_names: Vec<CompilerDefinedName>,
    /// Calculation names the engine does not register as cell, range or
    /// constant, in document order.
    pub unconvertible_defined_names: Vec<CompilerUnconvertibleName>,
}

impl CompilerWorkbookSnapshot {
    /// The sheet named `name`, matched case-insensitively like Excel sheet
    /// references.
    pub fn sheet(&self, name: &str) -> Option<&CompilerSheetSnapshot> {
        self.sheets
            .iter()
            .find(|sheet| sheet.name == name)
            .or_else(|| {
                let folded = name.to_lowercase();
                self.sheets
                    .iter()
                    .find(|sheet| sheet.name.to_lowercase() == folded)
            })
    }
}

fn load_error(message: String) -> IoError {
    IoError::XlsxRead(crate::xlsx::ingest::staging::engine_error(message))
}

fn normalized_formula_text(text: &str) -> String {
    if text.starts_with('=') {
        text.to_owned()
    } else {
        format!("={text}")
    }
}

/// Every declared sheet name must be unique case-insensitively, inert sheets
/// included: compilers resolve sheet references case-insensitively.
fn validate_sheet_names(declared: &[(String, bool)]) -> Result<(), IoError> {
    let mut seen: HashMap<String, &str> = HashMap::with_capacity(declared.len());
    for (name, _) in declared {
        if let Some(existing) = seen.insert(name.to_lowercase(), name.as_str()) {
            return Err(load_error(format!(
                "Duplicate sheet name (case-insensitive): '{name}' conflicts with '{existing}'"
            )));
        }
    }
    Ok(())
}

impl NativeXlsxAdapter {
    /// Reads the engine-equivalent [`CompilerWorkbookSnapshot`] under
    /// `limits` (pass the limits the engine load would use, normally
    /// [`WorkbookLoadLimits::default`]).
    ///
    /// Fails where `stream_into_engine` fails on the package (source
    /// refusals, row/column/logical-cell/text budgets, duplicate sheet names,
    /// name registration errors), except that formula text is not parsed.
    pub fn read_compiler_snapshot(
        &mut self,
        limits: &WorkbookLoadLimits,
    ) -> Result<CompilerWorkbookSnapshot, IoError> {
        if let Some(error) = self.admission_error.take() {
            return Err(error);
        }
        self.budget.check()?;
        let result = self.compiler_snapshot(limits);
        self.finish_read(result)
    }

    /// Opens `bytes` and reads its [`CompilerWorkbookSnapshot`] (see
    /// [`Self::read_compiler_snapshot`]).
    pub fn read_compiler_snapshot_from_bytes(
        bytes: Vec<u8>,
        limits: &WorkbookLoadLimits,
    ) -> Result<CompilerWorkbookSnapshot, IoError> {
        <Self as crate::SpreadsheetReader>::open_bytes(bytes)?.read_compiler_snapshot(limits)
    }

    fn compiler_snapshot(
        &mut self,
        limits: &WorkbookLoadLimits,
    ) -> Result<CompilerWorkbookSnapshot, IoError> {
        validate_sheet_names(&self.declared_sheets)?;
        let date_system = self.date_system;

        // A scratch engine with the workbook's sheets and tables, exactly as
        // `stream_into_engine` prepares the real one.
        let mut engine = Engine::new(
            crate::workbook::WBResolver::default(),
            EvalConfig::default(),
        );
        engine.config.date_system = date_system;
        let worksheet_names: Vec<String> = self.sheets.iter().map(|s| s.name.clone()).collect();
        engine.adopt_file_sheets(worksheet_names.iter().map(String::as_str))?;
        for sheet in &self.sheets {
            if let Some(sheet_id) = engine.sheet_id(&sheet.name) {
                for table in &sheet.tables {
                    let (sr, sc, er, ec) = table.range;
                    let range = formualizer_eval::reference::RangeRef::new(
                        formualizer_eval::reference::CellRef::new(
                            sheet_id,
                            formualizer_eval::reference::Coord::from_excel(sr, sc, true, true),
                        ),
                        formualizer_eval::reference::CellRef::new(
                            sheet_id,
                            formualizer_eval::reference::Coord::from_excel(er, ec, true, true),
                        ),
                    );
                    let _ = engine.define_table(
                        &table.name,
                        range,
                        table.header_row,
                        table.headers.clone(),
                        table.totals_row,
                    );
                }
            }
        }

        let mut worksheets: HashMap<String, CompilerSheetSnapshot> = HashMap::new();
        let mut text_bytes = 0u64;
        for sheet in &self.sheets {
            super::super::options::checkpoint(&self.options.cancel)?;
            let refused: HashSet<(u32, u32)> = self
                .external
                .iter()
                .flat_map(|snapshot| snapshot.refused_formulas.keys())
                .filter(|(name, _, _)| name == &sheet.name)
                .map(|(_, row, col)| (row - 1, col - 1))
                .collect();
            let parsed = self.scan_sheet_inner(
                sheet,
                ScanLimits {
                    limits,
                    text_bytes_before: text_bytes,
                },
                date_system,
                false,
                None,
                true,
                true,
            )?;
            if let Some(error) = &parsed.stream_error {
                return Err(error.to_error());
            }
            text_bytes = text_bytes.saturating_add(parsed.text_bytes());
            crate::load_limits::enforce_sheet_dimension_limits(
                "calamine",
                &sheet.name,
                parsed.values.dimensions.0 as u32,
                parsed.values.dimensions.1 as u32,
                limits,
            )?;
            let populated = (parsed.values.values_observed as u64)
                .saturating_add(parsed.records.len() as u64)
                .saturating_add(parsed.data_table_members);
            if populated > limits.max_sheet_logical_cells {
                return Err(load_error(format!(
                    "Workbook load budget exceeded in calamine for sheet {}: observed populated cell count exceeds configured logical-cell budget of {}",
                    sheet.name, limits.max_sheet_logical_cells
                )));
            }

            // Value plane, as installed.
            let arrow = &parsed.values.arrow;
            let mut cells: BTreeMap<(u32, u32), CompilerCell> = BTreeMap::new();
            for (row, col) in crate::legacy_formula::arrays::populated_coordinates(arrow) {
                let (row0, col0) = (row as usize - 1, col as usize - 1);
                let value =
                    CompilerCellValue::from_literal(arrow.get_cell_value(row0, col0), date_system);
                if value != CompilerCellValue::Empty {
                    cells.insert(
                        (row, col),
                        CompilerCell {
                            value,
                            formula: None,
                            is_temporal_format: arrow.format_id(row0, col0).is_some(),
                        },
                    );
                }
            }

            // Formula authorship.
            let arrays: HashMap<(u32, u32), &crate::legacy_formula::arrays::ArrayFormula> = parsed
                .arrays
                .iter()
                .map(|array| ((array.row, array.col), array))
                .collect();
            let unanchored: HashMap<(u32, u32), &super::UnanchoredArray> = parsed
                .unanchored_arrays
                .iter()
                .map(|array| (array.cell, array))
                .collect();
            let mut data_table_cells: BTreeMap<(u32, u32), (CompilerFormulaKind, String)> =
                BTreeMap::new();
            for table in &parsed.data_tables {
                let rect = table.rect;
                let kind = CompilerFormulaKind::DataTable {
                    ref_rect: Some((rect.first_row, rect.first_col, rect.last_row, rect.last_col)),
                };
                for row in rect.first_row..=rect.last_row {
                    for col in rect.first_col..=rect.last_col {
                        data_table_cells.insert((row, col), (kind, table.text(row, col)));
                    }
                }
            }
            let caches = parsed.formula_caches.as_ref();
            let cached = |pos: (u32, u32)| {
                caches
                    .and_then(|caches| caches.get(&pos))
                    .cloned()
                    .unwrap_or(CompilerCellValue::Empty)
            };

            // Formula replay, as staged.
            let mut replay = FormulaReplayState::default();
            let mut formula_cells: Vec<((u32, u32), String)> = Vec::new();
            for record in &parsed.records {
                replay
                    .emit_record(
                        record.clone(),
                        &sheet.name,
                        |_, _| true,
                        |_, coord, text, _| {
                            let text = if refused.contains(&(coord.row, coord.col)) {
                                "#REF!"
                            } else {
                                text
                            };
                            formula_cells.push((
                                (coord.row + 1, coord.col + 1),
                                normalized_formula_text(text),
                            ));
                            Ok(())
                        },
                    )
                    .map_err(IoError::from)?;
            }
            for (pos, text) in formula_cells {
                if data_table_cells.contains_key(&pos) {
                    continue;
                }
                let kind = match arrays.get(&pos) {
                    Some(array) => {
                        let ref_rect = Some((array.row, array.col, array.last_row, array.last_col));
                        if array.dynamic {
                            CompilerFormulaKind::DynamicArray { ref_rect }
                        } else {
                            CompilerFormulaKind::LegacyCseArray { ref_rect }
                        }
                    }
                    // An array record no fence owns (its `ref` is not anchored at
                    // the cell) keeps its array kind and declared extent, so a
                    // consumer cannot mistake it for an ordinary formula.
                    None => match unanchored.get(&pos) {
                        Some(array) if array.dynamic => CompilerFormulaKind::DynamicArray {
                            ref_rect: array.declared,
                        },
                        Some(array) => CompilerFormulaKind::LegacyCseArray {
                            ref_rect: array.declared,
                        },
                        None => CompilerFormulaKind::Normal,
                    },
                };
                cells.insert(
                    pos,
                    CompilerCell {
                        value: CompilerCellValue::Empty,
                        formula: Some(CompilerFormula {
                            text,
                            kind,
                            cached_value: cached(pos),
                        }),
                        is_temporal_format: false,
                    },
                );
            }
            // Every data-table cell holds the engine's data-table formula.
            for (pos, (kind, text)) in data_table_cells {
                cells.insert(
                    pos,
                    CompilerCell {
                        value: CompilerCellValue::Empty,
                        formula: Some(CompilerFormula {
                            text,
                            kind,
                            cached_value: cached(pos),
                        }),
                        is_temporal_format: false,
                    },
                );
            }

            // `ArrayFormula::declare`: an anchored array owns its rectangle;
            // generated (non-formula) member values are removed. A fixed array
            // over the spill cap is refused instead and keeps its members.
            let max_spill_cells = u64::from(engine.config.spill.max_spill_cells);
            for array in &parsed.arrays {
                let anchored = cells
                    .get(&(array.row, array.col))
                    .is_some_and(|cell| cell.formula.is_some());
                let area = u64::from(array.last_row - array.row + 1)
                    * u64::from(array.last_col - array.col + 1);
                if !anchored || (!array.dynamic && area > max_spill_cells) {
                    continue;
                }
                let members: Vec<(u32, u32)> = cells
                    .range((array.row, array.col)..=(array.last_row, array.last_col))
                    .filter(|((row, col), cell)| {
                        array.owns_child(*row, *col) && cell.formula.is_none()
                    })
                    .map(|(pos, _)| *pos)
                    .collect();
                for pos in members {
                    cells.remove(&pos);
                }
            }

            let tables = sheet
                .tables
                .iter()
                .filter_map(|table| engine.table_metadata(&table.name))
                .filter(|meta| meta.sheet == sheet.name)
                .map(|meta| TableDefinition {
                    name: meta.name,
                    range: (meta.start_row, meta.start_col, meta.end_row, meta.end_col),
                    header_row: meta.header_row,
                    headers: meta.headers,
                    totals_row: meta.totals_row,
                })
                .collect();
            worksheets.insert(
                sheet.name.clone(),
                CompilerSheetSnapshot {
                    name: sheet.name.clone(),
                    is_worksheet: true,
                    cells,
                    tables,
                },
            );
        }

        // Names: the engine load's registration, on the scratch engine.
        super::super::options::checkpoint(&self.options.cancel)?;
        let state = self.names.registration_state();
        let registered = self
            .names
            .register(&mut engine)
            .map_err(IoError::from)
            .and_then(|()| self.names.import_diagnostics());
        self.names.restore_registration_state(state);
        let diagnostics = registered?;
        for diagnostic in &diagnostics {
            if diagnostic.local_sheet_id.is_some() && diagnostic.scope_sheet.is_none() {
                continue;
            }
            let scope = match diagnostic.scope_sheet.as_deref() {
                Some(sheet) => {
                    let Some(id) = engine.sheet_id(sheet) else {
                        continue;
                    };
                    NameScope::Sheet(id)
                }
                None => NameScope::Workbook,
            };
            let error = formualizer_common::ExcelError::new(ExcelErrorKind::Name).with_message(
                format!("Defined name `{}` could not be evaluated", diagnostic.name),
            );
            if let Err(error) = engine.define_name(
                &diagnostic.name,
                NamedDefinition::Literal(LiteralValue::Error(error)),
                scope,
            ) && !self
                .names
                .skippable_name_registration_error(&diagnostic.name, &error)
            {
                return Err(load_error(error.to_string()));
            }
        }
        let diagnosed: HashSet<(String, Option<String>)> = diagnostics
            .iter()
            .map(|d| {
                (
                    d.name.to_lowercase(),
                    d.scope_sheet.as_ref().map(|s| s.to_lowercase()),
                )
            })
            .collect();

        let worksheet_set: HashMap<String, &str> = worksheet_names
            .iter()
            .map(|name| (name.to_lowercase(), name.as_str()))
            .collect();
        let mut defined_names = Vec::new();
        // `(folded name, folded scope sheet)` the engine holds as a cell,
        // range or constant it could evaluate.
        let mut convertible: HashSet<(String, Option<String>)> = HashSet::new();
        for entry in engine.named_ranges_snapshot() {
            let scope_sheet = match entry.scope {
                NameScope::Workbook => None,
                NameScope::Sheet(id) => Some(engine.sheet_name(id).to_owned()),
            };
            let key = (
                entry.name.to_lowercase(),
                scope_sheet.as_ref().map(|s| s.to_lowercase()),
            );
            let rect = |start: &formualizer_eval::reference::CellRef,
                        end: &formualizer_eval::reference::CellRef| {
                let sheet = engine.sheet_name(start.sheet_id);
                (
                    worksheet_set
                        .get(&sheet.to_lowercase())
                        .map(|s| s.to_string()),
                    sheet.to_owned(),
                    start.coord.row() + 1,
                    start.coord.col() + 1,
                    end.coord.row() + 1,
                    end.coord.col() + 1,
                )
            };
            let definition = match &entry.definition {
                NamedDefinition::Cell(cell) => {
                    let (known, sheet, row, col, _, _) = rect(cell, cell);
                    match known {
                        Some(sheet) => CompilerDefinedNameDefinition::Cell { sheet, row, col },
                        None => CompilerDefinedNameDefinition::MissingSheetRef {
                            sheet,
                            start_row: row,
                            start_col: col,
                            end_row: row,
                            end_col: col,
                        },
                    }
                }
                NamedDefinition::Range(range) => {
                    let (known, sheet, start_row, start_col, end_row, end_col) =
                        rect(&range.start, &range.end);
                    match known {
                        Some(sheet) => CompilerDefinedNameDefinition::Range {
                            sheet,
                            start_row,
                            start_col,
                            end_row,
                            end_col,
                        },
                        None => CompilerDefinedNameDefinition::MissingSheetRef {
                            sheet,
                            start_row,
                            start_col,
                            end_row,
                            end_col,
                        },
                    }
                }
                NamedDefinition::Literal(value) => {
                    CompilerDefinedNameDefinition::Literal(value.clone())
                }
                NamedDefinition::Formula { .. } => continue,
            };
            if !matches!(
                definition,
                CompilerDefinedNameDefinition::MissingSheetRef { .. }
            ) && !diagnosed.contains(&key)
            {
                convertible.insert(key);
            }
            defined_names.push(CompilerDefinedName {
                name: entry.name,
                scope: if scope_sheet.is_some() {
                    DefinedNameScope::Sheet
                } else {
                    DefinedNameScope::Workbook
                },
                scope_sheet,
                definition,
            });
        }
        let declared_names: Vec<&str> = self
            .declared_sheets
            .iter()
            .map(|(name, _)| name.as_str())
            .collect();
        let unconvertible_defined_names = self
            .names
            .raw_calculation_names()
            .iter()
            .filter_map(|(name, formula, local)| {
                let scope_sheet = local.and_then(|i| declared_names.get(i).map(|s| s.to_string()));
                let key = (
                    name.to_lowercase(),
                    scope_sheet.as_ref().map(|s| s.to_lowercase()),
                );
                (!convertible.contains(&key)).then(|| CompilerUnconvertibleName {
                    name: name.clone(),
                    formula: formula.clone(),
                    local_sheet_id: *local,
                    scope_sheet,
                })
            })
            .collect();

        let sheets = self
            .declared_sheets
            .iter()
            .map(|(name, is_worksheet)| {
                worksheets
                    .remove(name)
                    .filter(|_| *is_worksheet)
                    .unwrap_or_else(|| CompilerSheetSnapshot {
                        name: name.clone(),
                        is_worksheet: false,
                        cells: BTreeMap::new(),
                        tables: Vec::new(),
                    })
            })
            .collect();

        Ok(CompilerWorkbookSnapshot {
            date_system,
            iterative_calc_enabled: self.calc_settings.as_ref().is_some_and(|s| s.iterate),
            calc_settings: self.calc_settings.clone(),
            has_external_links: self.has_links,
            sheets,
            defined_names,
            unconvertible_defined_names,
        })
    }
}

#[cfg(test)]
mod tests;
