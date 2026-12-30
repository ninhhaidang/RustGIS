//! Expressions: SQL `WHERE` clauses for Select By Attributes and definition queries, and values
//! computed per feature for Calculate Field.
//!
//! Grammar, loosest first:
//! `or := and (OR and)*; and := not (AND not)*; not := NOT not | cmp;`
//! `cmp := concat [op concat | IS [NOT] NULL | [NOT] LIKE|ILIKE concat | [NOT] IN (expr, …) |`
//! `[NOT] BETWEEN concat AND concat]; op := = | == | <> | != | < | <= | > | >=;`
//! `concat := sum (|| sum)*; sum := product ((+|-) product)*; product := unary ((*|/|%) unary)*;`
//! `unary := (-|+) unary | power; power := primary [^ unary];`
//! `primary := number | 'text' | TRUE | FALSE | NULL | field | @variable | $variable |`
//! `function(expr, …) | CASE … END | '(' or ')'`.
//!
//! Fields are bare names, `"quoted"` or `!quoted!`; text uses single quotes (`''` is a quote).
//! Text matching (`=`, `LIKE`, `IN`) is case-insensitive; two values that read as numbers compare
//! as numbers. A date or date-time compares with another, or with text that reads as one
//! (`issued >= '2026-01-01'`, a date-time at midnight); text that isn't a full date compares as
//! text. Logic is SQL's three-valued: a comparison with a null is unknown. One exception,
//! kept from the WHERE language this replaced so saved clauses keep their rows: a NULL in an `IN`
//! list matches nothing, so `2 NOT IN (1, NULL)` is true where SQL makes it unknown. A `LIKE`
//! too costly to match ([`MAX_LIKE_STEPS`]) is unknown, as is any that would take an expression's
//! `LIKE`s past what they may take for one row together ([`MAX_ROW_LIKE_STEPS`]). Arithmetic on a
//! null, a division by zero or an overflow gives null ([`value_or_fault`] says which error it
//! was); `+` joins text that isn't a number.
//!
//! The vocabulary lives in catalogs the parser reads, with a signature and description for
//! each entry: [`functions`], [`VARS`] and [`Kw`]. Whatever helps write expressions reads them too,
//! and [`complete_at`] asks the parser itself what may come next at a point of the text.

use crate::value::Clock;
use crate::{Dataset, Measure, Value};
use std::borrow::Cow;
use std::cell::{Cell, OnceCell, RefCell};
use std::ops::Range;

mod complete;
#[cfg(test)]
mod legacy;

pub use complete::{
    Call, Completion, FieldValue, FieldValues, Follows, Place, VALUE_CHARS, VALUES_READ, brackets, complete_at, field_values, follows,
    literal,
};

#[derive(Clone, Debug, PartialEq)]
pub enum Expr {
    And(Vec<Expr>),
    Or(Vec<Expr>),
    Not(Box<Expr>),
    /// `field op literal`, the common clause, without evaluating either side as an expression.
    Cmp {
        field: usize,
        op: Op,
        lit: Value,
    },
    Like {
        field: usize,
        pattern: LikePattern,
        negate: bool,
    },
    IsNull {
        field: usize,
        negate: bool,
    },
    In {
        field: usize,
        values: Vec<Value>,
        negate: bool,
    },
    Lit(Value),
    Field(usize),
    Var(Var),
    Compare(Op, Box<Expr>, Box<Expr>),
    LikeExpr {
        e: Box<Expr>,
        pattern: Box<Expr>,
        negate: bool,
    },
    IsNullExpr {
        e: Box<Expr>,
        negate: bool,
    },
    InExpr {
        e: Box<Expr>,
        list: Vec<Expr>,
        negate: bool,
    },
    Between {
        e: Box<Expr>,
        lo: Box<Expr>,
        hi: Box<Expr>,
        negate: bool,
    },
    /// `first op term op term …`, folded from the left.
    Chain(Box<Expr>, Vec<(Arith, Expr)>),
    Concat(Vec<Expr>),
    /// `CASE [subject] WHEN … THEN … [ELSE …] END`.
    Case {
        subject: Option<Box<Expr>>,
        arms: Vec<(Expr, Expr)>,
        otherwise: Option<Box<Expr>>,
    },
    Call(Func, Vec<Expr>),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Op {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

/// Pre-folded `LIKE` pattern kept on [`Expr::Like`] so row evaluation avoids re-allocating
/// and re-folding the constant pattern on every row.
#[derive(Clone, Debug, PartialEq)]
pub struct LikePattern {
    kind: CompiledLike,
}

#[derive(Clone, Debug, PartialEq)]
enum CompiledLike {
    /// Pure ASCII pattern, already lowercased to ASCII bytes.
    Ascii(Vec<u8>),
    /// Pattern containing non-ASCII characters, already folded to `char`s ([`crate::value::fold_case`]).
    Unicode(Vec<char>),
}

impl LikePattern {
    fn compile(pat: &str) -> Self {
        let kind = if pat.is_ascii() {
            CompiledLike::Ascii(pat.bytes().map(|b| b.to_ascii_lowercase()).collect())
        } else {
            CompiledLike::Unicode(pat.chars().flat_map(crate::value::fold_case).collect())
        };
        Self { kind }
    }

    /// The pattern lowered, when it is ASCII: what a server compares a lowered text with.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn ascii_lowered(&self) -> Option<&[u8]> {
        match &self.kind {
            CompiledLike::Ascii(p) => Some(p),
            CompiledLike::Unicode(_) => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Arith {
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    Pow,
}

/// What a variable reads from the caller's [`Env`] or the row.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Var {
    /// `@map_scale`, `$scale`: the scale denominator of the map being drawn (null elsewhere).
    MapScale,
    /// The index feature's id on a map series page.
    PageFeatureId,
    /// The displayed map series page name.
    PageName,
    /// The one-based map series page number.
    PageNumber,
    /// `@row_number`: the row's position, from 1.
    RowNumber,
    /// `$id`: the feature's id.
    Id,
    /// `$area`, `$perimeter`, `$length`, `area(unit)`, `perimeter(unit)`, `line_length(unit)`:
    /// the feature's geometry measured on the WGS 84 ellipsoid, divided by the unit's size.
    Measure(Measure, f64),
}

/// Why an expression's value is null although nothing it read was: the errors that give null
/// rather than stop the expression ([`value_or_fault`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Fault {
    /// `x / 0`, `x % 0`, `0 ^ -1`.
    DivisionByZero,
    /// `sqrt` of a number below zero.
    NegativeRoot,
    /// `ln` or `log10` of zero or a number below zero.
    Logarithm,
    /// A result past the largest number a value holds (`exp(1000)`, `10 ^ 400`).
    Overflow,
    /// A result that isn't a number (`(-8) ^ 0.5`), or a stored one that isn't (NaN, infinity).
    NotANumber,
    /// Text that isn't a number where one is needed: `-`, `*`, `/`, `%` or `^`, or a number
    /// argument (`sqrt(name)`, `to_real('abc')`).
    Text,
    /// A date where a number is needed: arithmetic, or a number argument.
    Date,
    /// `clamp(low, x, high)` with `low` above `high`.
    ClampBounds,
    /// `$area`, `$perimeter` or `$length` of a feature with a place its system can't give in
    /// longitude/latitude, where it is measured.
    Unmeasurable,
}

impl Fault {
    /// What happened, to follow "because of" in a notice.
    pub fn describe(self) -> &'static str {
        match self {
            Fault::DivisionByZero => "a division by zero",
            Fault::NegativeRoot => "the square root of a negative number",
            Fault::Logarithm => "the logarithm of zero or a negative number",
            Fault::Overflow => "a result too large to represent",
            Fault::NotANumber => "a value that isn't a finite number",
            Fault::Text => "text that isn't a number",
            Fault::Date => "a date used as a number",
            Fault::ClampBounds => "a clamp whose low bound is above its high bound",
            Fault::Unmeasurable => "a feature with a place that can't be given in longitude/latitude",
        }
    }

    /// The fault of using `v` as a number, when it isn't missing and doesn't read as one. Empty
    /// or `<null>` text is missing, as a write reads it ([`Value::asks_null`]), not an error.
    pub fn of_non_number(v: &Value) -> Option<Fault> {
        match v {
            _ if v.asks_null() => None,
            _ if v.as_f64().is_some() => None,
            Value::Text(_) => Some(Fault::Text),
            Value::Date(_) | Value::DateTime(_) => Some(Fault::Date),
            _ => Some(Fault::NotANumber),
        }
    }
}

/// Values an expression reads from where it runs.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Env {
    pub map_scale: Option<f64>,
    /// Shared by all expressions and source reads for a layout page.
    pub page: Option<std::sync::Arc<SeriesPage>>,
    /// Preceding rows before this chunk's first row, so `@row_number` keeps its position in the layer.
    pub row_offset: usize,
}

/// The index feature and displayed name and number of a map series page.
#[derive(Debug, PartialEq)]
pub struct SeriesPage {
    pub feature_id: u64,
    pub name: String,
    /// One-based, as shown in the layout.
    pub number: usize,
}

impl Env {
    /// Use the same page at the drawing scale of the frame, band or labels.
    pub fn at_scale(&self, map_scale: Option<f64>) -> Self {
        Self { map_scale: map_scale.filter(|s| s.is_finite() && *s > 0.0), page: self.page.clone(), row_offset: self.row_offset }
    }

    /// Use the same environment for a chunk whose first row has `row_offset` preceding rows.
    pub fn at_row_offset(&self, row_offset: usize) -> Self {
        Self { map_scale: self.map_scale, page: self.page.clone(), row_offset }
    }
}

/// Declares an enum and its `ALL`, every variant in the order declared, from one list, so a
/// new variant can't be left out of `ALL`.
macro_rules! listed_enum {
    ($(#[$meta:meta])* pub enum $name:ident { $($(#[$vmeta:meta])* $variant:ident,)* }) => {
        $(#[$meta])*
        pub enum $name {
            $($(#[$vmeta])* $variant,)*
        }

        impl $name {
            /// Every variant, in the order declared.
            pub const ALL: &'static [$name] = &[$($name::$variant,)*];
        }
    };
}

listed_enum! {
/// A function of the language. Its catalog entry is [`Func::spec`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Func {
    If,
    Coalesce,
    NullIf,
    Abs,
    Round,
    Floor,
    Ceil,
    Sqrt,
    Exp,
    Ln,
    Log10,
    Pi,
    Min,
    Max,
    Clamp,
    ScaleLinear,
    ScaleExp,
    ToString,
    ToInt,
    ToReal,
    Length,
    Upper,
    Lower,
    Trim,
    Substr,
    Left,
    Right,
    Replace,
    Concat,
    ColorRgb,
    ColorRgba,
    /// Parsed into [`Var::Measure`], like the two below.
    Area,
    Perimeter,
    LineLength,
}
}

/// Whether `t` is a whole date in a form other than ISO 8601: digits only, five or more
/// (`20260101`), or year, month and day as three numbers in either order joined by one `-`, `/`
/// or `.` (`2026/03/05`, `2026-1-1`, `05.03.2026`), alone or before a time (`2026/03/05 14:30`),
/// that doesn't read as an ISO date. Other text (`2026-03-05 revision 2`) isn't a date.
fn other_date_form(t: &str) -> bool {
    if t.len() >= 5 && t.bytes().all(|b| b.is_ascii_digit()) {
        return true;
    }
    if crate::DateTime::parse(t).is_some() {
        return false;
    }
    // The date: up to a space or `T` that starts a time.
    let (date, time) = match t.find([' ', 'T', 't']) {
        Some(i) => (t.get(..i).unwrap_or(t), t.get(i + 1..)),
        None => (t, None),
    };
    // A time is a clock and an optional zone, and nothing else: `14:30`, `14:30:00.5 +02:00`, `14:30Z`.
    let clock = |time: &str| {
        time.starts_with(|c: char| c.is_ascii_digit())
            && time.contains(':')
            && time.chars().all(|c| c.is_ascii_digit() || matches!(c, ':' | '.' | '+' | '-' | ' ' | 'Z' | 'z'))
    };
    if time.is_some_and(|time| !clock(time)) {
        return false;
    }
    let Some(sep) = date.chars().find(|c| !c.is_ascii_digit()) else { return false };
    if !['-', '/', '.'].contains(&sep) {
        return false;
    }
    let parts: Vec<&str> = date.split(sep).collect();
    let digits = |p: &&str| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit());
    let lens: Vec<usize> = parts.iter().map(|p| p.len()).collect();
    parts.iter().all(digits) && matches!(lens.as_slice(), [4, 1..=2, 1..=2] | [1..=2, 1..=2, 4])
}

/// Whether `f` works on numbers, so it gives null for a date.
fn number_func(f: Func) -> bool {
    match f {
        Func::Abs
        | Func::Round
        | Func::Floor
        | Func::Ceil
        | Func::Sqrt
        | Func::Exp
        | Func::Ln
        | Func::Log10
        | Func::Min
        | Func::Max
        | Func::Clamp
        | Func::ScaleLinear
        | Func::ScaleExp
        | Func::ToInt
        | Func::ToReal
        | Func::ColorRgb
        | Func::ColorRgba => true,
        // Keep this exhaustive: a new function must decide whether dates are valid arguments.
        // text_or_date separately excludes numeric-result functions that do not take numbers.
        Func::If
        | Func::Coalesce
        | Func::NullIf
        | Func::Pi
        | Func::ToString
        | Func::Length
        | Func::Upper
        | Func::Lower
        | Func::Trim
        | Func::Substr
        | Func::Left
        | Func::Right
        | Func::Replace
        | Func::Concat
        | Func::Area
        | Func::Perimeter
        | Func::LineLength => false,
    }
}

/// A function's catalog entry: how it is called and what it gives. The parser reads it (a call
/// resolves by `name` and its arguments are counted against `min` and `max`), and so does
/// whatever helps write expressions, so the two can't disagree.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FuncSpec {
    pub func: Func,
    /// The name it is called by (any letter case).
    pub name: &'static str,
    /// Fewest and most arguments.
    pub min: usize,
    pub max: usize,
    /// How it is written, optional arguments in brackets: `round(x[, places])`.
    pub signature: &'static str,
    /// What it gives, in English (the interface translates it).
    pub description: &'static str,
    /// A call that parses and evaluates on a layer it fits.
    pub example: &'static str,
}

impl Func {
    /// Its catalog entry. One arm per function, so a new [`Func`] doesn't compile without its
    /// name, signature, description and example.
    pub const fn spec(self) -> FuncSpec {
        let (name, min, max, signature, description, example) = match self {
            Func::If => {
                ("if", 2, 3, "if(condition, a[, b])", "a when the condition is true, otherwise b (or null)", "if(1 > 0, 'yes', 'no')")
            }
            Func::Coalesce => ("coalesce", 1, MAX_ARGS, "coalesce(a, b, …)", "The first value that isn't null", "coalesce(NULL, 'none')"),
            Func::NullIf => ("nullif", 2, 2, "nullif(a, b)", "Null when a equals b, otherwise a", "nullif(5, 0)"),
            Func::Abs => ("abs", 1, 1, "abs(x)", "Absolute value", "abs(-3)"),
            Func::Round => (
                "round",
                1,
                2,
                "round(x[, places])",
                "Rounded half away from zero to places decimals (0 by default; negative rounds to tens, hundreds…)",
                "round(3.14159, 2)",
            ),
            Func::Floor => ("floor", 1, 1, "floor(x)", "Rounded down", "floor(2.7)"),
            Func::Ceil => ("ceil", 1, 1, "ceil(x)", "Rounded up", "ceil(2.1)"),
            Func::Sqrt => ("sqrt", 1, 1, "sqrt(x)", "Square root; null for a negative number", "sqrt(16)"),
            Func::Exp => ("exp", 1, 1, "exp(x)", "e to the power x; null when too large to represent", "exp(1)"),
            Func::Ln => ("ln", 1, 1, "ln(x)", "Natural logarithm; null for zero or a negative number", "ln(10)"),
            Func::Log10 => ("log10", 1, 1, "log10(x)", "Base-10 logarithm; null for zero or a negative number", "log10(1000)"),
            Func::Pi => ("pi", 0, 0, "pi()", "π", "pi()"),
            Func::Min => {
                ("min", 1, MAX_ARGS, "min(a, b, …)", "The smallest number; values that aren't numbers are skipped", "min(3, 1, 2)")
            }
            Func::Max => ("max", 1, MAX_ARGS, "max(a, b, …)", "The largest number; values that aren't numbers are skipped", "max(3, 1, 2)"),
            Func::Clamp => {
                ("clamp", 3, 3, "clamp(low, x, high)", "x kept within low…high; null when low is above high", "clamp(0, 15, 10)")
            }
            Func::ScaleLinear => (
                "scale_linear",
                5,
                5,
                "scale_linear(x, d0, d1, r0, r1)",
                "x mapped from the domain d0…d1 to the range r0…r1, clamped to the domain",
                "scale_linear(50, 0, 100, 2, 12)",
            ),
            Func::ScaleExp => (
                "scale_exp",
                6,
                6,
                "scale_exp(x, d0, d1, r0, r1, exponent)",
                "As scale_linear, along a curve: 0.5 grows fast then slowly, 2 slowly then fast; null with a negative exponent at the domain's start",
                "scale_exp(50, 0, 100, 2, 12, 0.5)",
            ),
            Func::ToString => ("to_string", 1, 1, "to_string(x)", "x as text", "to_string(42)"),
            Func::ToInt => {
                ("to_int", 1, 1, "to_int(x)", "x as a whole number (cut toward zero); null if it isn't a number", "to_int('12.7')")
            }
            Func::ToReal => ("to_real", 1, 1, "to_real(x)", "x as a decimal number; null if it isn't a number", "to_real('3.5')"),
            Func::Length => {
                ("length", 1, 1, "length(s)", "Number of characters in a text; for a line's length, line_length", "length('Paris')")
            }
            Func::Upper => ("upper", 1, 1, "upper(s)", "Upper case", "upper('paris')"),
            Func::Lower => ("lower", 1, 1, "lower(s)", "Lower case", "lower('PARIS')"),
            Func::Trim => ("trim", 1, 1, "trim(s)", "Without surrounding spaces", "trim('  Paris  ')"),
            Func::Substr => (
                "substr",
                2,
                3,
                "substr(s, start[, length])",
                "Part of s from character start (1 is the first; negative counts from the end); a negative length leaves that many characters off the end",
                "substr('Paris', 2, 3)",
            ),
            Func::Left => ("left", 2, 2, "left(s, n)", "The first n characters", "left('Paris', 2)"),
            Func::Right => ("right", 2, 2, "right(s, n)", "The last n characters", "right('Paris', 2)"),
            Func::Replace => ("replace", 3, 3, "replace(s, find, with)", "Every find in s replaced by with", "replace('a-b-c', '-', ' ')"),
            Func::Concat => {
                ("concat", 1, MAX_ARGS, "concat(a, b, …)", "The values joined as text, nulls skipped", "concat('a', NULL, 'b')")
            }
            Func::ColorRgb => {
                ("color_rgb", 3, 3, "color_rgb(r, g, b)", "A colour as the text 'r,g,b', each channel 0–255", "color_rgb(255, 128, 0)")
            }
            Func::ColorRgba => (
                "color_rgba",
                4,
                4,
                "color_rgba(r, g, b, a)",
                "A colour as the text 'r,g,b,a', each channel 0–255",
                "color_rgba(255, 128, 0, 128)",
            ),
            Func::Area => ("area", 0, 1, "area([unit])", "A polygon's area, in square metres or the unit given", "area('ha')"),
            Func::Perimeter => {
                ("perimeter", 0, 1, "perimeter([unit])", "The length of a polygon's rings, in metres or the unit given", "perimeter('km')")
            }
            Func::LineLength => {
                ("line_length", 0, 1, "line_length([unit])", "A line's length, in metres or the unit given", "line_length('km')")
            }
        };
        FuncSpec { func: self, name, min, max, signature, description, example }
    }
}

/// Every function of the language, with its catalog entry.
pub fn functions() -> impl Iterator<Item = FuncSpec> {
    Func::ALL.iter().map(|f| f.spec())
}

/// A variable's catalog entry. The parser resolves `@…` and `$…` through [`VARS`], so a variable
/// can be written only once it is listed there.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VarSpec {
    /// The names it is written by (any letter case), the usual one first.
    pub names: &'static [&'static str],
    pub var: Var,
    /// What it reads, in English (the interface translates it).
    pub description: &'static str,
}

