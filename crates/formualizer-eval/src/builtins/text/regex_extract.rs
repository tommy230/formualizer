//! REGEXEXTRACT(text, pattern, [return_mode], [case_sensitivity])

use super::super::utils::collapse_if_scalar;
use crate::args::{ArgSchema, ShapeKind};
use crate::function::Function;
use crate::traits::{ArgumentHandle, CalcValue, FunctionContext};
use formualizer_common::{ArgKind, CoercionPolicy, ExcelError, ExcelErrorKind, LiteralValue};
use formualizer_macros::func_caps;
use regex::RegexBuilder;

fn arg_schema_regexextract() -> Vec<ArgSchema> {
    (0..4)
        .map(|i| ArgSchema {
            kinds: smallvec::smallvec![ArgKind::Any],
            required: i < 2,
            by_ref: false,
            shape: ShapeKind::Scalar,
            coercion: CoercionPolicy::None,
            max: None,
            repeating: None,
            default: None,
        })
        .collect()
}

/// A date/time is its serial number to Excel (in the workbook's date system).
fn temporal_as_serial(value: LiteralValue, system: crate::engine::DateSystem) -> LiteralValue {
    match value {
        LiteralValue::Date(_)
        | LiteralValue::DateTime(_)
        | LiteralValue::Time(_)
        | LiteralValue::Duration(_) => match value.as_serial_number_for(system) {
            Some(n) => LiteralValue::Number(n),
            None => LiteralValue::Error(ExcelError::new_value()),
        },
        other => other,
    }
}

/// The scalar an argument holds (the top-left cell of a range or array).
fn scalar_arg(
    value: CalcValue<'_>,
    system: crate::engine::DateSystem,
) -> Result<LiteralValue, ExcelError> {
    let value = match value {
        CalcValue::Scalar(v) | CalcValue::AnnotatedScalar(v, _) => v,
        CalcValue::Range(rv) => rv.get_cell(0, 0),
        CalcValue::Callable(_) => LiteralValue::Error(
            ExcelError::new(ExcelErrorKind::Calc).with_message("LAMBDA value must be invoked"),
        ),
    };
    let value = match value {
        LiteralValue::Array(rows) => rows
            .into_iter()
            .next()
            .and_then(|row| row.into_iter().next())
            .unwrap_or(LiteralValue::Empty),
        other => other,
    };
    Ok(temporal_as_serial(value, system))
}

/// The text a `text`/`pattern` argument reads: a number is written the way
/// Excel turns it into text (`number_to_text`: 15 significant digits), a
/// logical as `TRUE`/`FALSE`, a blank as empty text; an error propagates.
fn text_arg(arg: &ArgumentHandle<'_, '_>) -> Result<Result<String, ExcelError>, ExcelError> {
    Ok(Ok(
        match scalar_arg(arg.value_for_text()?, arg.date_system())? {
            LiteralValue::Text(s) => s,
            LiteralValue::Empty => String::new(),
            LiteralValue::Boolean(b) => if b { "TRUE" } else { "FALSE" }.to_string(),
            LiteralValue::Int(i) => crate::coercion::number_to_text(i as f64),
            LiteralValue::Number(n) => crate::coercion::number_to_text(n),
            LiteralValue::Error(e) => return Ok(Err(e)),
            other => other.to_string(),
        },
    ))
}