/// Every variable of the language.
pub const VARS: &[VarSpec] = &[
    VarSpec {
        names: &["@map_scale", "$scale"],
        var: Var::MapScale,
        description: "The scale denominator of the map being drawn; null in queries and Calculate Field",
    },
    VarSpec {
        names: &["@page_feature_id"],
        var: Var::PageFeatureId,
        description: "The map series index feature's id (integer), null outside a series page",
    },
    VarSpec { names: &["@page_name"], var: Var::PageName, description: "The map series page's name (text), null outside a series page" },
    VarSpec {
        names: &["@page_number"],
        var: Var::PageNumber,
        description: "The map series page's number (integer, from 1), null outside a series page",
    },
    VarSpec { names: &["@row_number"], var: Var::RowNumber, description: "The feature's position in the layer, from 1" },
    VarSpec { names: &["$id"], var: Var::Id, description: "The feature's id" },
    VarSpec { names: &["$area"], var: Var::Measure(Measure::Area, 1.0), description: "A polygon's area in square metres (holes subtract)" },
    VarSpec {
        names: &["$perimeter"],
        var: Var::Measure(Measure::Perimeter, 1.0),
        description: "The length of a polygon's rings in metres",
    },
    VarSpec { names: &["$length"], var: Var::Measure(Measure::Length, 1.0), description: "A line's length in metres" },
];

listed_enum! {
/// A keyword of the language. The parser matches keywords only through [`Kw::word`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kw {
    And,
    Or,
    Not,
    Is,
    Null,
    Like,
    Ilike,
    In,
    Between,
    True,
    False,
    Case,
    When,
    Then,
    Else,
    End,
}
}

impl Kw {
    /// How it is written (any letter case is read).
    pub const fn word(self) -> &'static str {
        match self {
            Kw::And => "AND",
            Kw::Or => "OR",
            Kw::Not => "NOT",
            Kw::Is => "IS",
            Kw::Null => "NULL",
            Kw::Like => "LIKE",
            Kw::Ilike => "ILIKE",
            Kw::In => "IN",
            Kw::Between => "BETWEEN",
            Kw::True => "TRUE",
            Kw::False => "FALSE",
            Kw::Case => "CASE",
            Kw::When => "WHEN",
            Kw::Then => "THEN",
            Kw::Else => "ELSE",
            Kw::End => "END",
        }
    }

    /// What it does, in English (the interface translates it).
    pub const fn description(self) -> &'static str {
        match self {
            Kw::And => "True when both sides are true",
            Kw::Or => "True when either side is true",
            Kw::Not => "The opposite of a condition; also NOT LIKE, NOT IN, NOT BETWEEN",
            Kw::Is => "IS NULL, IS NOT NULL: whether the value is missing",
            Kw::Null => "The missing value",
            Kw::Like => "Text pattern, ignoring letter case: % matches any run of characters, _ one character",
            Kw::Ilike => "The same as LIKE",
            Kw::In => "Equal to one of the values in brackets",
            Kw::Between => "BETWEEN a AND b: at least a and at most b",
            Kw::True => "The boolean true",
            Kw::False => "The boolean false",
            Kw::Case => "Starts a choice: CASE WHEN … THEN … ELSE … END",
            Kw::When => "In CASE, a condition, or a value to match",
            Kw::Then => "In CASE, the value given for the WHEN before it",
            Kw::Else => "In CASE, the value given when no WHEN matches",
            Kw::End => "Ends a CASE",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Tok {
    Ident(String),
    /// A double-quoted (or `!`-quoted) field name: never a keyword or literal.
    QuotedIdent(String),
    Str(String),
    Num(f64),
    /// A whole-number literal (digits only) that an `i64` holds: exact, never via a float.
    Int(i64),
    /// A comparison operator.
    Op(String),
    Arith(Arith),
    Concat,
    /// `@name` or `$name`, with its sigil.
    Var(String),
    LParen,
    RParen,
    Comma,
}

/// Longest clause accepted (characters).
pub const MAX_LEN: usize = 10_000;
/// Deepest nesting accepted.
const MAX_DEPTH: usize = 64;
/// Most terms in one chain (AND, OR, `+`, `||`, CASE arms).
const MAX_TERMS: usize = 256;
/// Most arguments of one function.
const MAX_ARGS: usize = 32;
/// Longest text an expression makes (bytes); longer results are cut.
pub const MAX_TEXT: usize = 64 * 1024;

/// Whether a source query can depend on the series page. Quoted text and field names
/// cannot make the source window depend on a page.
pub fn reads_series_page(text: &str) -> bool {
    text.contains('@')
        && lex(text).is_ok_and(|tokens| {
            tokens.iter().any(|t| {
                let Tok::Var(name) = t else { return false };
                VARS.iter().any(|s| {
                    matches!(s.var, Var::PageFeatureId | Var::PageName | Var::PageNumber)
                        && s.names.iter().any(|n| n.eq_ignore_ascii_case(name))
                })
            })
        })
}

/// Whether the text reads a value only drawing gives (`@map_scale`/`$scale`, `@row_number`, the
/// series page's), outside quotes: worked out with no map, it gives null where a drawing gives a
/// value.
pub fn reads_drawing_context(text: &str) -> bool {
    lex(text).is_ok_and(|tokens| {
        tokens.iter().any(|t| {
            let Tok::Var(name) = t else { return false };
            VARS.iter().any(|s| {
                matches!(s.var, Var::MapScale | Var::RowNumber | Var::PageFeatureId | Var::PageName | Var::PageNumber)
                    && s.names.iter().any(|n| n.eq_ignore_ascii_case(name))
            })
        })
    })
}

/// Whether the text refers to a row number outside quotes.
pub fn reads_row_number(text: &str) -> bool {
    text.contains('@')
        && lex(text).is_ok_and(|tokens| {
            tokens.iter().any(|t| {
                let Tok::Var(name) = t else { return false };
                VARS.iter().any(|s| matches!(s.var, Var::RowNumber) && s.names.iter().any(|n| n.eq_ignore_ascii_case(name)))
            })
        })
}

fn lex(s: &str) -> Result<Vec<Tok>, String> {
    lex_spans(s, false).map(|l| l.toks)
}

/// A quote left open at the end of what was read, by [`lex_spans`] when it tolerates one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Open {
    /// `'text`.
    Text,
    /// `"field` or `!field`, with its quote.
    Field(char),
}

/// Tokens with where each is in the text (in characters), and a quote left open at the end.
struct Lexed {
    toks: Vec<Tok>,
    spans: Vec<Range<usize>>,
    /// The quote's kind and where it starts.
    open: Option<(Open, usize)>,
}

/// Reads `s` into tokens. `tolerant` reads text being typed: a quote left open at the end, or an
/// `@` or `$` that is the last character, ends it instead of being an error. Anything else that
/// can't be read is an error either way.
fn lex_spans(s: &str, tolerant: bool) -> Result<Lexed, String> {
    lex_first(s, tolerant, usize::MAX)
}

/// As [`lex_spans`], reading no more than the first `most` tokens: what comes after them, which
/// may not read (`'a'#`), isn't looked at.
fn lex_first(s: &str, tolerant: bool, most: usize) -> Result<Lexed, String> {
    lex_first_detailed(s, tolerant, most).map_err(ParseFailure::plain)
}

enum ParseFailure {
    Syntax {
        detail: String,
        summary: &'static str,
    },
    /// A field the layer doesn't have.
    NoField(String),
    Other(String),
}

impl ParseFailure {
    fn plain(self) -> String {
        match self {
            Self::Syntax { detail, .. } | Self::NoField(detail) | Self::Other(detail) => detail,
        }
    }

    fn diagnostic(self) -> String {
        match self {
            Self::Syntax { detail, summary } => crate::error::ErrorCode::InvalidExpression.message(format!("{summary}\n\n{detail}")),
            Self::NoField(detail) => crate::error::ErrorCode::FieldNotFound.message(detail),
            Self::Other(detail) => detail,
        }
    }
}

impl From<String> for ParseFailure {
    fn from(detail: String) -> Self {
        Self::Other(detail)
    }
}

fn lex_first_detailed(s: &str, tolerant: bool, most: usize) -> Result<Lexed, ParseFailure> {
    if s.chars().count() > MAX_LEN {
        return Err(ParseFailure::Other("the expression is too long".into()));
    }
    let cs: Vec<char> = s.chars().collect();
    let mut i = 0;
    let mut out = Vec::new();
    let mut spans = Vec::new();
    let mut open = None;
    let word = |i: &mut usize| -> String {
        let st = *i;
        while cs.get(*i).is_some_and(|c| c.is_alphanumeric() || *c == '_') {
            *i += 1;
        }
        cs.get(st..*i).map(|s| s.iter().collect()).unwrap_or_default()
    };
    while let Some(&c) = cs.get(i)
        && out.len() < most
    {
        let start = i;
        let before = out.len();
        match c {
            c if c.is_whitespace() => i += 1,
            '(' => {
                out.push(Tok::LParen);
                i += 1
            }
            ')' => {
                out.push(Tok::RParen);
                i += 1
            }
            ',' => {
                out.push(Tok::Comma);
                i += 1
            }
            '\'' | '"' => {
                let q = c;
                let mut v = String::new();
                i += 1;
                loop {
                    match cs.get(i) {
                        None if tolerant => {
                            open = Some((if q == '"' { Open::Field(q) } else { Open::Text }, start));
                            break;
                        }
                        None => {
                            return Err(ParseFailure::Syntax {
                                detail: "unterminated quote".into(),
                                summary: "The expression is missing a closing quote.",
                            });
                        }
                        Some(&ch) if ch == q => {
                            if cs.get(i + 1) == Some(&q) {
                                v.push(q);
                                i += 2;
                            } else {
                                i += 1;
                                break;
                            }
                        }
                        Some(&ch) => {
                            v.push(ch);
                            i += 1
                        }
                    }
                }
                if open.is_some() {
                    break;
                }
                out.push(if q == '"' { Tok::QuotedIdent(v) } else { Tok::Str(v) });
            }
            '!' if cs.get(i + 1) != Some(&'=') => {
                let st = i + 1;
                let Some(end) = cs.get(st..).and_then(|r| r.iter().position(|c| *c == '!')) else {
                    if tolerant {
                        open = Some((Open::Field('!'), start));
                        break;
                    }
                    return Err(ParseFailure::Syntax {
                        detail: "unexpected '!'".into(),
                        summary: "The expression contains an unexpected character.",
                    });
                };
                out.push(Tok::QuotedIdent(cs.get(st..st + end).map(|s| s.iter().collect()).unwrap_or_default()));
                i = st + end + 1;
            }
            '=' | '<' | '>' | '!' => {
                let mut op = c.to_string();
                if let Some(&n) = cs.get(i + 1)
                    && (n == '=' || (c == '<' && n == '>'))
                {
                    op.push(n);
                    i += 1;
                }
                i += 1;
                out.push(Tok::Op(op));
            }
            '|' if cs.get(i + 1) == Some(&'|') => {
                out.push(Tok::Concat);
                i += 2;
            }
            '+' | '-' | '*' | '/' | '%' | '^' => {
                out.push(Tok::Arith(match c {
                    '+' => Arith::Add,
                    '-' => Arith::Sub,
                    '*' => Arith::Mul,
                    '/' => Arith::Div,
                    '%' => Arith::Mod,
                    _ => Arith::Pow,
                }));
                i += 1;
            }
            c if c.is_ascii_digit() || c == '.' => {
                let st = i;
                while cs.get(i).is_some_and(|c| c.is_ascii_digit() || *c == '.') {
                    i += 1;
                }
                // An exponent: `e`, an optional sign, digits.
                if cs.get(i).is_some_and(|c| *c == 'e' || *c == 'E') {
                    let sign = usize::from(cs.get(i + 1).is_some_and(|c| *c == '+' || *c == '-'));
                    if cs.get(i + 1 + sign).is_some_and(|c| c.is_ascii_digit()) {
                        i += 1 + sign;
                        while cs.get(i).is_some_and(|c| c.is_ascii_digit()) {
                            i += 1;
                        }
                    }
                }
                let t: String = cs.get(st..i).map(|s| s.iter().collect()).unwrap_or_default();
                out.push(number_token(&t)?);
            }
            '@' | '$' => {
                i += 1;
                let name = word(&mut i);
                // A sigil alone is a variable's name being typed.
                if name.is_empty() && !(tolerant && i == cs.len()) {
                    return Err(ParseFailure::Syntax {
                        detail: format!("unexpected '{c}'"),
                        summary: "The expression contains an unexpected character.",
                    });
                }
                out.push(Tok::Var(format!("{c}{name}")));
            }
            c if c.is_alphanumeric() || c == '_' => out.push(Tok::Ident(word(&mut i))),
            other => {
                return Err(ParseFailure::Syntax {
                    detail: format!("unexpected '{other}'"),
                    summary: "The expression contains an unexpected character.",
                });
            }
        }
        if out.len() > before {
            spans.push(start..i);
        }
    }
    Ok(Lexed { toks: out, spans, open })
}

/// The token of a number literal, refusing one that can't be held exactly rather than rounding it.
/// A literal of digits only is an exact `i64`; past `i64::MAX`, a decimal that holds it exactly, or
/// refused. Any other literal is a decimal (`f64`), refused only when the decimal read would have
/// other whole-number digits than written (`9007199254740993.0`, `1.2345678901234567891e19`,
/// `2.99999999999999999`); its fraction digits round as any do. One that merely has no exact
/// binary form (`0.1`) or many fraction digits (`0.12345678901234567891`) is read as the nearest
/// decimal, as every number written in decimal is.
fn number_token(t: &str) -> Result<Tok, ParseFailure> {
    if t.bytes().all(|b| b.is_ascii_digit()) {
        if let Ok(i) = t.parse::<i64>() {
            return Ok(Tok::Int(i));
        }
        // Past `i64::MAX`, a whole number is a decimal when one holds it exactly (2^63 does), and
        // refused when it would be rounded.
        if Value::Text(t.to_string()).rounds_as_double() {
            return Err(format!("the whole number {t} has more digits than a number holds exactly, so it would be rounded").into());
        }
        return t.parse().map(Tok::Num).map_err(|_| ParseFailure::Other(format!("bad number '{t}'")));
    }
    let n: f64 = t.parse().map_err(|_| ParseFailure::Syntax {
        detail: format!("bad number '{t}'"),
        summary: "A number in the expression is not written correctly. Use digits with at most one decimal point.",
    })?;
    // Refused when the decimal read has other whole-number digits than written: a decimal can't
    // hold them, or the fraction rounds up into them (`2.99999999999999999` reads as 3). Its
    // fraction digits read as the nearest decimal, as any fraction does.
    if n.is_finite() && whole_digits_round(t) {
        return Err(
            format!("the number {t} has more whole-number digits than a decimal number holds exactly, so it would be rounded").into()
        );
    }
    Ok(Tok::Num(n))
}

/// Whether a decimal literal's whole-number digits, its exponent applied, would be changed: digits
/// written out (`9007199254740993.0`, `1.2345678901234567891e19`) must be read back as written,
/// a fraction rounding up into them (`1000000000000000.99`) included; zeros an
/// exponent adds past them (`1e307`) weren't written, so only the written digits need holding.
/// `false` for one that isn't written in digits.
pub(crate) fn whole_digits_round(t: &str) -> bool {
    // An ordinary number, with at most 15 digits in all and no exponent, a decimal holds exactly,
    // fraction included, so it can't round into the whole part.
    if !t.contains(['e', 'E']) && t.trim_start_matches(['0', '.']).bytes().filter(u8::is_ascii_digit).count() <= 15 {
        return false;
    }
    let (mantissa, exp) = match t.split_once(['e', 'E']) {
        Some((m, e)) => match e.parse::<i64>() {
            Ok(e) => (m, e),
            Err(_) => return false,
        },
        None => (t, 0),
    };
    let (int, frac) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    if !int.bytes().chain(frac.bytes()).all(|b| b.is_ascii_digit()) {
        return false;
    }
    // Where the point falls in the written digits, the exponent moving it.
    let Some(point) = i64::try_from(int.len()).ok().and_then(|n| n.checked_add(exp)).and_then(|p| usize::try_from(p).ok()) else {
        return false;
    };
    let digits = int.bytes().chain(frac.bytes()).take(point).skip_while(|&b| b == b'0');
    let added = point.saturating_sub(int.len().saturating_add(frac.len()));
    let Ok(value) = t.parse::<f64>() else { return true };
    if !value.is_finite() {
        return added == 0 || digits.count() != 0;
    }
    if added == 0 {
        // Compare the formatted whole part while it is written. A zero whole part
        // has no significant digits after trimming the input's leading zeros.
        let written = digits.clone().next().is_none().then_some(b'0').into_iter().chain(digits);
        !same_whole_digits(format_args!("{:.0}", value.abs().trunc()), written)
    } else {
        // Trailing written zeros count too. The extra zeros from the exponent
        // are implicit, so compare just the significand.
        let Some(precision) = digits.clone().count().checked_sub(1) else { return false };
        !same_whole_digits(format_args!("{:.*e}", precision, value.abs()), digits)
    }
}

/// Compares the display digits without allocating either the written or displayed number.
fn same_whole_digits(shown: std::fmt::Arguments<'_>, written: impl Iterator<Item = u8>) -> bool {
    struct Compare<I> {
        written: I,
        exponent: bool,
    }

    impl<I: Iterator<Item = u8>> std::fmt::Write for Compare<I> {
        fn write_str(&mut self, text: &str) -> std::fmt::Result {
            for byte in text.bytes() {
                if self.exponent || matches!(byte, b'e' | b'E') {
                    self.exponent = true;
                    break;
                }
                if byte != b'.' && self.written.next() != Some(byte) {
                    return Err(std::fmt::Error);
                }
            }
            Ok(())
        }
    }

    let mut compare = Compare { written, exponent: false };
    std::fmt::write(&mut compare, shown).is_ok() && compare.written.next().is_none()
}

/// A number literal: whole numbers are integers.
fn num(n: f64) -> Value {
    if n.fract() == 0.0 && n.abs() < 9e15 { Value::Int(n as i64) } else { Value::Float(n) }
}

struct Parser<'a> {
    toks: Vec<Tok>,
    pos: usize,
    ds: &'a Dataset,
    depth: usize,
    area_check: OnceCell<Result<Option<String>, String>>,
    validate_areas: bool,
    check_cancel: bool,
    /// Set by [`complete_at`]: what the parser looks for at the end of the tokens is noted
    /// there, and what is wrong in what was typed before (a field no layer has, a date against
    /// a number) doesn't stop it. `None` everywhere else, which changes nothing.
    probe: Option<RefCell<Probe>>,
    /// Set by [`missing_fields`]: the names read that the data has no field of, each then read as
    /// no value. `None` everywhere else.
    missing: Option<RefCell<Vec<String>>>,
    /// The calls being read, innermost last: the function (`None` for a name no function has),
    /// which argument, and the token of its `(`.
    calls: Vec<(Option<Func>, usize, usize)>,
}

/// What the parser looked for at the end of the tokens: what may come next there.
#[derive(Debug, Default)]
struct Probe {
    reached: bool,
    operand: bool,
    keywords: Vec<Kw>,
    symbols: Vec<&'static str>,
    /// The call the end is in, when it was first reached (as in `Parser::calls`).
    call: Option<(Option<Func>, usize, usize)>,
    /// The field a value at the end is compared with (`name = ▮`, `name IN (▮`).
    field: Option<usize>,
    /// Whether that value is a `LIKE` / `ILIKE` pattern (`name LIKE ▮`).
    pattern: bool,
    /// Whether the value at the end is compared, whatever the left side is (`upper(name) = ▮`).
    compared: bool,
    /// Where the last compared value starts (a token), with `field` and `pattern` for it: a
    /// bracket opened there compares the value just inside it too (`name = (▮`).
    compared_from: Option<(usize, Option<usize>, bool)>,
}

/// How a token is written, for the symbols [`Probe`] notes.
fn symbol(t: &Tok) -> Option<&'static str> {
    Some(match t {
        Tok::LParen => "(",
        Tok::RParen => ")",
        Tok::Comma => ",",
        Tok::Concat => "||",
        Tok::Arith(a) => arith_symbol(*a),
        _ => return None,
    })
}

fn arith_symbol(a: Arith) -> &'static str {
    match a {
        Arith::Add => "+",
        Arith::Sub => "-",
        Arith::Mul => "*",
        Arith::Div => "/",
        Arith::Mod => "%",
        Arith::Pow => "^",
    }
}

/// The comparison operators, as [`Probe`] offers them.
const COMPARISONS: [&str; 6] = ["=", "<>", "<", "<=", ">", ">="];