/// Reads an optional integer flag; omitted or blank yields `0`.
fn flag_arg(
    args: &[ArgumentHandle<'_, '_>],
    idx: usize,
) -> Result<Result<i64, ExcelError>, ExcelError> {
    let Some(arg) = args.get(idx) else {
        return Ok(Ok(0));
    };
    // Match `xlrt_rs::text_regex::regex_flag`: an explicitly omitted flag
    // (`REGEXEXTRACT(t, p, , 1)` or `REGEXEXTRACT(t, p, 0, )`) is `#VALUE!`,
    // whereas an absent trailing argument defaults to `0` above.
    if arg.is_omitted() {
        return Ok(Err(ExcelError::new_value()));
    }
    let n = match scalar_arg(arg.value()?, arg.date_system())? {
        LiteralValue::Empty => 0.0,
        LiteralValue::Int(i) => i as f64,
        LiteralValue::Number(n) => n,
        LiteralValue::Boolean(b) => f64::from(u8::from(b)),
        LiteralValue::Text(s) => match s.trim().parse::<f64>() {
            Ok(n) if n.is_finite() => n,
            _ => return Ok(Err(ExcelError::new_value())),
        },
        LiteralValue::Error(e) => return Ok(Err(e)),
        _ => return Ok(Err(ExcelError::new_value())),
    };
    if !n.is_finite() {
        return Ok(Err(ExcelError::new_value()));
    }
    Ok(Ok(n.trunc() as i64))
}

macro_rules! try_excel {
    ($e:expr) => {
        match $e? {
            Ok(v) => v,
            Err(e) => return Ok(CalcValue::Scalar(LiteralValue::Error(e))),
        }
    };
}

/// Compiled-program budget per pattern (the `regex` crate default, pinned so
/// a dependency upgrade cannot silently loosen it). Patterns whose program
/// would exceed it are rejected as invalid instead of compiled.
const REGEX_SIZE_LIMIT: usize = 10 * (1 << 20);
/// Lazy-DFA cache budget per compiled pattern.
const REGEX_DFA_SIZE_LIMIT: usize = 2 * (1 << 20);

thread_local! {
    /// Compiled patterns, one map per case mode so lookups borrow the pattern.
    static REGEX_CACHE: std::cell::RefCell<[rustc_hash::FxHashMap<Box<str>, regex::Regex>; 2]> =
        std::cell::RefCell::new(Default::default());
}

/// Compile `pattern` through a small per-thread cache: a sheet typically runs
/// one pattern down a whole column, and compiling costs far more than
/// matching a cell. Only short patterns are cached and the cache is cleared
/// when full, so hostile streams of distinct patterns cannot grow it beyond
/// `MAX_ENTRIES` programs.
fn compiled_regex(pattern: &str, case_insensitive: bool) -> Option<regex::Regex> {
    const MAX_ENTRIES: usize = 32;
    const MAX_PATTERN_BYTES: usize = 256;
    let compile = || {
        RegexBuilder::new(pattern)
            .case_insensitive(case_insensitive)
            .size_limit(REGEX_SIZE_LIMIT)
            .dfa_size_limit(REGEX_DFA_SIZE_LIMIT)
            .build()
            .ok()
    };
    if pattern.len() > MAX_PATTERN_BYTES {
        return compile();
    }
    let mode = usize::from(case_insensitive);
    REGEX_CACHE.with(|cache| {
        if let Some(re) = cache.borrow()[mode].get(pattern) {
            return Some(re.clone());
        }
        let re = compile()?;
        let mut cache = cache.borrow_mut();
        if cache[0].len() + cache[1].len() >= MAX_ENTRIES {
            cache[0].clear();
            cache[1].clear();
        }
        cache[mode].insert(pattern.into(), re.clone());
        Some(re)
    })
}

/// Capture-group count above which a match-bounds search uses
/// [`capture_free_regex`] (the measured cliff is between 1,000 and 3,000).
const MAX_FAST_CAPTURE_GROUPS: usize = 256;