impl Parser<'_> {
    /// Notes in the probe, when there is one and `i` is the end of the tokens, what the parser
    /// looks for there.
    fn note(&self, i: usize, what: impl FnOnce(&mut Probe)) {
        if i == self.toks.len()
            && let Some(probe) = &self.probe
        {
            let mut p = probe.borrow_mut();
            if !p.reached {
                p.reached = true;
                p.call = self.calls.last().copied();
            }
            what(&mut p);
        }
    }
    /// Notes that a value at the end would be compared with `l`, and with which field when `l` is
    /// one.
    fn note_compared(&self, l: &Expr) {
        self.note_compared_as(l, false);
    }
    /// As [`note_compared`](Self::note_compared), the value a `LIKE` pattern when `pattern`.
    fn note_compared_as(&self, l: &Expr, pattern: bool) {
        let field = if let Expr::Field(f) = l { Some(*f) } else { None };
        self.note_compared_at(self.pos, field, pattern);
    }
    /// Notes that the value starting at token `i` is compared, with `field` when one.
    fn note_compared_at(&self, i: usize, field: Option<usize>, pattern: bool) {
        if let Some(probe) = &self.probe {
            probe.borrow_mut().compared_from = Some((i, field, pattern));
        }
        self.note(i, |p| {
            p.compared = true;
            p.field = field;
            p.pattern = pattern;
        });
    }
    /// Notes, for a bracket at token `open` where a compared value starts, that the value just
    /// inside it is compared as well (`name = (▮`, `pop > ((▮`).
    fn note_compared_within(&self, open: usize) {
        let from = self.probe.as_ref().and_then(|p| p.borrow().compared_from);
        if let Some((at, field, pattern)) = from
            && at == open
        {
            self.note_compared_at(open + 1, field, pattern);
        }
    }
    fn probing(&self) -> bool {
        self.probe.is_some()
    }
    fn peek_kw(&self, kw: Kw) -> bool {
        self.kw_at(self.pos, kw)
    }
    fn kw_at(&self, i: usize, kw: Kw) -> bool {
        self.note(i, |p| p.keywords.push(kw));
        matches!(self.toks.get(i), Some(Tok::Ident(s)) if s.eq_ignore_ascii_case(kw.word()))
    }
    fn eat_kw(&mut self, kw: Kw) -> bool {
        let y = self.peek_kw(kw);
        if y {
            self.pos += 1;
        }
        y
    }
    fn eat(&mut self, t: &Tok) -> bool {
        if let Some(s) = symbol(t) {
            self.note(self.pos, |p| p.symbols.push(s));
        }
        let y = self.toks.get(self.pos) == Some(t);
        if y {
            self.pos += 1;
        }
        y
    }
    fn next(&mut self) -> Option<Tok> {
        let t = self.toks.get(self.pos).cloned();
        self.pos += 1;
        t
    }
    fn deeper(&mut self) -> Result<(), ParseFailure> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err(ParseFailure::Other("the expression is nested too deeply".into()));
        }
        Ok(())
    }
    fn expect(&mut self, t: Tok, what: &str, summary: &'static str) -> Result<(), ParseFailure> {
        if self.eat(&t) {
            Ok(())
        } else {
            Err(ParseFailure::Syntax { detail: format!("expected {what}, found {}", show(self.toks.get(self.pos))), summary })
        }
    }
    fn or(&mut self) -> Result<Expr, ParseFailure> {
        self.deeper()?;
        let mut terms = vec![self.and()?];
        while self.eat_kw(Kw::Or) {
            if terms.len() >= MAX_TERMS {
                return Err(ParseFailure::Other("the expression has too many terms".into()));
            }
            terms.push(self.and()?);
        }
        self.depth -= 1;
        Ok(
            if terms.len() == 1
                && let Some(t) = terms.pop()
            {
                t
            } else {
                Expr::Or(terms)
            },
        )
    }
    fn and(&mut self) -> Result<Expr, ParseFailure> {
        let mut terms = vec![self.not()?];
        while self.eat_kw(Kw::And) {
            if terms.len() >= MAX_TERMS {
                return Err(ParseFailure::Other("the expression has too many terms".into()));
            }
            terms.push(self.not()?);
        }
        Ok(
            if terms.len() == 1
                && let Some(t) = terms.pop()
            {
                t
            } else {
                Expr::And(terms)
            },
        )
    }
    fn not(&mut self) -> Result<Expr, ParseFailure> {
        if self.eat_kw(Kw::Not) {
            self.deeper()?;
            let e = self.not()?;
            self.depth -= 1;
            return Ok(Expr::Not(Box::new(e)));
        }
        self.cmp()
    }
    fn cmp(&mut self) -> Result<Expr, ParseFailure> {
        let l = self.concat()?;
        if self.eat_kw(Kw::Is) {
            let negate = self.eat_kw(Kw::Not);
            if !self.eat_kw(Kw::Null) {
                return Err(ParseFailure::Syntax { detail: "expected NULL after IS".into(), summary: "Write NULL after IS or IS NOT." });
            }
            return Ok(match l {
                Expr::Field(field) => Expr::IsNull { field, negate },
                e => Expr::IsNullExpr { e: Box::new(e), negate },
            });
        }
        let negate = self.eat_kw(Kw::Not);
        if self.eat_kw(Kw::Like) || self.eat_kw(Kw::Ilike) {
            self.note_compared_as(&l, true);
            let p = self.concat()?;
            return Ok(match (l, p) {
                (Expr::Field(field), Expr::Lit(Value::Text(pattern))) => {
                    Expr::Like { field, pattern: LikePattern::compile(&pattern), negate }
                }
                (e, p) => Expr::LikeExpr { e: Box::new(e), pattern: Box::new(p), negate },
            });
        }
        if self.eat_kw(Kw::In) {
            self.expect(Tok::LParen, "'(' after IN", "Start the IN list with an opening parenthesis.")?;
            self.note_compared(&l);
            let mut list = vec![self.item()?];
            loop {
                self.note(self.pos, |p| p.symbols.extend([",", ")"]));
                match self.next() {
                    Some(Tok::Comma) => {
                        self.note_compared(&l);
                        list.push(self.item()?)
                    }
                    Some(Tok::RParen) => break,
                    other => {
                        return Err(ParseFailure::Syntax {
                            detail: format!("expected ',' or ')', found {}", show(other.as_ref())),
                            summary: "Separate values with a comma or close the parentheses.",
                        });
                    }
                }
            }
            for e in &list {
                self.date_against_number(&l, e)?;
            }
            return Ok(match l {
                Expr::Field(field) if list.iter().all(|e| matches!(e, Expr::Lit(_))) => {
                    let values = list.into_iter().filter_map(|e| if let Expr::Lit(v) = e { Some(v) } else { None }).collect();
                    Expr::In { field, values, negate }
                }
                e => Expr::InExpr { e: Box::new(e), list, negate },
            });
        }
        if self.eat_kw(Kw::Between) {
            self.note_compared(&l);
            let lo = self.concat()?;
            if !self.eat_kw(Kw::And) {
                return Err(ParseFailure::Syntax {
                    detail: "expected AND after BETWEEN …".into(),
                    summary: "Separate the BETWEEN bounds with AND.",
                });
            }
            self.note_compared(&l);
            let hi = self.concat()?;
            self.date_against_number(&l, &lo)?;
            self.date_against_number(&l, &hi)?;
            return Ok(Expr::Between { e: Box::new(l), lo: Box::new(lo), hi: Box::new(hi), negate });
        }
        if negate {
            return Err(ParseFailure::Syntax {
                detail: "expected LIKE, IN or BETWEEN after NOT".into(),
                summary: "Write LIKE, IN or BETWEEN after NOT.",
            });
        }
        self.note(self.pos, |p| p.symbols.extend(COMPARISONS));
        let op = match self.toks.get(self.pos) {
            Some(Tok::Op(o)) => match o.as_str() {
                "=" | "==" => Op::Eq,
                "<>" | "!=" => Op::Ne,
                "<" => Op::Lt,
                "<=" => Op::Le,
                ">" => Op::Gt,
                ">=" => Op::Ge,
                _ => return Err(format!("unknown operator '{o}'").into()),
            },
            _ => return Ok(l),
        };
        self.pos += 1;
        self.note_compared(&l);
        let r = self.concat()?;
        self.date_against_number(&l, &r)?;
        Ok(match (l, r) {
            (Expr::Field(field), Expr::Lit(lit)) => Expr::Cmp { field, op, lit },
            (l, r) => Expr::Compare(op, Box::new(l), Box::new(r)),
        })
    }
    /// An item of an IN list. A single value (`-2`, `'x'`, `NULL`, a field) is at the clause's
    /// own depth, as the items were once only literals; anything else nests, so
    /// `1 IN (1 IN (…))` meets the limit.
    fn item(&mut self) -> Result<Expr, ParseFailure> {
        let sign = usize::from(matches!(self.toks.get(self.pos), Some(Tok::Arith(Arith::Add | Arith::Sub))));
        let single = matches!(
            self.toks.get(self.pos + sign),
            Some(Tok::Num(_) | Tok::Int(_) | Tok::Str(_) | Tok::Ident(_) | Tok::QuotedIdent(_) | Tok::Var(_))
        ) && matches!(self.toks.get(self.pos + sign + 1), Some(Tok::Comma | Tok::RParen));
        if single {
            return self.unary();
        }
        self.or()
    }
    fn concat(&mut self) -> Result<Expr, ParseFailure> {
        let mut terms = vec![self.sum()?];
        while self.eat(&Tok::Concat) {
            if terms.len() >= MAX_TERMS {
                return Err(ParseFailure::Other("the expression has too many terms".into()));
            }
            terms.push(self.sum()?);
        }
        Ok(
            if terms.len() == 1
                && let Some(t) = terms.pop()
            {
                t
            } else {
                Expr::Concat(terms)
            },
        )
    }
    /// A chain of `ops` over `term`s, folded from the left.
    fn chain(&mut self, ops: &[Arith], term: fn(&mut Self) -> Result<Expr, ParseFailure>) -> Result<Expr, ParseFailure> {
        let first = term(self)?;
        let mut rest = Vec::new();
        let note = |p: &Self| p.note(p.pos, |probe| probe.symbols.extend(ops.iter().map(|a| arith_symbol(*a))));
        note(self);
        while let Some(Tok::Arith(a)) = self.toks.get(self.pos).cloned()
            && ops.contains(&a)
        {
            self.pos += 1;
            if rest.len() + 1 >= MAX_TERMS {
                return Err(ParseFailure::Other("the expression has too many terms".into()));
            }
            rest.push((a, term(self)?));
            note(self);
        }
        if rest.is_empty() { Ok(first) } else { self.arithmetic(first, rest) }
    }
    /// `first op term …`, unless a term can be a date: date arithmetic (`issued + 30`,
    /// `coalesce(issued) + 1`) is an error until the language has it, rather than a column of
    /// nulls.
    fn arithmetic(&self, first: Expr, rest: Vec<(Arith, Expr)>) -> Result<Expr, ParseFailure> {
        for e in std::iter::once(&first).chain(rest.iter().map(|(_, e)| e)) {
            if !self.probing()
                && let Some(f) = self.date_field(e)
            {
                return Err(format!("'{}' holds dates, and arithmetic on dates isn't supported yet", f.name).into());
            }
        }
        Ok(Expr::Chain(Box::new(first), rest))
    }
    /// An error when one side is a date and the other a number (`issued >= 20260101`,
    /// `issued > year`), which would compare the date's text with the number's digits and match
    /// the wrong rows.
    fn date_against_number(&self, a: &Expr, b: &Expr) -> Result<(), ParseFailure> {
        if self.probing() {
            return Ok(());
        }
        // Each way round: either side can be the date, whatever the other is.
        let date_against = |d: &Expr, other: &Expr| if self.text_or_date(other) { None } else { self.date_field(d) };
        let date = date_against(a, b).or_else(|| date_against(b, a));
        if let Some(f) = date {
            return Err(
                format!("'{}' holds dates, so it compares with a date in quotes ('2026-01-01') or text, not a number", f.name).into()
            );
        }
        // A whole date written another way ('20260101', '2026/03/05', '2026-1-1', '05/03/2026')
        // is text that no date reads as, so it would compare with the date's text and match the
        // wrong rows. A partial date ('2026', '2026-03') still compares as text, in order.
        let compact = |e: &Expr| match e {
            Expr::Lit(Value::Text(t)) if other_date_form(t.trim()) => Some(t.trim().to_string()),
            _ => None,
        };
        let date =
            compact(b).and_then(|t| Some((self.date_field(a)?, t))).or_else(|| compact(a).and_then(|t| Some((self.date_field(b)?, t))));
        match date {
            // Text with a time part is a date-time, whose form is another.
            Some((f, t)) if t.contains(':') => Err(format!(
                "'{}' holds dates: write the date-time as ISO 8601 ('2026-03-05T14:30:00+02:00', seconds to at most 6 decimals), not '{t}'",
                f.name
            )
            .into()),
            Some((f, t)) => Err(format!("'{}' holds dates: write the date as YYYY-MM-DD ('2026-01-01'), not '{t}'", f.name).into()),
            None => Ok(()),
        }
    }
    /// Whether `e` can only give text or a date, which a date compares with: a text or date literal
    /// or field, null, `||`, a function that gives text, or `if`, `coalesce`, `nullif` or `CASE`
    /// whose every branch is one of these. Anything else can give a number or yes/no, arithmetic
    /// included (`+` reads text that is a number as one: `'12' + 1` is 13).
    fn text_or_date(&self, e: &Expr) -> bool {
        match e {
            Expr::Lit(v) => !matches!(v, Value::Int(_) | Value::Float(_) | Value::Bool(_)),
            Expr::Field(i) => self.ds.fields.get(*i).is_some_and(|f| matches!(f.ty, crate::FieldType::Text) || f.ty.is_temporal()),
            Expr::Concat(_) | Expr::Var(Var::PageName) => true,
            Expr::Call(Func::If, args) => args.iter().skip(1).all(|a| self.text_or_date(a)),
            Expr::Call(Func::Coalesce, args) => args.iter().all(|a| self.text_or_date(a)),
            Expr::Call(Func::NullIf, args) => args.first().is_some_and(|a| self.text_or_date(a)),
            Expr::Case { arms, otherwise, .. } => {
                arms.iter().map(|(_, then)| then).chain(otherwise.as_deref()).all(|a| self.text_or_date(a))
            }
            Expr::Call(f, _) => !number_func(*f) && !matches!(f, Func::Length | Func::Pi | Func::Area | Func::Perimeter | Func::LineLength),
            _ => false,
        }
    }
    /// The date field `e` can give a value of ([`given_field`]).
    fn date_field(&self, e: &Expr) -> Option<&crate::Field> {
        let is_date = |i: usize| self.ds.fields.get(i).is_some_and(|f| f.ty.is_temporal());
        given_field(e, &is_date).and_then(|i| self.ds.fields.get(i))
    }
    fn sum(&mut self) -> Result<Expr, ParseFailure> {
        self.chain(&[Arith::Add, Arith::Sub], Self::product)
    }
    fn product(&mut self) -> Result<Expr, ParseFailure> {
        self.chain(&[Arith::Mul, Arith::Div, Arith::Mod], Self::unary)
    }
    fn unary(&mut self) -> Result<Expr, ParseFailure> {
        let sign = match self.toks.get(self.pos) {
            Some(Tok::Arith(Arith::Sub)) => -1,
            Some(Tok::Arith(Arith::Add)) => 1,
            _ => return self.power(),
        };
        self.pos += 1;
        // A sign before a number is part of the literal and nests nothing.
        let nests = !matches!(self.toks.get(self.pos), Some(Tok::Num(_) | Tok::Int(_)));
        if nests {
            self.deeper()?;
        }
        let e = self.unary()?;
        if nests {
            self.depth -= 1;
        }
        Ok(match (sign, e) {
            (1, e) => e,
            // A negative number stays a literal, so `pop > -5` keeps the fast comparison.
            (_, Expr::Lit(Value::Int(i))) => Expr::Lit(i.checked_neg().map(Value::Int).unwrap_or(Value::Float(-(i as f64)))),
            (_, Expr::Lit(Value::Float(f))) => Expr::Lit(Value::Float(-f)),
            (_, e) => self.arithmetic(Expr::Lit(Value::Int(0)), vec![(Arith::Sub, e)])?,
        })
    }
    fn power(&mut self) -> Result<Expr, ParseFailure> {
        let base = self.primary()?;
        if !self.eat(&Tok::Arith(Arith::Pow)) {
            return Ok(base);
        }
        self.deeper()?;
        let exp = self.unary()?;
        self.depth -= 1;
        self.arithmetic(base, vec![(Arith::Pow, exp)])
    }
    /// Whether the token at `i` starts the operator of a comparison.
    fn comparison_at(&self, i: usize) -> bool {
        matches!(self.toks.get(i), Some(Tok::Op(_)))
            || [Kw::Is, Kw::Like, Kw::Ilike, Kw::In, Kw::Not, Kw::Between].into_iter().any(|k| self.kw_at(i, k))
    }
    fn field(&self, name: &str) -> Result<Expr, ParseFailure> {
        match self.ds.field_index(name) {
            Some(i) => Ok(Expr::Field(i)),
            None if self.probing() => Ok(Expr::Lit(Value::Null)),
            None => match &self.missing {
                Some(missing) => {
                    missing.borrow_mut().push(name.into());
                    Ok(Expr::Lit(Value::Null))
                }
                None => Err(ParseFailure::NoField(format!("no field named '{name}'"))),
            },
        }
    }
    /// `m` in units of `size`, on a layer of the kind it measures.
    fn measure(&self, name: &str, m: Measure, size: f64) -> Result<Expr, ParseFailure> {
        let want = m.geometry_type();
        if self.probing() {
            return Ok(Expr::Var(Var::Measure(m, size)));
        }
        if self.ds.geometry_type != want {
            let hint = if m == Measure::Length { " (use perimeter on polygons)" } else { "" };
            return Err(format!("'{name}' measures {} layers{hint}", want.label().to_ascii_lowercase()).into());
        }
        if self.validate_areas && m == Measure::Area {
            let checked = self.area_check.get_or_init(|| {
                if self.check_cancel {
                    self.ds.ambiguous_area_message_checked().map_err(|e| e.to_string())
                } else {
                    Ok(self.ds.ambiguous_area_message(self.ds.features.rows().filter_map(|f| f.geometry())))
                }
            });
            match checked {
                Ok(Some(message)) => return Err(format!("{}: {message}", self.ds.name).into()),
                Err(e) => return Err(e.clone().into()),
                Ok(None) => {}
            }
        }
        Ok(Expr::Var(Var::Measure(m, size)))
    }
    /// A value: a literal, a field, a variable (a measure only on a layer it fits), a call, a
    /// `CASE` or a bracketed expression.
    fn primary(&mut self) -> Result<Expr, ParseFailure> {
        self.note(self.pos, |p| p.operand = true);
        match self.next() {
            Some(Tok::LParen) => {
                self.note_compared_within(self.pos.saturating_sub(1));
                let e = self.or()?;
                self.note(self.pos, |p| p.symbols.push(")"));
                let next = self.next();
                if next != Some(Tok::RParen) {
                    let summary = if next.is_none() {
                        "The expression is missing a closing parenthesis."
                    } else {
                        "A closing parenthesis ')' is needed before the unexpected value or symbol."
                    };
                    return Err(ParseFailure::Syntax { detail: "missing ')'".into(), summary });
                }
                Ok(e)
            }
            // A number too large to represent (`1e999`) would be infinity, which nothing reads.
            Some(Tok::Num(n)) if n.is_finite() => Ok(Expr::Lit(num(n))),
            Some(Tok::Num(_)) => Err(ParseFailure::Other("the number is too large".into())),
            Some(Tok::Int(i)) => Ok(Expr::Lit(Value::Int(i))),
            Some(Tok::Str(s)) => Ok(Expr::Lit(Value::Text(s))),
            Some(Tok::QuotedIdent(s)) => self.field(&s),
            Some(Tok::Var(v)) => match VARS.iter().find(|s| s.names.iter().any(|n| n.eq_ignore_ascii_case(&v))).map(|s| s.var) {
                Some(Var::Measure(m, size)) => self.measure(&v, m, size),
                Some(var) => Ok(Expr::Var(var)),
                None if self.probing() => Ok(Expr::Lit(Value::Null)),
                None => Err(format!("unknown variable '{v}'").into()),
            },
            Some(Tok::Ident(s)) => {
                if self.toks.get(self.pos) == Some(&Tok::LParen) {
                    return self.call(&s);
                }
                // A field named like a keyword is still read as the field before a comparison
                // (`null = 'x'`), as the WHERE language always has.
                let keyword = [Kw::True, Kw::False, Kw::Null, Kw::Case]
                    .into_iter()
                    .find(|k| k.word().eq_ignore_ascii_case(&s))
                    .filter(|_| !(self.ds.field_index(&s).is_some() && self.comparison_at(self.pos)));
                match keyword {
                    Some(Kw::True) => Ok(Expr::Lit(Value::Bool(true))),
                    Some(Kw::False) => Ok(Expr::Lit(Value::Bool(false))),
                    Some(Kw::Null) => Ok(Expr::Lit(Value::Null)),
                    Some(_) => self.case(),
                    None => self.field(&s),
                }
            }
            other => Err(ParseFailure::Syntax {
                detail: format!("expected a value, found {}", show(other.as_ref())),
                summary: if other.is_none() {
                    "A value is missing at the end of the expression."
                } else {
                    "The expression needs a value here."
                },
            }),
        }
    }
    /// A call of the function `name`, its arguments counted; a measure's call becomes the
    /// variable it reads, its unit (fixed text) checked here.
    fn call(&mut self, name: &str) -> Result<Expr, ParseFailure> {
        let spec = functions().find(|s| s.name.eq_ignore_ascii_case(name));
        if spec.is_none() && !self.probing() {
            // The closest functions, the first written as it is called: `round(x[, places])`.
            let mut ids = crate::suggest::closest(name, functions().map(|s| (s.name, "")), crate::suggest::MAX);
            if let Some(first) = ids.first_mut()
                && let Some(spec) = functions().find(|s| s.name == *first)
            {
                *first = spec.signature;
            }
            return Err(format!("unknown function '{name}'{}", crate::suggest::did_you_mean(&ids, "")).into());
        }
        self.calls.push((spec.map(|s| s.func), 0, self.pos));
        self.pos += 1; // '('
        let mut args = Vec::new();
        if !self.eat(&Tok::RParen) {
            loop {
                if args.len() >= MAX_ARGS {
                    return Err(format!("{} has too many arguments", spec.map_or(name, |s| s.name)).into());
                }
                if let Some(c) = self.calls.last_mut() {
                    c.1 = args.len();
                }
                args.push(self.or()?);
                self.note(self.pos, |p| p.symbols.extend([",", ")"]));
                match self.next() {
                    Some(Tok::Comma) => {}
                    Some(Tok::RParen) => break,
                    other => {
                        return Err(ParseFailure::Syntax {
                            detail: format!("expected ',' or ')', found {}", show(other.as_ref())),
                            summary: "Separate values with a comma or close the parentheses.",
                        });
                    }
                }
            }
        }
        self.calls.pop();
        // What was typed is only being read for what may come next: its arguments aren't checked.
        let Some(FuncSpec { name: fname, func: f, min, max, .. }) = spec.filter(|_| !self.probing()) else {
            return Ok(Expr::Lit(Value::Null));
        };
        if args.len() < min || args.len() > max {
            let n = if min == max {
                min.to_string()
            } else if max == MAX_ARGS {
                format!("{min} or more")
            } else {
                format!("{min} to {max}")
            };
            return Err(format!("{fname} takes {n} argument{}", if n == "1" { "" } else { "s" }).into());
        }
        // A number's functions would give null for every date, so a date there is an error, as
        // date arithmetic is.
        if number_func(f)
            && let Some(d) = args.iter().find_map(|a| self.date_field(a))
        {
            return Err(format!("'{}' holds dates, and {fname} on dates isn't supported yet", d.name).into());
        }
        // `nullif(a, b)` compares its two arguments, as `a = b` would.
        if f == Func::NullIf
            && let [a, b] = args.as_slice()
        {
            self.date_against_number(a, b)?;
        }
        let m = match f {
            Func::Area => Measure::Area,
            Func::Perimeter => Measure::Perimeter,
            Func::LineLength => Measure::Length,
            _ => return Ok(Expr::Call(f, args)),
        };
        // The unit is fixed text, so an unknown one is an error here rather than a null per row.
        let size = match args.first() {
            None => 1.0,
            Some(Expr::Lit(Value::Text(u))) => m.unit(u).ok_or_else(|| {
                let keys: Vec<&str> = m.units().iter().map(|u| u.0).collect();
                format!("{fname} has no unit '{u}': use one of {}", keys.join(", "))
            })?,
            // QGIS's area($geometry) and the like land here.
            Some(_) => {
                let example = if m == Measure::Area { "ha" } else { "km" };
                return Err(
                    format!("{fname} measures the feature's own geometry: its argument is a unit as text, such as '{example}'").into()
                );
            }
        };
        self.measure(fname, m, size)
    }
    fn case(&mut self) -> Result<Expr, ParseFailure> {
        self.deeper()?;
        let subject = if self.peek_kw(Kw::When) { None } else { Some(Box::new(self.or()?)) };
        let mut arms = Vec::new();
        while self.eat_kw(Kw::When) {
            if arms.len() >= MAX_TERMS {
                return Err(ParseFailure::Other("the expression has too many terms".into()));
            }
            let when = self.or()?;
            // `CASE subject WHEN value` compares the two, as `subject = value` would.
            if let Some(s) = &subject {
                self.date_against_number(s, &when)?;
            }
            if !self.eat_kw(Kw::Then) {
                return Err(ParseFailure::Syntax {
                    detail: format!("expected THEN, found {}", show(self.toks.get(self.pos))),
                    summary: "The CASE expression is missing THEN.",
                });
            }
            arms.push((when, self.or()?));
        }
        if arms.is_empty() {
            return Err(ParseFailure::Syntax {
                detail: format!("expected WHEN, found {}", show(self.toks.get(self.pos))),
                summary: "The CASE expression is missing WHEN.",
            });
        }
        let otherwise = if self.eat_kw(Kw::Else) { Some(Box::new(self.or()?)) } else { None };
        if !self.eat_kw(Kw::End) {
            return Err(ParseFailure::Syntax {
                detail: format!("expected END, found {}", show(self.toks.get(self.pos))),
                summary: "The CASE expression is missing END.",
            });
        }
        self.depth -= 1;
        Ok(Expr::Case { subject, arms, otherwise })
    }
}