/// `pattern` recompiled with every capture group turned non-capturing.
///
/// Group structure does not change which text a leftmost-first regex
/// matches (Rust `regex` has no backreferences), but thousands of capture
/// slots push the `regex` crate off its lazy DFA:
/// `REGEXEXTRACT(REPT("a",32767), REPT("(a|aa)",3000))` took ~12 s, against
/// ~0.1 s for the same pattern without captures.
///
/// The rewrite is textual: only each capture group's opener (`(`,
/// `(?P<name>` or `(?<name>`, located by the parsed AST's spans) becomes
/// `(?:`, so every group boundary, flag, class and escape is kept verbatim.
/// Printing a modified HIR instead is not round-trip safe: it prints the
/// capture-free `(a{2})?b` as `a{2}?b`, a lazy `a{2}` that needs both `a`s.
fn capture_free_regex(pattern: &str, case_insensitive: bool) -> Option<regex::Regex> {
    use regex_syntax::ast::{self, Ast, GroupKind};
    struct Openers(Vec<std::ops::Range<usize>>);
    impl ast::Visitor for Openers {
        type Output = Vec<std::ops::Range<usize>>;
        type Err = std::convert::Infallible;
        fn finish(self) -> Result<Self::Output, Self::Err> {
            Ok(self.0)
        }
        fn visit_pre(&mut self, a: &Ast) -> Result<(), Self::Err> {
            if let Ast::Group(g) = a {
                let start = g.span.start.offset;
                match &g.kind {
                    GroupKind::CaptureIndex(_) => self.0.push(start..start + 1),
                    // `name.span` covers the name; the opener ends at `>`.
                    GroupKind::CaptureName { name, .. } => {
                        self.0.push(start..name.span.end.offset + 1)
                    }
                    GroupKind::NonCapturing(_) => {}
                }
            }
            Ok(())
        }
    }
    let parsed = ast::parse::ParserBuilder::new()
        .build()
        .parse(pattern)
        .ok()?;
    let Ok(mut openers) = ast::visit(&parsed, Openers(Vec::new()));
    openers.sort_unstable_by_key(|r| r.start);
    let mut rewritten = String::with_capacity(pattern.len() + 2 * openers.len());
    let mut last = 0;
    for r in openers {
        rewritten.push_str(&pattern[last..r.start]);
        rewritten.push_str("(?:");
        last = r.end;
    }
    rewritten.push_str(&pattern[last..]);
    RegexBuilder::new(&rewritten)
        .case_insensitive(case_insensitive)
        .size_limit(REGEX_SIZE_LIMIT)
        .dfa_size_limit(REGEX_DFA_SIZE_LIMIT)
        .build()
        .ok()
}

#[cfg(test)]
pub(super) fn regex_cache_len() -> usize {
    REGEX_CACHE.with(|cache| cache.borrow().iter().map(|m| m.len()).sum())
}

/// Extracts text matching a regular expression.
///
/// # Remarks
/// - `return_mode`: `0` first match (default), `1` all matches as a column array,
///   `2` capture groups of the first match as a row array.
/// - `case_sensitivity`: `0` case-sensitive (default), `1` case-insensitive.
/// - Returns `#N/A` when nothing matches and `#VALUE!` for an invalid pattern or flag.
/// - With `return_mode=2`, groups that do not participate yield empty text and a pattern
///   without capture groups yields `#VALUE!`.
/// - Patterns use the Rust `regex` syntax; PCRE-only constructs such as lookaround and
///   backreferences are rejected as invalid.
///
/// # Examples
///
/// ```yaml,sandbox
/// title: "First number in text"
/// formula: '=REGEXEXTRACT("Order 42 of 100", "[0-9]+")'
/// expected: "42"
/// ```
///
/// ```yaml,sandbox
/// title: "All numbers in text"
/// formula: '=REGEXEXTRACT("Order 42 of 100", "[0-9]+", 1)'
/// expected: "{42;100}"
/// ```
///
/// ```yaml,docs
/// related:
///   - TEXTSPLIT
///   - SEARCH
///   - MID
/// faq:
///   - q: "What does REGEXEXTRACT return when the pattern does not match?"
///     a: "It returns #N/A."
/// ```
#[derive(Debug)]
pub struct RegexExtractFn;
/// [formualizer-docgen:schema:start]
/// Name: REGEXEXTRACT
/// Type: RegexExtractFn
/// Min args: 2
/// Max args: 4
/// Variadic: false
/// Signature: REGEXEXTRACT(arg1: any@scalar, arg2: any@scalar, arg3?: any@scalar, arg4?: any@scalar)
/// Arg schema: arg1{kinds=any,required=true,shape=scalar,by_ref=false,coercion=None,max=None,repeating=None,default=false}; arg2{kinds=any,required=true,shape=scalar,by_ref=false,coercion=None,max=None,repeating=None,default=false}; arg3{kinds=any,required=false,shape=scalar,by_ref=false,coercion=None,max=None,repeating=None,default=false}; arg4{kinds=any,required=false,shape=scalar,by_ref=false,coercion=None,max=None,repeating=None,default=false}
/// Caps: PURE, MAY_SPILL
/// [formualizer-docgen:schema:end]
impl Function for RegexExtractFn {
    func_caps!(PURE, MAY_SPILL);

    fn name(&self) -> &'static str {
        "REGEXEXTRACT"
    }

    fn min_args(&self) -> usize {
        2
    }

    fn arg_schema(&self) -> &'static [ArgSchema] {
        static SCHEMA: std::sync::LazyLock<Vec<ArgSchema>> =
            std::sync::LazyLock::new(arg_schema_regexextract);
        &SCHEMA
    }

    fn eval<'a, 'b, 'c>(
        &self,
        args: &'c [ArgumentHandle<'a, 'b>],
        ctx: &dyn FunctionContext<'b>,
    ) -> Result<CalcValue<'b>, ExcelError> {
        let text = try_excel!(text_arg(&args[0]));
        let pattern = try_excel!(text_arg(&args[1]));
        let return_mode = try_excel!(flag_arg(args, 2));
        let case_mode = try_excel!(flag_arg(args, 3));

        let value_err = |msg: &str| {
            Ok(CalcValue::Scalar(LiteralValue::Error(
                ExcelError::new_value().with_message(msg.to_string()),
            )))
        };
        let case_insensitive = match case_mode {
            0 => false,
            1 => true,
            _ => return value_err("case_sensitivity must be 0 or 1"),
        };
        if !(0..=2).contains(&return_mode) {
            return value_err("return_mode must be 0, 1 or 2");
        }
        let Some(mut re) = compiled_regex(&pattern, case_insensitive) else {
            return value_err("invalid regular expression");
        };
        // Modes 0 and 1 only need match bounds; see `capture_free_regex`.
        if return_mode != 2
            && re.captures_len() > MAX_FAST_CAPTURE_GROUPS
            && let Some(plain) = capture_free_regex(&pattern, case_insensitive)
        {
            re = plain;
        }

        let no_match = || {
            Ok(CalcValue::Scalar(LiteralValue::Error(ExcelError::new(
                ExcelErrorKind::Na,
            ))))
        };
        match return_mode {
            0 => match re.find(&text) {
                Some(m) => Ok(CalcValue::Scalar(LiteralValue::Text(
                    m.as_str().to_string(),
                ))),
                None => no_match(),
            },
            1 => {
                const MAX_MATCHES: usize = 100_000;
                let mut rows: Vec<Vec<LiteralValue>> = Vec::new();
                for m in re.find_iter(&text) {
                    if rows.len() >= MAX_MATCHES {
                        return Ok(CalcValue::Scalar(LiteralValue::Error(
                            ExcelError::new_num()
                                .with_message("REGEXEXTRACT exceeded maximum matches"),
                        )));
                    }
                    rows.push(vec![LiteralValue::Text(m.as_str().to_string())]);
                }
                if rows.is_empty() {
                    return no_match();
                }
                Ok(collapse_if_scalar(rows, ctx.date_system()))
            }
            _ => {
                if re.captures_len() < 2 {
                    return value_err("pattern has no capturing groups");
                }
                let Some(caps) = re.captures(&text) else {
                    return no_match();
                };
                let row: Vec<LiteralValue> = caps
                    .iter()
                    .skip(1)
                    .map(|g| {
                        LiteralValue::Text(g.map_or(String::new(), |m| m.as_str().to_string()))
                    })
                    .collect();
                Ok(collapse_if_scalar(vec![row], ctx.date_system()))
            }
        }
    }
}