fn show(t: Option<&Tok>) -> String {
    match t {
        None => "the end of the expression".into(),
        Some(Tok::Ident(s)) => format!("'{s}'"),
        Some(Tok::QuotedIdent(s)) => format!("\"{s}\""),
        Some(Tok::Str(s)) => format!("'{s}'"),
        Some(Tok::Num(n)) => n.to_string(),
        Some(Tok::Int(i)) => i.to_string(),
        Some(Tok::Op(o)) => format!("'{o}'"),
        Some(Tok::Arith(a)) => format!(
            "'{}'",
            match a {
                Arith::Add => '+',
                Arith::Sub => '-',
                Arith::Mul => '*',
                Arith::Div => '/',
                Arith::Mod => '%',
                Arith::Pow => '^',
            }
        ),
        Some(Tok::Concat) => "'||'".into(),
        Some(Tok::Var(v)) => format!("'{v}'"),
        Some(Tok::LParen) => "'('".into(),
        Some(Tok::RParen) => "')'".into(),
        Some(Tok::Comma) => "','".into(),
    }
}

/// Parses an expression (a clause, or a value) against a dataset's schema.
pub fn parse(text: &str, ds: &Dataset) -> Result<Expr, String> {
    parse_expression(text, ds, true).map_err(ParseFailure::plain)
}

/// Parse at an adopted diagnostic boundary, coding known syntax failures while leaving
/// numeric exactness, resource and geometry refusals in their own words. The plain APIs stay unchanged.
pub fn parse_with_diagnostics(text: &str, ds: &Dataset) -> Result<Expr, String> {
    parse_expression(text, ds, true).map_err(ParseFailure::diagnostic)
}

/// Whether `hit` is true of `e` or of any expression in it.
fn any_in(e: &Expr, hit: &dyn Fn(&Expr) -> bool) -> bool {
    let of = |e: &Expr| any_in(e, hit);
    let any = |es: &[Expr]| es.iter().any(of);
    hit(e)
        || match e {
            Expr::Field(_) | Expr::Cmp { .. } | Expr::Like { .. } | Expr::IsNull { .. } | Expr::In { .. } | Expr::Lit(_) | Expr::Var(_) => {
                false
            }
            Expr::And(es) | Expr::Or(es) | Expr::Concat(es) | Expr::Call(_, es) => any(es),
            Expr::Not(e) | Expr::IsNullExpr { e, .. } => of(e),
            Expr::Compare(_, a, b) | Expr::LikeExpr { e: a, pattern: b, .. } => of(a) || of(b),
            Expr::InExpr { e, list, .. } => of(e) || any(list),
            Expr::Between { e, lo, hi, .. } => of(e) || of(lo) || of(hi),
            Expr::Chain(first, rest) => of(first) || rest.iter().any(|(_, e)| of(e)),
            Expr::Case { subject, arms, otherwise } => {
                subject.as_deref().is_some_and(of) || arms.iter().any(|(w, t)| of(w) || of(t)) || otherwise.as_deref().is_some_and(of)
            }
        }
}

/// Whether `e` reads field `field` (by its index in the dataset it was parsed against) anywhere.
pub fn reads_field(e: &Expr, field: usize) -> bool {
    any_in(e, &|e| match e {
        Expr::Field(f)
        | Expr::Cmp { field: f, .. }
        | Expr::Like { field: f, .. }
        | Expr::IsNull { field: f, .. }
        | Expr::In { field: f, .. } => *f == field,
        _ => false,
    })
}

/// The conditions of `e` joined by AND that don't read `@row_number`: what every row it keeps must
/// match, wherever the row is in the layer. `None` when all of them read it.
pub fn without_row_number(e: &Expr) -> Option<Expr> {
    if let Expr::And(terms) = e {
        let kept: Vec<Expr> = terms.iter().filter_map(without_row_number).collect();
        return (!kept.is_empty()).then_some(Expr::And(kept));
    }
    (!any_in(e, &|e| matches!(e, Expr::Var(Var::RowNumber)))).then(|| e.clone())
}

/// The first field `wanted` that `e` can give the value of as it is: the field itself, or one passed
/// through `if`, `coalesce`, `nullif` or `CASE`. Other functions give numbers or text.
pub fn given_field(e: &Expr, wanted: &dyn Fn(usize) -> bool) -> Option<usize> {
    let of = |e: &Expr| given_field(e, wanted);
    match e {
        Expr::Field(i) => Some(*i).filter(|i| wanted(*i)),
        Expr::Call(Func::If, args) => args.iter().skip(1).find_map(of),
        Expr::Call(Func::Coalesce, args) => args.iter().find_map(of),
        Expr::Call(Func::NullIf, args) => args.first().and_then(of),
        Expr::Case { arms, otherwise, .. } => arms.iter().map(|(_, then)| then).chain(otherwise.as_deref()).find_map(of),
        _ => None,
    }
}

/// Parse retained expressions against fields and geometry type, without checking current areas.
/// Drawing and stale-field checks use this path and report unavailable areas separately; new
/// user calculations and filters use [`parse`] so ambiguous measurements are refused.
pub fn parse_fields(text: &str, ds: &Dataset) -> Result<Expr, String> {
    parse_expression(text, ds, false).map_err(ParseFailure::plain)
}

/// Parse a retained expression with syntax diagnostics, without checking current areas.
/// Uses the same acceptance rules as [`parse_fields`].
pub fn parse_fields_with_diagnostics(text: &str, ds: &Dataset) -> Result<Expr, String> {
    parse_expression(text, ds, false).map_err(ParseFailure::diagnostic)
}

/// The names `text` reads that `ds` has no field of, as when some are still to be added (a
/// join's, #4161): `None` when it doesn't parse even so.
pub fn missing_fields(text: &str, ds: &Dataset) -> Option<Vec<String>> {
    let toks = lex_first_detailed(text, false, usize::MAX).ok()?.toks;
    let mut p = Parser {
        toks,
        pos: 0,
        ds,
        depth: 0,
        area_check: OnceCell::new(),
        validate_areas: false,
        check_cancel: false,
        probe: None,
        missing: Some(RefCell::default()),
        calls: Vec::new(),
    };
    let read = !p.toks.is_empty() && p.or().is_ok() && p.pos == p.toks.len();
    read.then(|| p.missing.take().unwrap_or_default().into_inner())
}

fn parse_expression(text: &str, ds: &Dataset, validate_areas: bool) -> Result<Expr, ParseFailure> {
    parse_expression_inner(text, ds, validate_areas, false)
}

fn parse_expression_inner(text: &str, ds: &Dataset, validate_areas: bool, check_cancel: bool) -> Result<Expr, ParseFailure> {
    let toks = lex_first_detailed(text, false, usize::MAX)?.toks;
    if toks.is_empty() {
        return Err(ParseFailure::Syntax { detail: "the expression is empty".into(), summary: "The expression is empty." });
    }
    let area_check = OnceCell::new();
    let mut p =
        Parser { toks, pos: 0, ds, depth: 0, area_check, validate_areas, check_cancel, probe: None, missing: None, calls: Vec::new() };
    let e = p.or()?;
    if p.pos < p.toks.len() {
        return Err(ParseFailure::Syntax {
            detail: format!("unexpected {}", show(p.toks.get(p.pos))),
            summary: "The expression has an unexpected extra value, word or symbol.",
        });
    }
    Ok(e)
}