pub fn register_builtins() {
    crate::function_registry::register_builtin(std::sync::Arc::new(RegexExtractFn));
}

#[cfg(test)]
mod tests {
    use super::{RegexBuilder, capture_free_regex};
    use crate::test_workbook::TestWorkbook;
    use formualizer_common::{ExcelErrorKind, LiteralValue};

    fn eval(formula: &str) -> LiteralValue {
        static BUILTINS: std::sync::Once = std::sync::Once::new();
        BUILTINS.call_once(crate::builtins::load_builtins);
        let ast = formualizer_parse::parser::Parser::new(formula)
            .unwrap()
            .parse()
            .unwrap();
        match TestWorkbook::new().interpreter().evaluate_ast(&ast) {
            Ok(v) => v.into_literal(),
            Err(e) => LiteralValue::Error(e),
        }
    }

    fn text(s: &str) -> LiteralValue {
        LiteralValue::Text(s.into())
    }

    fn row(items: &[&str]) -> LiteralValue {
        LiteralValue::Array(vec![items.iter().map(|s| text(s)).collect()])
    }

    fn col(items: &[&str]) -> LiteralValue {
        LiteralValue::Array(items.iter().map(|s| vec![text(s)]).collect())
    }

    fn err_kind(v: LiteralValue) -> ExcelErrorKind {
        match v {
            LiteralValue::Error(e) => e.kind,
            other => panic!("expected error, got {other:?}"),
        }
    }