/// SQL `=`: dates by instant (against dates or date text), numbers as numbers, otherwise text
/// ignoring case.
fn eq(a: &Value, b: &Value) -> bool {
    // Fast paths for same-type text and integer values (neither is a date/date-time).
    if let (Value::Text(x), Value::Text(y)) = (a, b) {
        return same_text(x, y);
    }
    // Whole numbers compare exactly: through f64, neighbours above 2^53 would be equal.
    if let (Value::Int(x), Value::Int(y)) = (a, b) {
        return x == y;
    }
    if let Some((x, y)) = a.temporal_keys(b) {
        return x == y;
    }
    match (a.as_f64(), b.as_f64()) {
        // A whole number against another number: equal exactly when the order says so.
        (Some(_), Some(_)) if matches!(a, Value::Int(_)) || matches!(b, Value::Int(_)) => {
            a.partial_cmp(b) == Some(std::cmp::Ordering::Equal)
        }
        (Some(x), Some(y)) if !matches!(a, Value::Text(_)) || !matches!(b, Value::Text(_)) => x == y,
        _ => same_text(&a.to_string(), &b.to_string()),
    }
}

/// Two texts equal ignoring the case of every letter, not only A to Z (`'MÜNCHEN' = 'München'`),
/// as `<` and `>` order texts by their lower case. Each letter is folded on its own
/// ([`crate::value::fold_case`]), so `ΟΔΟΣ`, `οδοσ` and `οδος` are equal, and no text is allocated.
fn same_text(x: &str, y: &str) -> bool {
    if x.is_ascii() && y.is_ascii() {
        x.eq_ignore_ascii_case(y)
    } else {
        x.chars().flat_map(crate::value::fold_case).eq(y.chars().flat_map(crate::value::fold_case))
    }
}

/// [`eq`], each value with whose clock it is in: dates of a field with a time zone by moment.
fn eq_in(a: (&Value, Clock), b: (&Value, Clock)) -> bool {
    match a.0.view().cmp_moments(a.1, b.0.view(), b.1) {
        Some(o) => o.is_eq(),
        None => eq(a.0, b.0),
    }
}

/// [`compare`], each value with whose clock it is in, as [`eq_in`].
fn compare_in(a: (&Value, Clock), op: Op, b: (&Value, Clock)) -> Option<bool> {
    let Some(o) = a.0.view().cmp_moments(a.1, b.0.view(), b.1) else { return compare(a.0, op, b.0) };
    Some(match op {
        Op::Eq => o.is_eq(),
        Op::Ne => o.is_ne(),
        Op::Lt => o.is_lt(),
        Op::Le => o.is_le(),
        Op::Gt => o.is_gt(),
        Op::Ge => o.is_ge(),
    })
}

/// A comparison of two values: unknown when either is null.
pub(crate) fn compare(a: &Value, op: Op, b: &Value) -> Option<bool> {
    if a.is_null() || b.is_null() {
        return None;
    }
    Some(match op {
        Op::Eq => eq(a, b),
        Op::Ne => !eq(a, b),
        _ => match a.partial_cmp(b) {
            Some(o) => match op {
                Op::Lt => o.is_lt(),
                Op::Le => o.is_le(),
                Op::Gt => o.is_gt(),
                Op::Ge => o.is_ge(),
                _ => false,
            },
            None => false,
        },
    })
}

/// The most steps one `LIKE` takes to match. A long text against a pattern of many `%`s costs
/// up to text × pattern steps (64 KiB of text and a 10,000-character pattern, 6.5 × 10⁸); past
/// this (some 15 ms), the match is unknown rather than holding up the map.
pub const MAX_LIKE_STEPS: usize = 1 << 24;

/// The most steps all of an expression's `LIKE`s take together for one row: four at their cap. A
/// clause can hold hundreds of `LIKE`s, each up to [`MAX_LIKE_STEPS`]; once they've spent this, the
/// rest are unknown. A single costly `LIKE` doesn't affect the others.
pub const MAX_ROW_LIKE_STEPS: usize = 4 * MAX_LIKE_STEPS;

/// SQL LIKE with `%` and `_`, case-insensitive; no match when it would take more than
/// [`MAX_LIKE_STEPS`].
pub fn like(text: &str, pat: &str) -> bool {
    like_within(text, pat, &Cell::new(MAX_LIKE_STEPS)).unwrap_or(false)
}

/// SQL LIKE with `%` and `_`, case-insensitive, taking up to [`MAX_LIKE_STEPS`] from `budget`:
/// `None` when it would take more than that or than `budget` holds, at once when it's empty.
fn like_within(text: &str, pat: &str, budget: &Cell<usize>) -> Option<bool> {
    let had = budget.get();
    if had == 0 {
        return None;
    }
    let mut left = had.min(MAX_LIKE_STEPS);
    let start = left;
    let m = like_steps(text, pat, &mut left);
    budget.set(had - (start - left));
    m
}

/// [`like_within`] against a pre-compiled [`LikePattern`].
fn like_within_compiled(text: &str, pat: &LikePattern, budget: &Cell<usize>) -> Option<bool> {
    let had = budget.get();
    if had == 0 {
        return None;
    }
    let mut left = had.min(MAX_LIKE_STEPS);
    let start = left;
    let m = match &pat.kind {
        CompiledLike::Ascii(p) if text.is_ascii() => like_steps_ascii::<true>(text.as_bytes(), p, &mut left),
        CompiledLike::Ascii(p) => {
            let t: Vec<char> = text.chars().flat_map(crate::value::fold_case).collect();
            like_steps_chars(&t, p, &mut left)
        }
        CompiledLike::Unicode(p) => {
            let t: Vec<char> = text.chars().flat_map(crate::value::fold_case).collect();
            like_steps_chars(&t, p, &mut left)
        }
    };
    budget.set(had - (start - left));
    m
}

/// [`like_within`], counting its steps down in `left`.
fn like_steps(text: &str, pat: &str, left: &mut usize) -> Option<bool> {
    if text.is_ascii() && pat.is_ascii() {
        return like_steps_ascii::<false>(text.as_bytes(), pat.as_bytes(), left);
    }
    let t: Vec<char> = text.chars().flat_map(crate::value::fold_case).collect();
    let p: Vec<char> = pat.chars().flat_map(crate::value::fold_case).collect();
    like_steps_chars(&t, &p, left)
}

/// Zero-allocation ASCII `LIKE` matching with identical step accounting to [`like_steps_chars`].
fn like_steps_ascii<const P_LOWERED: bool>(t: &[u8], p: &[u8], left: &mut usize) -> Option<bool> {
    // Iterative wildcard matching with backtracking on the last '%'.
    let (mut ti, mut pi) = (0usize, 0usize);
    let (mut star, mut mark) = (None::<usize>, 0usize);
    while ti < t.len() {
        if *left == 0 {
            return None;
        }
        *left -= 1;
        match p.get(pi) {
            Some(&b'%') => {
                star = Some(pi);
                mark = ti;
                pi += 1;
            }
            Some(&pc) => {
                let pc = if P_LOWERED { pc } else { pc.to_ascii_lowercase() };
                if pc == b'_' || t.get(ti).is_some_and(|tb| tb.to_ascii_lowercase() == pc) {
                    ti += 1;
                    pi += 1;
                } else if let Some(s) = star {
                    pi = s + 1;
                    mark += 1;
                    ti = mark;
                } else {
                    return Some(false);
                }
            }
            None => match star {
                Some(s) => {
                    pi = s + 1;
                    mark += 1;
                    ti = mark;
                }
                None => return Some(false),
            },
        }
    }
    Some(p.get(pi..).is_some_and(|rest| rest.iter().all(|c| *c == b'%')))
}

/// Unicode `LIKE` matching over pre-lowercased character slices.
fn like_steps_chars<P: Copy + Into<char>>(t: &[char], p: &[P], left: &mut usize) -> Option<bool> {
    // Iterative wildcard matching with backtracking on the last '%'.
    let (mut ti, mut pi) = (0usize, 0usize);
    let (mut star, mut mark) = (None::<usize>, 0usize);
    while ti < t.len() {
        if *left == 0 {
            return None;
        }
        *left -= 1;
        match p.get(pi).map(|&c| c.into()) {
            Some('%') => {
                star = Some(pi);
                mark = ti;
                pi += 1;
            }
            Some(c) if c == '_' || Some(&c) == t.get(ti) => {
                ti += 1;
                pi += 1;
            }
            _ => match star {
                Some(s) => {
                    pi = s + 1;
                    mark += 1;
                    ti = mark;
                }
                None => return Some(false),
            },
        }
    }
    Some(p.get(pi..).is_some_and(|rest| rest.iter().all(|&c| c.into() == '%')))
}

/// The unit a `length` call was given as its text: `length('km')` counts the two letters of
/// "km", where [`Func::LineLength`] was likely meant (#6318). `None` for every other call.
pub fn counted_unit(e: &Expr) -> Option<&'static str> {
    let any = |es: &[Expr]| es.iter().find_map(counted_unit);
    match e {
        // In any letter case, as `line_length` takes its unit.
        Expr::Call(Func::Length, args) => match args.as_slice() {
            [Expr::Lit(Value::Text(text))] => Measure::Length.units().iter().find(|u| u.0.eq_ignore_ascii_case(text)).map(|u| u.0),
            _ => any(args),
        },
        Expr::And(es) | Expr::Or(es) | Expr::Concat(es) | Expr::Call(_, es) => any(es),
        Expr::Not(e) | Expr::IsNullExpr { e, .. } => counted_unit(e),
        Expr::Compare(_, a, b) | Expr::LikeExpr { e: a, pattern: b, .. } => counted_unit(a).or_else(|| counted_unit(b)),
        Expr::InExpr { e, list, .. } => counted_unit(e).or_else(|| any(list)),
        Expr::Between { e, lo, hi, .. } => counted_unit(e).or_else(|| counted_unit(lo)).or_else(|| counted_unit(hi)),
        Expr::Chain(first, rest) => counted_unit(first).or_else(|| rest.iter().find_map(|(_, e)| counted_unit(e))),
        Expr::Case { subject, arms, otherwise } => subject
            .as_deref()
            .and_then(counted_unit)
            .or_else(|| arms.iter().find_map(|(when, then)| counted_unit(when).or_else(|| counted_unit(then))))
            .or_else(|| otherwise.as_deref().and_then(counted_unit)),
        Expr::Cmp { .. } | Expr::Like { .. } | Expr::IsNull { .. } | Expr::In { .. } | Expr::Lit(_) | Expr::Field(_) | Expr::Var(_) => None,
    }
}

/// Whether any branch can read polygon area, including unit-converted area functions.
/// Source workers use this after parsing against metadata, before evaluating actual chunks.
pub fn uses_area(e: &Expr) -> bool {
    uses_measure(e, |kind| kind == Measure::Area)
}

/// Whether evaluating the expression can measure the feature's geometry.
pub fn uses_geometry(e: &Expr) -> bool {
    uses_measure(e, |_| true)
}

fn uses_measure(e: &Expr, measure: fn(Measure) -> bool) -> bool {
    let any = |es: &[Expr]| es.iter().any(|e| uses_measure(e, measure));
    match e {
        Expr::Var(Var::Measure(kind, _)) => measure(*kind),
        Expr::And(es) | Expr::Or(es) | Expr::Concat(es) | Expr::Call(_, es) => any(es),
        Expr::Not(e) | Expr::IsNullExpr { e, .. } => uses_measure(e, measure),
        Expr::Compare(_, a, b) | Expr::LikeExpr { e: a, pattern: b, .. } => uses_measure(a, measure) || uses_measure(b, measure),
        Expr::InExpr { e, list, .. } => uses_measure(e, measure) || any(list),
        Expr::Between { e, lo, hi, .. } => uses_measure(e, measure) || uses_measure(lo, measure) || uses_measure(hi, measure),
        Expr::Chain(first, rest) => uses_measure(first, measure) || rest.iter().any(|(_, e)| uses_measure(e, measure)),
        Expr::Case { subject, arms, otherwise } => {
            subject.as_deref().is_some_and(|e| uses_measure(e, measure))
                || arms.iter().any(|(w, t)| uses_measure(w, measure) || uses_measure(t, measure))
                || otherwise.as_deref().is_some_and(|e| uses_measure(e, measure))
        }
        Expr::Cmp { .. } | Expr::Like { .. } | Expr::IsNull { .. } | Expr::In { .. } | Expr::Lit(_) | Expr::Field(_) | Expr::Var(_) => {
            false
        }
    }
}

/// Evaluates for one row: whether the row matches.
pub fn eval(e: &Expr, ds: &Dataset, row: usize) -> bool {
    matches(e, ds, row, &Env::default())
}

/// Whether the row matches, with variables from `env`.
pub fn matches(e: &Expr, ds: &Dataset, row: usize, env: &Env) -> bool {
    Eval::new(ds, row, env).cond(e) == Some(true)
}

/// Tests a row in a chunk whose first row has `offset` preceding rows in the source.
pub(crate) fn eval_in_chunk(e: &Expr, ds: &Dataset, row: usize, offset: usize) -> bool {
    matches_at(e, ds, row, &Env::default(), offset)
}

/// [`matches`] for a row of `ds` that has `offset` rows before `ds`'s first in its layer, so
/// `@row_number` reads its place there: a chunk of a source, or a copy of one row (#2837).
pub fn matches_at(e: &Expr, ds: &Dataset, row: usize, env: &Env, offset: usize) -> bool {
    let mut eval = Eval::new(ds, row, env);
    eval.row_offset = env.row_offset.saturating_add(offset);
    eval.cond(e) == Some(true)
}

/// [`value_or_fault`] at `offset`, as [`matches_at`] reads a row.
pub fn value_or_fault_at(e: &Expr, ds: &Dataset, row: usize, env: &Env, offset: usize) -> (Value, Option<Fault>) {
    let mut eval = Eval::new(ds, row, env);
    eval.row_offset = env.row_offset.saturating_add(offset);
    let v = eval.value(e).into_owned();
    let fault = if v.is_null() { eval.fault.get() } else { None };
    (v, fault)
}

/// Matches a decoded source feature before inserting it into a dataset's columns.
pub(crate) fn matches_feature(e: &Expr, ds: &Dataset, feature: &crate::Feature, row: usize) -> bool {
    let env = Env::default();
    let mut eval = Eval::new(ds, row, &env);
    eval.feature = Some(feature);
    eval.cond(e) == Some(true)
}

/// The expression's value for one row.
pub fn value(e: &Expr, ds: &Dataset, row: usize, env: &Env) -> Value {
    Eval::new(ds, row, env).value(e).into_owned()
}

/// [`value`], with the error that made it null: `None` for any other value, and for a null the
/// expression wrote, read from a field or took from an unmet condition. An error inside an `if`
/// or `CASE` condition only picks the branch, so it isn't the result's. Where several errors
/// reach the result, the first one met is given.
pub fn value_or_fault(e: &Expr, ds: &Dataset, row: usize, env: &Env) -> (Value, Option<Fault>) {
    value_or_fault_at(e, ds, row, env, 0)
}

/// Whether a value counts as true: a non-zero number, non-empty text; null is unknown.
fn truth(v: &Value) -> Option<bool> {
    match v {
        Value::Null => None,
        Value::Bool(b) => Some(*b),
        Value::Int(i) => Some(*i != 0),
        Value::Float(f) => (!f.is_nan()).then_some(*f != 0.0),
        Value::Text(s) => Some(!s.is_empty()),
        Value::Date(_) | Value::DateTime(_) => Some(true),
    }
}

fn bool3(b: Option<bool>) -> Value {
    b.map(Value::Bool).unwrap_or(Value::Null)
}

/// Text, cut to [`MAX_TEXT`] at a character boundary.
fn text(mut s: String) -> Value {
    if s.len() > MAX_TEXT {
        let cut = s.char_indices().map(|(i, _)| i).take_while(|i| *i <= MAX_TEXT).last().unwrap_or(0);
        s.truncate(cut);
    }
    Value::Text(s)
}

/// A float result: null when it isn't a finite number.
fn real(f: f64) -> Value {
    if f.is_finite() { Value::Float(f) } else { Value::Null }
}

/// A whole-number result: an integer when it fits.
fn whole(f: f64) -> Value {
    if f.is_finite() && f.abs() < 9e15 { Value::Int(f as i64) } else { real(f) }
}

/// Whether `v` is empty or `<null>` text, which a number read takes as missing
/// ([`Value::asks_null`]); a null is told apart by whether it carries an error.
fn blank_text(v: &Value) -> bool {
    matches!(v, Value::Text(_)) && v.asks_null()
}

/// A float result, or why it is null: too large, or not a number.
fn checked(f: f64) -> Result<Value, Fault> {
    if f.is_finite() {
        Ok(Value::Float(f))
    } else if f.is_nan() {
        Err(Fault::NotANumber)
    } else {
        Err(Fault::Overflow)
    }
}

/// `a op b`: null with a null, exact on whole numbers where it can be, `+` joining text. An
/// error (a date, text that isn't a number, a division by zero, an overflow) gives null too,
/// and says which it was.
fn arith(op: Arith, a: &Value, b: &Value) -> Result<Value, Fault> {
    if a.is_null() || b.is_null() {
        return Ok(Value::Null);
    }
    // Arithmetic on dates, which the parser refuses on a date field, is null from anything else
    // that gives a date (`coalesce(issued, closed) + 1`).
    if a.temporal_key().is_some() || b.temporal_key().is_some() {
        return Err(Fault::Date);
    }
    let (Some(x), Some(y)) = (a.as_f64(), b.as_f64()) else {
        // `+` joins text, but a stored NaN or infinity isn't text to join (`inf + 1` isn't `inf1`).
        if op == Arith::Add {
            if a.is_non_finite() || b.is_non_finite() {
                return Err(Fault::NotANumber);
            }
            return Ok(text(format!("{a}{b}")));
        }
        // Neither is at fault when the one that isn't a number is missing (empty text).
        return Fault::of_non_number(a).or(Fault::of_non_number(b)).map_or(Ok(Value::Null), Err);
    };
    if let (Value::Int(i), Value::Int(j)) = (a, b) {
        let exact = match op {
            Arith::Add => i.checked_add(*j),
            Arith::Sub => i.checked_sub(*j),
            Arith::Mul => i.checked_mul(*j),
            Arith::Mod if *j == 0 => return Err(Fault::DivisionByZero),
            // Exact with a divisor that isn't 0: `i64::MIN % -1` is 0.
            Arith::Mod => return Ok(Value::Int(i.wrapping_rem(*j))),
            _ => None,
        };
        if let Some(v) = exact {
            return Ok(Value::Int(v));
        }
    }
    match op {
        Arith::Add => checked(x + y),
        Arith::Sub => checked(x - y),
        Arith::Mul => checked(x * y),
        Arith::Div | Arith::Mod if y == 0.0 => Err(Fault::DivisionByZero),
        Arith::Div => checked(x / y),
        Arith::Mod => checked(x % y),
        Arith::Pow if x == 0.0 && y < 0.0 => Err(Fault::DivisionByZero),
        Arith::Pow => checked(x.powf(y)),
    }
}

/// `text` with `from` replaced by `to`, stopping at [`MAX_TEXT`].
fn replace(s: &str, from: &str, to: &str) -> Value {
    if from.is_empty() {
        return text(s.to_string());
    }
    let mut out = String::new();
    let mut rest = s;
    while let Some(i) = rest.find(from) {
        out.push_str(rest.get(..i).unwrap_or(""));
        out.push_str(to);
        rest = rest.get(i + from.len()..).unwrap_or("");
        if out.len() > MAX_TEXT {
            return text(out);
        }
    }
    out.push_str(rest);
    text(out)
}

fn channel(v: f64) -> u8 {
    v.round().clamp(0.0, 255.0) as u8
}

struct Eval<'a> {
    ds: &'a Dataset,
    feature: Option<&'a crate::Feature>,
    row: usize,
    row_offset: usize,
    env: &'a Env,
    /// The steps left for the expression's `LIKE`s on this row ([`MAX_ROW_LIKE_STEPS`] in all).
    like_steps: Cell<usize>,
    /// The first error that gave null on this row ([`value_or_fault`]).
    fault: Cell<Option<Fault>>,
    /// Whose clock the last value read is in: the field's it was read from, as it is or through
    /// `if`, `coalesce`, `nullif` or `CASE`, for a comparison to know its time zone.
    clock: Cell<Clock>,
}

impl<'a> Eval<'a> {
    fn new(ds: &'a Dataset, row: usize, env: &'a Env) -> Self {
        Eval {
            ds,
            feature: None,
            row,
            row_offset: env.row_offset,
            env,
            like_steps: Cell::new(MAX_ROW_LIKE_STEPS),
            fault: Cell::new(None),
            clock: Cell::default(),
        }
    }