    #[test]
    fn modes_and_case() {
        assert_eq!(eval(r#"=REGEXEXTRACT("ab 12 cd 345","\d+")"#), text("12"));
        assert_eq!(
            eval(r#"=REGEXEXTRACT("ab 12 cd 345","\d+",1)"#),
            col(&["12", "345"])
        );
        assert_eq!(
            eval(r#"=REGEXEXTRACT("x=1;y=2","(\w)=(\d)(z)?",2)"#),
            row(&["x", "1", ""])
        );
        assert_eq!(eval(r#"=REGEXEXTRACT("ABC","b",0,1)"#), text("B"));
        assert_eq!(eval(r#"=_xlfn.REGEXEXTRACT(12345,"3.")"#), text("34"));
    }

    #[test]
    fn errors() {
        assert_eq!(
            err_kind(eval(r#"=REGEXEXTRACT("ABC","b")"#)),
            ExcelErrorKind::Na
        );
        assert_eq!(
            err_kind(eval(r#"=REGEXEXTRACT("abc","(")"#)),
            ExcelErrorKind::Value
        );
        assert_eq!(
            err_kind(eval(r#"=REGEXEXTRACT("abc","b",3)"#)),
            ExcelErrorKind::Value
        );
        assert_eq!(
            err_kind(eval(r#"=REGEXEXTRACT("abc","b",0,2)"#)),
            ExcelErrorKind::Value
        );
        assert_eq!(
            err_kind(eval(r#"=REGEXEXTRACT("abc","b","NaN")"#)),
            ExcelErrorKind::Value
        );
        assert_eq!(
            err_kind(eval(r#"=REGEXEXTRACT("abc","b",2)"#)),
            ExcelErrorKind::Value
        );
        assert_eq!(
            err_kind(eval(r#"=REGEXEXTRACT(1/0,"b")"#)),
            ExcelErrorKind::Div
        );
    }

    fn num(v: LiteralValue) -> f64 {
        match v {
            LiteralValue::Number(n) => n,
            LiteralValue::Int(i) => i as f64,
            other => panic!("expected a number, got {other:?}"),
        }
    }

    /// Flag coercion: numeric text (trimmed), logicals and fractions truncate;
    /// an explicitly omitted flag, empty text and out-of-range values are
    /// `#VALUE!`; an error flag propagates.
    #[test]
    fn flag_arguments_coerce_like_excel() {
        assert_eq!(eval(r#"=REGEXEXTRACT("abc","b","1")"#), text("b"));
        assert_eq!(eval(r#"=REGEXEXTRACT("abc","b"," 0 ")"#), text("b"));
        assert_eq!(eval(r#"=REGEXEXTRACT("abc","b",TRUE)"#), text("b"));
        assert_eq!(eval(r#"=REGEXEXTRACT("abc","b",0.9)"#), text("b"));
        assert_eq!(eval(r#"=REGEXEXTRACT("ABC","abc",0,1)"#), text("ABC"));
        for f in [
            r#"=REGEXEXTRACT("abc","b",-1)"#,
            r#"=REGEXEXTRACT("abc","b",)"#,
            r#"=REGEXEXTRACT("abc","b",,1)"#,
            r#"=REGEXEXTRACT("abc","b","")"#,
            r#"=REGEXEXTRACT("ABC","abc",0,2)"#,
        ] {
            assert_eq!(err_kind(eval(f)), ExcelErrorKind::Value, "{f}");
        }
        assert_eq!(
            err_kind(eval(r#"=REGEXEXTRACT("abc","b",NA())"#)),
            ExcelErrorKind::Na
        );
        assert_eq!(
            err_kind(eval(r#"=REGEXEXTRACT("ABC","abc",0,0)"#)),
            ExcelErrorKind::Na
        );
        assert_eq!(
            err_kind(eval(r#"=REGEXEXTRACT("x",NA())"#)),
            ExcelErrorKind::Na
        );
    }

    /// The text argument is read as Excel writes a value into text.
    #[test]
    fn non_text_inputs_are_read_as_text() {
        assert_eq!(eval(r#"=REGEXEXTRACT(TRUE,".*")"#), text("TRUE"));
        assert_eq!(eval(r#"=REGEXEXTRACT(0.1+0.2,".*")"#), text("0.3"));
        assert_eq!(
            eval(r#"=REGEXEXTRACT(123456789012,".*")"#),
            text("123456789012")
        );
        assert_eq!(eval(r#"=REGEXEXTRACT(-0,".*")"#), text("0"));
        assert_eq!(eval(r#"=REGEXEXTRACT(3.25,"\.\d+")"#), text(".25"));
        assert_eq!(eval(r#"=REGEXEXTRACT("","",0)"#), text(""));
        assert_eq!(eval(r#"=REGEXEXTRACT("","",1)"#), text(""));
        assert_eq!(eval(r#"=REGEXEXTRACT("aaa","a*?",0)"#), text(""));
        assert_eq!(eval(r#"=REGEXEXTRACT("a1","(?P<x>\d)",2)"#), text("1"));
        assert_eq!(eval(r#"=REGEXEXTRACT("Straße ÄÖ","\w+")"#), text("Straße"));
        assert_eq!(
            eval(r#"=REGEXEXTRACT("Straße ÄÖ","straße",0,1)"#),
            text("Straße")
        );
    }

    /// Mode 1 spills a column of matches and mode 2 a row of groups; both
    /// feed array consumers.
    #[test]
    fn array_results_feed_consumers() {
        assert_eq!(
            eval(r#"=REGEXEXTRACT("a1b22c333","\d+",1)"#),
            col(&["1", "22", "333"])
        );
        assert_eq!(
            num(eval(r#"=COUNTA(REGEXEXTRACT("a1b22c333","\d+",1))"#)),
            3.0
        );
        assert_eq!(
            num(eval(r#"=ROWS(REGEXEXTRACT("a1b22c333","\d+",1))"#)),
            3.0
        );
        assert_eq!(num(eval(r#"=SUM(REGEXEXTRACT("a1b22c333","\d+",1))"#)), 0.0);
        assert_eq!(
            num(eval(r#"=SUM(REGEXEXTRACT("a1b22c333","\d+",1)*1)"#)),
            356.0
        );
        assert_eq!(
            eval(r#"=INDEX(REGEXEXTRACT("a1b22c333","\d+",1),2)"#),
            text("22")
        );
        assert_eq!(
            eval(r#"=TEXTJOIN(",",TRUE,REGEXEXTRACT("a1b22c333","\d+",1))"#),
            text("1,22,333")
        );
        assert_eq!(
            eval(r#"=TEXTJOIN(",",TRUE,REGEXEXTRACT("a1-b22","([a-z])(\d)",2))"#),
            text("a,1")
        );
        assert_eq!(num(eval(r#"=COUNTA(REGEXEXTRACT("abc","\d+",1))"#)), 1.0);
    }

    /// A mode-1 anchor spills down, a mode-2 anchor across, and a single
    /// match stays a scalar.
    #[test]
    fn spills_from_an_anchor_cell() {
        use crate::engine::{EvalConfig, eval::Engine};
        crate::builtins::load_builtins();
        let mut engine = Engine::new(TestWorkbook::new(), EvalConfig::default());
        let s = "Sheet1";
        engine.set_cell_value(s, 1, 1, text("a1b22c333")).unwrap();
        engine
            .set_cell_value(s, 4, 1, LiteralValue::Number(3.25))
            .unwrap();
        for (row, col, f) in [
            (1, 3, r#"=REGEXEXTRACT(A1,"\d+",1)"#),
            (1, 4, r#"=REGEXEXTRACT(A1,"([a-z])(\d)(\d)?",2)"#),
            (3, 6, r#"=REGEXEXTRACT(A4,"\d+",1)"#),
            (1, 7, r#"=REGEXEXTRACT(A1,"\d+",1)&"!""#),
        ] {
            let ast = formualizer_parse::parser::parse(f).unwrap();
            engine.set_cell_formula(s, row, col, ast).unwrap();
        }
        engine.evaluate_all().unwrap();
        let at = |r, c| engine.get_cell_value(s, r, c);
        assert_eq!(at(1, 3), Some(text("1")));
        assert_eq!(at(2, 3), Some(text("22")));
        assert_eq!(at(3, 3), Some(text("333")));
        assert_eq!(at(1, 4), Some(text("a")));
        assert_eq!(at(1, 5), Some(text("1")));
        assert_eq!(at(1, 6), Some(text("")));
        assert_eq!(at(3, 6), Some(text("3")));
        assert_eq!(at(4, 6), Some(text("25")));
        assert_eq!(at(3, 7), Some(text("333!")));
    }

    #[test]
    fn compile_cache_is_bounded() {
        for i in 0..100 {
            let _ = eval(&format!("=REGEXEXTRACT(\"x{i}\",\"x{i}\")"));
        }
        assert!(super::regex_cache_len() <= 32);
    }

    /// Thousands of capture groups pushed the `regex` crate off its lazy DFA
    /// (~12 s for this formula); match-bounds modes now search a
    /// capture-free equivalent.
    #[test]
    fn many_capture_groups_use_a_capture_free_search_for_match_bounds() {
        let num = |v: LiteralValue| match v {
            LiteralValue::Number(n) => n,
            LiteralValue::Int(i) => i as f64,
            other => panic!("{other:?}"),
        };
        let v = eval("=LEN(REGEXEXTRACT(REPT(\"a\",32767),REPT(\"(a|aa)\",300)))");
        assert_eq!(num(v), 300.0);
        // 260 groups, case-insensitive, first match and all matches.
        assert_eq!(
            num(eval(
                "=LEN(REGEXEXTRACT(\"x\"&REPT(\"AB\",200),REPT(\"(a)(b)\",130),0,1))"
            )),
            260.0
        );
        assert_eq!(
            num(eval(
                "=ROWS(REGEXEXTRACT(REPT(\"ab\",300),REPT(\"(a)(b)\",130),1))"
            )),
            2.0
        );
        assert!(matches!(
            eval("=REGEXEXTRACT(\"xAbAb\",REPT(\"(a)(b)\",130),0,1)"),
            LiteralValue::Error(e) if e.kind == ExcelErrorKind::Na
        ));
    }

    /// Past the capture-group threshold the match bounds must not change:
    /// the HIR printer turned `(a{2})?b` into the lazy `a{2}?b`, so 256
    /// leading `(x)` groups turned a match into `#N/A`.
    #[test]
    fn capture_free_rewrite_keeps_nested_repetition_bounds() {
        let prefix = "(x)".repeat(256);
        let hay = format!("{}b", "x".repeat(256));
        let f = format!("=REGEXEXTRACT(\"{hay}\",\"{prefix}(a{{2}})?b\")");
        assert_eq!(eval(&f), text(&hay));
        let f = format!("=REGEXEXTRACT(\"{hay}\",\"{prefix}(a{{2}})?b\",1)");
        assert_eq!(eval(&f), text(&hay));
        for tail in [
            "(a{2})?b",
            "(a+)*b",
            "(?i)(a{2})?b",
            "(?P<k>a{2})?b",
            "(?<k>a{2})?b",
        ] {
            let p = format!("{prefix}{tail}");
            let original = RegexBuilder::new(&p).build().unwrap();
            assert!(original.captures_len() > super::MAX_FAST_CAPTURE_GROUPS);
            let plain = capture_free_regex(&p, false).unwrap();
            assert_eq!(plain.captures_len(), 1, "{tail}");
            for h in [
                format!("{}b", "x".repeat(256)),
                format!("{}aab", "x".repeat(256)),
                format!("{}ab", "x".repeat(256)),
                format!("{}AAB aaab", "x".repeat(256)),
            ] {
                let a: Vec<_> = original.find_iter(&h).map(|m| m.range()).collect();
                let b: Vec<_> = plain.find_iter(&h).map(|m| m.range()).collect();
                assert_eq!(a, b, "{tail} on {h:?}");
            }
        }
    }

    /// The capture-free program matches exactly what the original does.
    #[test]
    fn capture_free_regex_matches_like_the_original() {
        let patterns = [
            r"(a|ab)(c|bcd)(d*)",
            r"(?i)(x)(Y)+z",
            r"((a)|b)+?c",
            r"(?m)^(\w+)\s(\d{2,3})$",
            r"(?:(a)|(b))\b(c)?",
            r"(?P<n>\d+)\.(\d*)",
            r"(é|E)(\p{L})",
            r"\((a)\)",
            r"[(](a)[)]",
            r"(a{2})?b",
            r"(a+)*b",
            r"(?i)(a{2})?b",
            r"(?P<k>a{2})?b",
            r"(?<k>a{2,3}?)+?b",
            r"(a)??(b{1,2})+?",
            r"(?x) ( a # comment (x)
                 ) {2} b",
            r"(?i:(a)B)(?-i)(c)",
            r"((?:x)(y)|z)*",
            r"(\p{Greek}+)?\d",
            r"([)(])\)",
            r"()b",
        ];
        let hays = [
            "aab b aaab ab aaaab",
            "ab aAbc ABC c",
            "xyxyz z",
            "αβγ1 1",
            ")) ()",
            "abcd abcdd",
            "xyyz XYZ xY",
            "aababc",
            "foo 123\nbar 45\nbaz 6",
            "a c bc ac",
            "12.5 x 7.",
            "éa Eb",
            "(a) a",
            "x(a)",
        ];
        for case_insensitive in [false, true] {
            for p in patterns {
                let original = RegexBuilder::new(p)
                    .case_insensitive(case_insensitive)
                    .build()
                    .unwrap();
                let plain = capture_free_regex(p, case_insensitive).unwrap();
                assert_eq!(plain.captures_len(), 1, "{p}");
                for h in hays {
                    let a: Vec<_> = original.find_iter(h).map(|m| m.range()).collect();
                    let b: Vec<_> = plain.find_iter(h).map(|m| m.range()).collect();
                    assert_eq!(a, b, "pattern {p:?} on {h:?} (ci {case_insensitive})");
                }
            }
        }
    }
}