    fn field_value(&self, i: usize) -> Cow<'a, Value> {
        match self.feature {
            Some(feature) => Cow::Borrowed(feature.attrs.get(i).unwrap_or(&Value::Null)),
            None => self.ds.features.row(self.row).and_then(|r| r.stored_value(i)).unwrap_or(Cow::Borrowed(&Value::Null)),
        }
    }

    /// Whose clock field `i`'s date-times without a zone are in.
    fn field_clock(&self, i: usize) -> Clock {
        Clock::Field(self.ds.fields.get(i).and_then(|f| f.zone))
    }

    /// `e`'s value and whose clock it is in.
    fn value_in(&self, e: &'a Expr) -> (Cow<'a, Value>, Clock) {
        let v = self.value(e);
        (v, self.clock.get())
    }

    /// Null, for the error `fault`, kept when it is the row's first.
    fn fail(&self, fault: Fault) -> Value {
        if self.fault.get().is_none() {
            self.fault.set(Some(fault));
        }
        Value::Null
    }

    /// A result that may have failed ([`checked`], [`arith`]): its value, or null and the fault kept.
    fn or_fail(&self, v: Result<Value, Fault>) -> Value {
        v.unwrap_or_else(|f| self.fail(f))
    }

    /// An operator's operand `e`: its value, and whether it is missing (null without an error of
    /// its own). Its error, if any, joins the errors met so far.
    fn operand(&self, e: &'a Expr) -> (Cow<'a, Value>, bool) {
        let before = self.fault.take();
        let v = self.value(e);
        let own = self.fault.get();
        self.fault.set(before.or(own));
        let missing = v.is_null() && own.is_none();
        (v, missing)
    }

    /// `v` as a number argument: text or a date that isn't one is an error, a null just null.
    fn num(&self, v: &Value) -> Option<f64> {
        if let Some(fault) = Fault::of_non_number(v) {
            self.fail(fault);
        }
        v.as_f64()
    }

    /// `f`, whose errors only decide something (a branch, an arm, what `nullif` compares with)
    /// and so aren't kept as the result's.
    fn deciding<T>(&self, f: impl FnOnce() -> T) -> T {
        let kept = self.fault.get();
        let out = f();
        self.fault.set(kept);
        out
    }

    /// Whether the condition `e` holds, for choosing a branch ([`deciding`](Self::deciding)).
    fn branch(&self, e: &'a Expr) -> Option<bool> {
        self.deciding(|| self.cond(e))
    }

    /// SQL's three-valued logic: `None` is "unknown", what a comparison with a null gives. `NOT`
    /// leaves it unknown, so `NOT (pop > 100)` doesn't match a row whose `pop` is null. An error
    /// inside `e` stays the row's only while `e` is unknown, as [`value`](Self::value) keeps one.
    fn cond(&self, e: &'a Expr) -> Option<bool> {
        let outer = self.fault.take();
        let hit = self.cond_of(e);
        let inner = self.fault.get();
        self.fault.set(if hit.is_none() { outer.or(inner) } else { outer });
        hit
    }

    /// [`cond`](Self::cond), before keeping or dropping the errors met inside it.
    fn cond_of(&self, e: &'a Expr) -> Option<bool> {
        match e {
            Expr::And(terms) => {
                let mut all = Some(true);
                for t in terms {
                    match self.cond(t) {
                        Some(false) => return Some(false),
                        None => all = None,
                        Some(true) => {}
                    }
                }
                all
            }
            Expr::Or(terms) => {
                let mut any = Some(false);
                for t in terms {
                    match self.cond(t) {
                        Some(true) => return Some(true),
                        None => any = None,
                        Some(false) => {}
                    }
                }
                any
            }
            Expr::Not(a) => self.cond(a).map(|v| !v),
            Expr::IsNull { field, negate } => Some(self.field_value(*field).is_null() != *negate),
            Expr::Like { field, pattern, negate } => {
                let v = self.field_value(*field);
                // Out of steps for this row: unknown, without copying the text.
                if v.is_null() || self.like_steps.get() == 0 {
                    return None;
                }
                let owned;
                let text = match &*v {
                    Value::Text(s) => s.as_str(),
                    other => {
                        owned = other.to_string();
                        owned.as_str()
                    }
                };
                like_within_compiled(text, pattern, &self.like_steps).map(|m| m != *negate)
            }
            Expr::In { field, values, negate } => {
                let v = self.field_value(*field);
                let clock = self.field_clock(*field);
                (!v.is_null()).then(|| values.iter().any(|x| !x.is_null() && eq_in((&v, clock), (x, Clock::Unsaid))) != *negate)
            }
            Expr::Cmp { field, op, lit } => compare_in((&self.field_value(*field), self.field_clock(*field)), *op, (lit, Clock::Unsaid)),
            Expr::Compare(op, l, r) => {
                let ((a, a_clock), (b, b_clock)) = (self.value_in(l), self.value_in(r));
                compare_in((&a, a_clock), *op, (&b, b_clock))
            }
            Expr::IsNullExpr { e, negate } => Some(self.value(e).is_null() != *negate),
            Expr::LikeExpr { e, pattern, negate } => {
                // Out of steps for this row: unknown, without building the text or the pattern.
                if self.like_steps.get() == 0 {
                    return None;
                }
                let (v, p) = (self.value(e), self.value(pattern));
                // A pattern no longer than a clause, as a written one is: matching costs text × pattern.
                if v.is_null() || p.is_null() {
                    return None;
                }
                let p_owned;
                let p_str = match &*p {
                    Value::Text(s) => s.as_str(),
                    other => {
                        p_owned = other.to_string();
                        p_owned.as_str()
                    }
                };
                // A longer pattern matches nothing, so NOT LIKE holds.
                if p_str.chars().count() > MAX_LEN {
                    return Some(*negate);
                }
                let v_owned;
                let v_str = match &*v {
                    Value::Text(s) => s.as_str(),
                    other => {
                        v_owned = other.to_string();
                        v_owned.as_str()
                    }
                };
                like_within(v_str, p_str, &self.like_steps).map(|m| m != *negate)
            }
            Expr::InExpr { e, list, negate } => {
                let (v, clock) = self.value_in(e);
                (!v.is_null()).then(|| {
                    list.iter().any(|x| {
                        let (x, x_clock) = self.value_in(x);
                        !x.is_null() && eq_in((&v, clock), (&x, x_clock))
                    }) != *negate
                })
            }
            Expr::Between { e, lo, hi, negate } => {
                let (v, clock) = self.value_in(e);
                let beside = |op: Op, e: &'a Expr| {
                    let (x, x_clock) = self.value_in(e);
                    compare_in((&v, clock), op, (&x, x_clock))
                };
                let within = match (beside(Op::Ge, lo), beside(Op::Le, hi)) {
                    (Some(false), _) | (_, Some(false)) => Some(false),
                    (Some(true), Some(true)) => Some(true),
                    _ => None,
                };
                within.map(|w| w != *negate)
            }
            other => truth(&self.value(other)),
        }
    }

    /// `e`'s value on this row: null where it can't be worked out (a missing field, an error).
    /// An error inside `e` stays the row's only while `e` is null: `coalesce(a / 0, 0) / b`, with
    /// `b` null, is null because of `b`, not the division `coalesce` replaced.
    fn value(&self, e: &'a Expr) -> Cow<'a, Value> {
        let outer = self.fault.take();
        let v = self.value_of(e);
        let inner = self.fault.get();
        self.fault.set(if v.is_null() { outer.or(inner) } else { outer });
        // What passes a value on as it is reads it last (`nullif` puts its own back), so the
        // clock is already that value's. Everything else makes a new one.
        match e {
            Expr::Field(i) => self.clock.set(self.field_clock(*i)),
            Expr::Case { .. } | Expr::Call(Func::If | Func::Coalesce | Func::NullIf, _) => {}
            _ => self.clock.set(Clock::Unsaid),
        }
        v
    }

    /// [`value`](Self::value), before keeping or dropping the errors met inside it.
    fn value_of(&self, e: &'a Expr) -> Cow<'a, Value> {
        match e {
            Expr::Lit(v) => Cow::Borrowed(v),
            Expr::Field(i) => self.field_value(*i),
            Expr::Var(v) => Cow::Owned(match v {
                Var::MapScale => self.env.map_scale.map(real).unwrap_or(Value::Null),
                Var::PageFeatureId => {
                    self.env.page.as_ref().and_then(|p| i64::try_from(p.feature_id).ok()).map(Value::Int).unwrap_or(Value::Null)
                }
                Var::PageName => self.env.page.as_ref().map(|p| Value::Text(p.name.clone())).unwrap_or(Value::Null),
                Var::PageNumber => self.env.page.as_ref().and_then(|p| i64::try_from(p.number).ok()).map(Value::Int).unwrap_or(Value::Null),
                Var::RowNumber => match self.ds.features.row_numbers() {
                    crate::RowNumbers::Rows => u64::try_from(self.row.saturating_add(self.row_offset)).ok(),
                    crate::RowNumbers::IdsStartingAt(first) => self.ds.features.row(self.row).and_then(|r| r.id().checked_sub(first)),
                    crate::RowNumbers::Unknown => None,
                }
                .and_then(|r| i64::try_from(r).ok()?.checked_add(1))
                .map(Value::Int)
                .unwrap_or(Value::Null),
                Var::Id => self
                    .feature
                    .map(|f| f.id)
                    .or_else(|| self.ds.features.row(self.row).map(|f| f.id()))
                    .and_then(|id| i64::try_from(id).ok())
                    .map(Value::Int)
                    .unwrap_or(Value::Null),
                Var::Measure(m, size) => match if let Some(feature) = self.feature {
                    feature.geometry.as_ref().map(std::borrow::Cow::Borrowed)
                } else {
                    self.ds.features.row(self.row).and_then(|f| f.geometry())
                } {
                    None => Value::Null,
                    // Measured in longitude/latitude: a place that can't be converted is an error.
                    Some(g) => match self.ds.wgs84_measure(&g, *m) {
                        Err(_) => self.fail(Fault::Unmeasurable),
                        // A hole larger than its polygon measures below zero: no sensible area.
                        Ok(v) => v.filter(|v| *v >= 0.0).map(|v| real(v / size)).unwrap_or(Value::Null),
                    },
                },
            }),
            // An operand that is missing (null without an error) makes the result null whatever
            // else failed, so an error is the result's only when no operand is missing:
            // `1 / 0 + pop`, with `pop` null, is null because of `pop`.
            // Empty or `<null>` text is missing to every operator but `+`, which joins it.
            Expr::Chain(first, rest) => {
                let (first, mut missing) = self.operand(first);
                let mut acc = first.into_owned();
                for (op, t) in rest {
                    let (v, m) = self.operand(t);
                    // The result so far counts too: `'' + '' - x` takes `-` on empty text.
                    missing |= m || (*op != Arith::Add && (blank_text(&acc) || blank_text(&v)));
                    acc = self.or_fail(arith(*op, &acc, &v));
                }
                if missing {
                    self.fault.set(None);
                }
                Cow::Owned(acc)
            }
            Expr::Concat(terms) => {
                let mut s = String::new();
                let mut null = false;
                for t in terms {
                    let (v, missing) = self.operand(t);
                    if missing {
                        self.fault.set(None);
                        return Cow::Owned(Value::Null);
                    }
                    // Null from an error: the rest are read only to see whether one is missing.
                    null |= v.is_null();
                    if !null && s.len() <= MAX_TEXT {
                        s.push_str(&v.to_string());
                    }
                }
                Cow::Owned(if null { Value::Null } else { text(s) })
            }
            Expr::Case { subject, arms, otherwise } => {
                // The subject only picks the arm.
                let subject = subject.as_ref().map(|s| self.deciding(|| self.value_in(s)));
                for (when, then) in arms {
                    let hit = match &subject {
                        Some((s, clock)) => self.deciding(|| {
                            let (w, w_clock) = self.value_in(when);
                            compare_in((s, *clock), Op::Eq, (&w, w_clock))
                        }),
                        None => self.branch(when),
                    };
                    if hit == Some(true) {
                        return self.value(then);
                    }
                }
                match otherwise {
                    Some(o) => self.value(o),
                    None => Cow::Owned(Value::Null),
                }
            }
            Expr::Call(f, args) => self.call(*f, args),
            logical => Cow::Owned(bool3(self.cond(logical))),
        }
    }

    /// The value of the function `f` over `args` on this row.
    /// As for an operator, a missing argument (null without an error of its own) is why a null
    /// result is null, whatever else failed: `clamp(pop, 1 / 0, 5)`, with `pop` null. Not for
    /// the functions that skip nulls (`coalesce`, `min`, `max`): there each null argument is a
    /// cause, and fixing the error alone gives a value (`coalesce(1 / 0, pop)`).
    fn call(&self, f: Func, args: &'a [Expr]) -> Cow<'a, Value> {
        let missing = Cell::new(false);
        let v = self.call_with(f, args, &missing);
        if missing.get() && v.is_null() && !matches!(f, Func::Coalesce | Func::Min | Func::Max) {
            self.fault.set(None);
        }
        v
    }

    /// [`call`](Self::call), noting in `missing` an argument read that was missing.
    fn call_with(&self, f: Func, args: &'a [Expr], missing: &Cell<bool>) -> Cow<'a, Value> {
        let read = |a: &'a Expr| {
            let (v, m) = self.operand(a);
            if m {
                missing.set(true);
            }
            v
        };
        let arg = |i: usize| args.get(i).map(read).unwrap_or(Cow::Owned(Value::Null));
        // A number argument; empty or `<null>` text there is missing, as a null is.
        let number = |v: &Value| {
            if blank_text(v) {
                missing.set(true);
            }
            self.num(v)
        };
        let n = |i: usize| number(&arg(i));
        let txt = |i: usize| {
            let v = arg(i);
            (!v.is_null()).then(|| v.to_string())
        };
        let num1 = |g: fn(f64) -> f64| Cow::Owned(n(0).map(|x| self.or_fail(checked(g(x)))).unwrap_or(Value::Null));
        // A function of positive numbers only (`sqrt`, `ln`): `fault` below its domain.
        let num_from = |g: fn(f64) -> f64, zero_ok: bool, fault: Fault| {
            Cow::Owned(match n(0) {
                Some(x) if x < 0.0 || (x == 0.0 && !zero_ok) => self.fail(fault),
                Some(x) => self.or_fail(checked(g(x))),
                None => Value::Null,
            })
        };
        let text1 = |g: fn(&str) -> String| Cow::Owned(txt(0).map(|s| text(g(&s))).unwrap_or(Value::Null));
        Cow::Owned(match f {
            Func::If => {
                let pick = if args.first().and_then(|c| self.branch(c)) == Some(true) { 1 } else { 2 };
                return arg(pick);
            }
            Func::Coalesce => {
                for a in args {
                    let v = read(a);
                    if !v.is_null() {
                        return v;
                    }
                }
                Value::Null
            }
            Func::NullIf => {
                // `b` is only compared with.
                let b = || args.get(1).map_or((Cow::Owned(Value::Null), Clock::Unsaid), |b| self.value_in(b));
                let a = arg(0);
                let clock = self.clock.get();
                let (b, b_clock) = self.deciding(b);
                self.clock.set(clock);
                if compare_in((&a, clock), Op::Eq, (&b, b_clock)) == Some(true) {
                    Value::Null
                } else {
                    return a;
                }
            }
            Func::Abs => match &*arg(0) {
                Value::Int(i) => i.checked_abs().map(Value::Int).unwrap_or_else(|| self.fail(Fault::Overflow)),
                v => number(v).map(|x| real(x.abs())).unwrap_or(Value::Null),
            },
            Func::Round => {
                let x = arg(0).into_owned();
                if blank_text(&x) {
                    missing.set(true);
                }
                let places = if args.len() > 1 { n(1).map(|p| p.clamp(-15.0, 15.0) as i32) } else { Some(0) };
                match (x, places) {
                    (Value::Int(i), Some(p)) if p >= 0 => Value::Int(i),
                    (v, Some(p)) => match number(&v) {
                        Some(x) => {
                            // An exact power of ten (up to 10^15): to round to tens and beyond, x is
                            // divided by it, as 10^-p isn't held exactly (1e-5 is
                            // 1.0000000000000002e-5) and round(100000, -5) came out 99999.
                            let m = 10f64.powi(p.abs());
                            let r = if p >= 0 { (x * m).round() / m } else { (x / m).round() * m };
                            // So large it has no places to round: as it is.
                            let r = if r.is_finite() { r } else { x };
                            if p <= 0 { whole(r) } else { real(r) }
                        }
                        None => Value::Null,
                    },
                    _ => Value::Null,
                }
            }
            Func::Floor => n(0).map(|x| whole(x.floor())).unwrap_or(Value::Null),
            Func::Ceil => n(0).map(|x| whole(x.ceil())).unwrap_or(Value::Null),
            Func::Sqrt => return num_from(f64::sqrt, true, Fault::NegativeRoot),
            Func::Exp => return num1(f64::exp),
            Func::Ln => return num_from(f64::ln, false, Fault::Logarithm),
            Func::Log10 => return num_from(f64::log10, false, Fault::Logarithm),
            Func::Pi => Value::Float(std::f64::consts::PI),
            Func::Min | Func::Max => {
                let mut best: Option<(f64, Cow<'a, Value>)> = None;
                for a in args {
                    let v = read(a);
                    let Some(x) = number(&v) else { continue };
                    let better = match &best {
                        None => true,
                        Some((b, bv)) => {
                            // Whole numbers, as integers or as text, compare exactly: through
                            // f64, neighbours above 2^53 would be equal.
                            let whole = |v: &Value| match v {
                                Value::Int(i) => Some(*i),
                                Value::Text(t) => t.trim().parse::<i64>().ok(),
                                _ => None,
                            };
                            let ord = match (&*v, &**bv) {
                                _ if whole(&v).is_some() && whole(bv).is_some() => whole(&v).cmp(&whole(bv)),
                                (Value::Int(_), _) | (_, Value::Int(_)) => {
                                    v.partial_cmp(bv).unwrap_or_else(|| x.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal))
                                }
                                _ => x.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal),
                            };
                            (f == Func::Min && ord.is_lt()) || (f == Func::Max && ord.is_gt())
                        }
                    };
                    if better {
                        best = Some((x, v));
                    }
                }
                return best.map(|(_, v)| v).unwrap_or(Cow::Owned(Value::Null));
            }
            Func::Clamp => {
                // Each argument once: evaluated again, nested clamps would cost 2^depth.
                let (lo, x, hi) = (arg(0), arg(1), arg(2));
                match (number(&lo), number(&x), number(&hi)) {
                    (Some(l), Some(v), Some(h)) if l <= h => {
                        return if v < l {
                            lo
                        } else if v > h {
                            hi
                        } else {
                            x
                        };
                    }
                    (Some(_), Some(_), Some(_)) => self.fail(Fault::ClampBounds),
                    _ => Value::Null,
                }
            }
            Func::ScaleLinear | Func::ScaleExp => {
                let exponent = if f == Func::ScaleExp { n(5) } else { Some(1.0) };
                match (n(0), n(1), n(2), n(3), n(4), exponent) {
                    (Some(x), Some(d0), Some(d1), Some(r0), Some(r1), Some(e)) => {
                        let t = if d1 == d0 { if x <= d0 { 0.0 } else { 1.0 } } else { ((x - d0) / (d1 - d0)).clamp(0.0, 1.0) };
                        // As `0 ^ -1`: a negative exponent at the domain's start divides by zero.
                        if t == 0.0 && e < 0.0 {
                            return Cow::Owned(self.fail(Fault::DivisionByZero));
                        }
                        self.or_fail(checked(r0 + (r1 - r0) * t.powf(e)))
                    }
                    _ => Value::Null,
                }
            }
            Func::ToString => txt(0).map(text).unwrap_or(Value::Null),
            Func::ToInt => match &*arg(0) {
                Value::Int(i) => Value::Int(*i),
                v => number(v).map(|x| whole(x.trunc())).unwrap_or(Value::Null),
            },
            Func::ToReal => n(0).map(Value::Float).unwrap_or(Value::Null),
            Func::Length => txt(0).map(|s| Value::Int(s.chars().count() as i64)).unwrap_or(Value::Null),
            Func::Upper => return text1(str::to_uppercase),
            Func::Lower => return text1(str::to_lowercase),
            Func::Trim => return text1(|s| s.trim().to_string()),
            Func::Substr => match (txt(0), n(1)) {
                (Some(s), Some(start)) => {
                    let cs: Vec<char> = s.chars().collect();
                    let len = cs.len() as f64;
                    let from = if start > 0.0 {
                        start - 1.0
                    } else if start < 0.0 {
                        (len + start).max(0.0)
                    } else {
                        0.0
                    };
                    let to = match args.get(2).map(|_| n(2)) {
                        None => len,
                        Some(Some(l)) if l < 0.0 => len + l,
                        Some(Some(l)) => from + l,
                        Some(None) => return Cow::Owned(Value::Null),
                    };
                    let (from, to) = (from.clamp(0.0, len) as usize, to.clamp(0.0, len) as usize);
                    text(cs.get(from..to.max(from)).map(|c| c.iter().collect()).unwrap_or_default())
                }
                _ => Value::Null,
            },
            Func::Left | Func::Right => match (txt(0), n(1)) {
                (Some(s), Some(k)) => {
                    let cs: Vec<char> = s.chars().collect();
                    let k = k.clamp(0.0, cs.len() as f64) as usize;
                    let part = if f == Func::Left { cs.get(..k) } else { cs.get(cs.len() - k..) };
                    text(part.map(|c| c.iter().collect()).unwrap_or_default())
                }
                _ => Value::Null,
            },
            Func::Replace => match (txt(0), txt(1), txt(2)) {
                (Some(s), Some(from), Some(to)) => replace(&s, &from, &to),
                _ => Value::Null,
            },
            Func::Concat => {
                let mut s = String::new();
                for a in args {
                    let v = self.value(a);
                    if !v.is_null() && s.len() <= MAX_TEXT {
                        s.push_str(&v.to_string());
                    }
                }
                text(s)
            }
            Func::ColorRgb => match (n(0), n(1), n(2)) {
                (Some(r), Some(g), Some(b)) => Value::Text(format!("{},{},{}", channel(r), channel(g), channel(b))),
                _ => Value::Null,
            },
            Func::ColorRgba => match (n(0), n(1), n(2), n(3)) {
                (Some(r), Some(g), Some(b), Some(a)) => Value::Text(format!("{},{},{},{}", channel(r), channel(g), channel(b), channel(a))),
                _ => Value::Null,
            },
            // Parsed into variables, so never called.
            Func::Area | Func::Perimeter | Func::LineLength => Value::Null,
        })
    }
}

/// How many rows a cancellable query scan evaluates between looks at Cancel.
pub const CHECK_ROWS: usize = 256;

/// Rows matching the clause.
pub fn select(text: &str, ds: &Dataset) -> Result<Vec<usize>, String> {
    let e = parse(text, ds)?;
    Ok((0..ds.features.len()).filter(|r| eval(&e, ds, *r)).collect())
}

/// Rows matching a clause, with the syntax diagnostics of parse_with_diagnostics.
pub fn select_with_diagnostics(text: &str, ds: &Dataset) -> Result<Vec<usize>, String> {
    let e = parse_with_diagnostics(text, ds)?;
    Ok((0..ds.features.len()).filter(|r| eval(&e, ds, *r)).collect())
}

/// Rows matching a clause, with the syntax diagnostics of [`parse_with_diagnostics`], stopping on
/// Cancel ([`crate::progress::check`]) before scanning, during `$area` validation and every
/// [`CHECK_ROWS`] rows.
pub fn select_with_diagnostics_checked(text: &str, ds: &Dataset) -> Result<Vec<usize>, String> {
    crate::progress::check().map_err(|e| e.to_string())?;
    let e = parse_expression_inner(text, ds, true, true).map_err(ParseFailure::diagnostic)?;
    let mut rows = Vec::new();
    for r in 0..ds.features.len() {
        if r > 0 && r.is_multiple_of(CHECK_ROWS) {
            crate::progress::check().map_err(|e| e.to_string())?;
        }
        if eval(&e, ds, r) {
            rows.push(r);
        }
    }
    Ok(rows)
}

#[cfg(test)]
mod tests;
