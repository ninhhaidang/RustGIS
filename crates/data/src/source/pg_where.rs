//! A definition query as a PostgreSQL `WHERE` condition, for the part of the expression language
//! that means exactly the same there, so a server sends only the rows a layer shows (#4302).
//!
//! Exact means the condition is true, false or unknown (null) for every row just as the
//! expression is ([`crate::query::matches`]), including null and NaN values. What isn't exact is
//! left out: dates, yes/no fields, arithmetic, functions, variables, text ordering (RustGIS orders
//! text by its own case folding, a server by its collation) and text compared with text that isn't
//! ASCII. Text compares ignoring case as the expression does: the column's ASCII letters, and the
//! three other letters Unicode lowers to ASCII ([`fold_case`](crate::value::fold_case): the Kelvin
//! sign, the long s, and the I with a dot above, to `i` and a combining dot), are lowered by
//! `translate` and `replace`, which don't depend on the server's locale, and compared in the `C`
//! collation. NaN and the infinities in a float column take the answers the expression gives them.
//! Values the user gave are bound parameters, never spliced into the statement.
//!
//! A `LIKE` is sent but doesn't count as exact ([`Applied::Rechecked`]): the expression gives up
//! on one past its step limit ([`crate::query::MAX_LIKE_STEPS`]), calling it unknown, where the
//! server decides it. That needs a long text and a pattern of many `%`s, and can only let a row
//! through, which the layer's own filter then drops; but the server's count of rows is then not
//! quite of the layer's matches.
//!
//! MySQL and MariaDB ([`Dialect::Mysql`]) and SQL Server ([`Dialect::SqlServer`]) take the same
//! condition with their own SQL. Neither holds NaN or the infinities in a float column. Text is
//! lowered by nested `REPLACE`s compared in a binary collation, which don't depend on the
//! server's collation either, and compared byte for byte: as `BINARY` on MySQL, whose `=` would
//! otherwise ignore trailing spaces, and with a character after it on SQL Server, whose `=` ignores
//! them even so. MySQL's values are written into the statement (numbers RustGIS writes, text as
//! hexadecimal), as its reads go by the text protocol; SQL Server binds text and writes numbers.
//! SQL Server isn't sent a `LIKE`: its `_` counts a character past U+FFFF as two.

use crate::Value;
use crate::query::{Expr, Op};
use crate::source::Applied;

/// How a column of a source is compared on the server.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Column {
    /// SQL for the column's value as the source reads it.
    pub sql: String,
    pub kind: Kind,
}

/// What a column's values are read as.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Kind {
    /// Whole numbers (`int8`).
    Int,
    /// Floating point (`float8`).
    Float,
    /// Text; only on a server whose text is UTF-8, so the letters lowered can be written.
    Text,
}

/// A value bound to the condition.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Param {
    Int(i64),
    Float(f64),
    Text(String),
}

/// The SQL a condition is written in.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) enum Dialect {
    #[default]
    Postgres,
    /// MySQL 8 or MariaDB 10.2 and later.
    Mysql,
    SqlServer,
}

impl Dialect {
    /// The most values a condition binds or writes: a PostgreSQL statement takes at most 65,535
    /// parameters, and a read binds its box's four besides; SQL Server's at most 2,100. MySQL binds
    /// none (its values are written in): the limit keeps its statement to a size a server takes.
    fn max_params(self) -> usize {
        match self {
            Dialect::Postgres | Dialect::Mysql => 10_000,
            Dialect::SqlServer => 2_000,
        }
    }
}

/// How a parameter stands in the condition.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Role {
    /// A value compared with a column's.
    Value,
    /// A `LIKE` pattern.
    Pattern,
}

#[derive(Clone, Debug, PartialEq)]
enum Part {
    Sql(String),
    Param(usize, Role),
}

/// A condition and its parameters, which are numbered from where the statement places them.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Where {
    parts: Vec<Part>,
    pub params: Vec<Param>,
    /// It holds a `LIKE`, which the expression may give up on where the server doesn't.
    like: bool,
    dialect: Dialect,
}

impl Where {
    /// The condition, the parameters it binds ([`Self::bound`]) numbered from `first`: `$first`
    /// on PostgreSQL, `@Pfirst` on SQL Server.
    pub fn sql(&self, first: usize) -> String {
        let mut s = String::new();
        let mut bound = 0;
        for p in &self.parts {
            match p {
                Part::Sql(t) => s.push_str(t),
                Part::Param(i, role) => {
                    let Some(param) = self.params.get(*i) else { continue };
                    let n = first + bound;
                    if self.binds(param) {
                        bound += 1;
                    }
                    s.push_str(&self.dialect.value(param, *role, n));
                }
            }
        }
        s
    }

    /// The parameters the statement binds, in the order [`Self::sql`] numbers them: every one on
    /// PostgreSQL, the text on SQL Server, none on MySQL, which has them written in.
    pub fn bound(&self) -> Vec<&Param> {
        self.params.iter().filter(|p| self.binds(p)).collect()
    }

    fn binds(&self, p: &Param) -> bool {
        match self.dialect {
            Dialect::Postgres => true,
            Dialect::Mysql => false,
            Dialect::SqlServer => matches!(p, Param::Text(_)),
        }
    }

    fn push(&mut self, t: &str) {
        match self.parts.last_mut() {
            Some(Part::Sql(s)) => s.push_str(t),
            _ => self.parts.push(Part::Sql(t.to_string())),
        }
    }

    fn param(&mut self, p: Param) {
        self.role_param(p, Role::Value);
    }

    fn role_param(&mut self, p: Param, role: Role) {
        self.parts.push(Part::Param(self.params.len(), role));
        self.params.push(p);
    }

    /// An empty condition in `dialect`.
    fn new(dialect: Dialect) -> Where {
        Where { dialect, ..Where::default() }
    }

    /// Adds `other` after this condition, its parameters numbered after this one's.
    fn append(&mut self, other: Where) {
        let first = self.params.len();
        for p in other.parts {
            match p {
                Part::Sql(t) => self.push(&t),
                Part::Param(i, role) => self.parts.push(Part::Param(first + i, role)),
            }
        }
        self.params.extend(other.params);
        self.like |= other.like;
    }
}

/// The columns of a source's fields (`own`, compared on the server as `columns` says) for the
/// fields a query was parsed against: one of another name or type, or past the source's, isn't
/// compared.
pub(crate) fn matched(own: &[crate::Field], columns: &[Option<Column>], fields: &[crate::Field]) -> Vec<Option<Column>> {
    fields
        .iter()
        .enumerate()
        .map(|(i, f)| {
            let same = own.get(i).is_some_and(|g| g.name == f.name && g.ty == f.ty);
            columns.get(i).filter(|_| same).cloned().flatten()
        })
        .collect()
}

/// The condition for `expr` (parsed against fields whose columns are `columns`, `None` for one the
/// server can't compare) in `dialect`: every top-level AND-term that translates exactly, and how
/// much of `expr` that applies (every term with a `LIKE` among them is [`Applied::Rechecked`]). A
/// term past the dialect's most values is left to the layer. `None` when no term translates.
pub(crate) fn translate(expr: &Expr, columns: &[Option<Column>], dialect: Dialect) -> Option<(Where, Applied)> {
    let terms: Vec<&Expr> = match expr {
        Expr::And(terms) => terms.iter().collect(),
        e => vec![e],
    };
    let mut w = Where::new(dialect);
    let mut all = true;
    let mut any = false;
    for t in terms {
        let mut term = Where::new(dialect);
        if !cond(t, columns, &mut term) || w.params.len() + term.params.len() > dialect.max_params() {
            all = false;
            continue;
        }
        if any {
            w.push(" AND ");
        }
        w.append(term);
        any = true;
    }
    let applied = match (all, w.like) {
        (false, _) => Applied::Part,
        (true, true) => Applied::Rechecked,
        (true, false) => Applied::Exactly,
    };
    any.then_some((w, applied))
}

/// Writes `e` as a condition, or returns false, leaving what it wrote for the caller to drop.
fn cond(e: &Expr, cols: &[Option<Column>], w: &mut Where) -> bool {
    match e {
        Expr::And(terms) | Expr::Or(terms) => {
            let join = if matches!(e, Expr::And(_)) { " AND " } else { " OR " };
            if terms.is_empty() {
                return false;
            }
            w.push("(");
            for (i, t) in terms.iter().enumerate() {
                if i > 0 {
                    w.push(join);
                }
                if !cond(t, cols, w) {
                    return false;
                }
            }
            w.push(")");
            true
        }
        Expr::Not(a) => {
            w.push("(NOT ");
            let ok = cond(a, cols, w);
            w.push(")");
            ok
        }
        Expr::Cmp { field, op, lit } => compare(column(cols, *field), *op, lit, w),
        Expr::Compare(op, l, r) => match (l.as_ref(), r.as_ref()) {
            (Expr::Field(f), Expr::Lit(v)) => compare(column(cols, *f), *op, v, w),
            (Expr::Lit(v), Expr::Field(f)) => compare(column(cols, *f), flipped(*op), v, w),
            _ => false,
        },
        Expr::IsNull { field, negate } => is_null(column(cols, *field), *negate, w),
        Expr::IsNullExpr { e, negate } => match e.as_ref() {
            Expr::Field(f) => is_null(column(cols, *f), *negate, w),
            _ => false,
        },
        Expr::In { field, values, negate } => in_list(column(cols, *field), values, *negate, w),
        Expr::Like { field, pattern, negate } => {
            let dialect = w.dialect;
            // A backslash is a character in the expression's LIKE: PostgreSQL is told so
            // (`ESCAPE ''`); MySQL, whose escape it is, isn't sent one.
            let sent = |p: &&[u8]| !p.contains(&0) && (dialect != Dialect::Mysql || !p.contains(&b'\\'));
            let (Some(c), Some(p)) = (column(cols, *field).filter(|c| c.kind == Kind::Text), pattern.ascii_lowered().filter(sent)) else {
                return false;
            };
            if dialect == Dialect::SqlServer {
                return false;
            }
            w.push(&format!("({} {}LIKE ", lowered(dialect, &c.sql), if *negate { "NOT " } else { "" }));
            w.role_param(Param::Text(String::from_utf8_lossy(p).into_owned()), Role::Pattern);
            w.push(if dialect == Dialect::Postgres { " ESCAPE '')" } else { ")" });
            w.like = true;
            true
        }
        Expr::Between { e, lo, hi, negate } => {
            let (Expr::Field(f), Expr::Lit(lo), Expr::Lit(hi)) = (e.as_ref(), lo.as_ref(), hi.as_ref()) else {
                return false;
            };
            let c = column(cols, *f).filter(|c| c.kind != Kind::Text);
            w.push(if *negate { "(NOT (" } else { "(" });
            let ok = compare(c, Op::Ge, lo, w) && {
                w.push(" AND ");
                compare(c, Op::Le, hi, w)
            };
            w.push(if *negate { "))" } else { ")" });
            ok
        }
        _ => false,
    }
}

fn column(cols: &[Option<Column>], field: usize) -> Option<&Column> {
    cols.get(field).and_then(Option::as_ref)
}

/// `a op b` as `b op' a`.
fn flipped(op: Op) -> Op {
    match op {
        Op::Lt => Op::Gt,
        Op::Le => Op::Ge,
        Op::Gt => Op::Lt,
        Op::Ge => Op::Le,
        o => o,
    }
}

fn symbol(op: Op) -> &'static str {
    match op {
        Op::Eq => "=",
        Op::Ne => "<>",
        Op::Lt => "<",
        Op::Le => "<=",
        Op::Gt => ">",
        Op::Ge => ">=",
    }
}

/// The most values of a list of text sent to SQL Server ([`in_list`]).
const SQL_SERVER_TEXT_LIST: usize = 10;

/// The largest whole number a float holds exactly along with every smaller one: 2^53.
const EXACT_FLOAT_INT: i64 = 1 << 53;

/// The literal as a parameter compared with a column of `kind` exactly as the expression compares
/// it with the column's values; `None` when no parameter would. A float too small to be normal is
/// sent only to PostgreSQL: another server may read it as zero.
fn literal(dialect: Dialect, kind: Kind, v: &Value) -> Option<Param> {
    match (kind, v) {
        (Kind::Float, Value::Float(x)) if dialect != Dialect::Postgres && *x != 0.0 && x.abs() < f64::MIN_POSITIVE => None,
        (Kind::Int, Value::Int(i)) => Some(Param::Int(*i)),
        // A whole float compares with whole numbers as that integer; 2^63 itself doesn't fit.
        (Kind::Int, Value::Float(x)) if x.is_finite() && x.fract() == 0.0 && *x >= i64::MIN as f64 && *x < i64::MAX as f64 => {
            Some(Param::Int(*x as i64))
        }
        (Kind::Float, Value::Float(x)) if x.is_finite() => Some(Param::Float(*x)),
        // Exact as a float only up to 2^53: past it the server would round the integer.
        (Kind::Float, Value::Int(i)) if i.unsigned_abs() <= EXACT_FLOAT_INT.unsigned_abs() => Some(Param::Float(*i as f64)),
        // A server's text can't hold a NUL.
        (Kind::Text, Value::Text(t)) if t.is_ascii() && !t.contains('\0') => Some(Param::Text(t.to_ascii_lowercase())),
        _ => None,
    }
}

fn compare(c: Option<&Column>, op: Op, lit: &Value, w: &mut Where) -> bool {
    let Some(c) = c else { return false };
    // Text is compared only for (in)equality: the expression orders it by its own folding.
    if c.kind == Kind::Text && !matches!(op, Op::Eq | Op::Ne) {
        return false;
    }
    let Some(p) = literal(w.dialect, c.kind, lit) else { return false };
    // Only PostgreSQL holds NaN and the infinities in a float column.
    if c.kind == Kind::Float && w.dialect == Dialect::Postgres {
        // The expression compares NaN and the infinities with a number as text ("NaN" > "1",
        // "-inf" > "-5"), which no operator of the server does: their answers, worked out here by
        // the expression's own comparison, are written in.
        w.push("(CASE");
        for (sql, x) in [("NaN", f64::NAN), ("Infinity", f64::INFINITY), ("-Infinity", f64::NEG_INFINITY)] {
            let answer = match crate::query::compare(&Value::Float(x), op, lit) {
                Some(true) => "TRUE",
                Some(false) => "FALSE",
                None => "NULL",
            };
            w.push(&format!(" WHEN {} = '{sql}'::float8 THEN {answer}", c.sql));
        }
        w.push(&format!(" ELSE {} {} ", c.sql, symbol(op)));
        w.param(p);
        w.push(" END)");
        return true;
    }
    let lhs = if c.kind == Kind::Text { compared_text(w.dialect, &c.sql) } else { c.sql.clone() };
    w.push(&format!("({lhs} {} ", symbol(op)));
    w.param(p);
    w.push(")");
    true
}

fn is_null(c: Option<&Column>, negate: bool, w: &mut Where) -> bool {
    let Some(c) = c else { return false };
    w.push(&format!("({} IS {}NULL)", c.sql, if negate { "NOT " } else { "" }));
    true
}

fn in_list(c: Option<&Column>, values: &[Value], negate: bool, w: &mut Where) -> bool {
    let Some(c) = c else { return false };
    // Nulls in the list match nothing in the expression (`x IN (1, NULL)` is false, not unknown,
    // where 1 isn't x), so they are left out; a list of only nulls isn't sent.
    let values: Vec<&Value> = values.iter().filter(|v| !v.is_null()).collect();
    if values.is_empty() {
        return false;
    }
    if c.kind == Kind::Float && w.dialect == Dialect::Postgres {
        // Each value compared as `=` compares it, with the expression's answers for NaN and the
        // infinities (an infinity equals 1e308 there, both written "inf").
        w.push(if negate { "(NOT (" } else { "(" });
        for (i, v) in values.into_iter().enumerate() {
            if i > 0 {
                w.push(" OR ");
            }
            if !compare(Some(c), Op::Eq, v, w) {
                return false;
            }
        }
        w.push(if negate { "))" } else { ")" });
        return true;
    }
    // SQL Server expands `IN` into one `=` per value, each against the lowered column (29 nested
    // replacements), which it may work out again for each: at most 10 values, 290 `REPLACE`s of
    // a row's text, a cost below reading the row; a longer list of text is left to the layer.
    if c.kind == Kind::Text && w.dialect == Dialect::SqlServer && values.len() > SQL_SERVER_TEXT_LIST {
        return false;
    }
    let params: Option<Vec<Param>> = values.into_iter().map(|v| literal(w.dialect, c.kind, v)).collect();
    let Some(params) = params else { return false };
    let lhs = if c.kind == Kind::Text { compared_text(w.dialect, &c.sql) } else { c.sql.clone() };
    w.push(&format!("({lhs} {}IN (", if negate { "NOT " } else { "" }));
    for (i, p) in params.into_iter().enumerate() {
        if i > 0 {
            w.push(", ");
        }
        w.param(p);
    }
    w.push("))");
    true
}

/// The letters lowered besides `A`–`Z`, which the expression's folding lowers to ASCII: `İ` (to
/// `i` and U+0307, two characters, as `LIKE`'s `_` counts them), the Kelvin sign and the long s.
const FOLDED: [(char, &str); 3] = [('\u{130}', "i\u{307}"), ('\u{212A}', "k"), ('\u{17F}', "s")];

/// A text column lowered as the expression folds it, wherever the result can equal ASCII: ASCII
/// letters and [`FOLDED`]. On PostgreSQL by `translate` and `replace` compared in the `C`
/// collation; on MySQL and SQL Server by nested `REPLACE`s in a binary collation, each of their
/// non-ASCII letters written as code (hexadecimal, `NCHAR`) so the statement is ASCII.
fn lowered(dialect: Dialect, sql: &str) -> String {
    match dialect {
        Dialect::Postgres => format!(
            "translate(replace({sql}, '\u{130}', 'i\u{307}'), 'ABCDEFGHIJKLMNOPQRSTUVWXYZ\u{212A}\u{17F}', 'abcdefghijklmnopqrstuvwxyzks') COLLATE \"C\""
        ),
        Dialect::Mysql => {
            let text = |t: &str| format!("CONVERT(X'{}' USING utf8mb4)", hex(t));
            let mut s = format!("(CONVERT({sql} USING utf8mb4) COLLATE utf8mb4_bin)");
            for (from, to) in FOLDED {
                s = format!("REPLACE({s}, {}, {})", text(&from.to_string()), text(to));
            }
            for c in 'A'..='Z' {
                s = format!("REPLACE({s}, '{c}', '{}')", c.to_ascii_lowercase());
            }
            s
        }
        Dialect::SqlServer => {
            let text = |t: &str| t.chars().map(|c| format!("NCHAR({})", u32::from(c))).collect::<Vec<_>>().join(" + ");
            let mut s = format!("({sql} COLLATE Latin1_General_BIN2)");
            for (from, to) in FOLDED {
                s = format!("REPLACE({s}, {}, {})", text(&from.to_string()), text(to));
            }
            for c in 'A'..='Z' {
                s = format!("REPLACE({s}, N'{c}', N'{}')", c.to_ascii_lowercase());
            }
            s
        }
    }
}

/// A text column as `=` and `IN` compare it with a value: [`lowered`], and byte for byte where the
/// server's `=` ignores trailing spaces (as `BINARY` on MySQL; with a `.` after it on SQL Server,
/// whose values get one too, [`Dialect::value`]).
fn compared_text(dialect: Dialect, sql: &str) -> String {
    let low = lowered(dialect, sql);
    match dialect {
        Dialect::Postgres => low,
        Dialect::Mysql => format!("CAST({low} AS BINARY)"),
        Dialect::SqlServer => format!("({low} + N'.')"),
    }
}

/// UTF-8 bytes as hexadecimal digits.
fn hex(t: &str) -> String {
    t.bytes().map(|b| format!("{b:02X}")).collect()
}

impl Dialect {
    /// A parameter as the statement has it, `n` its number among those bound.
    fn value(self, p: &Param, role: Role, n: usize) -> String {
        match (self, p) {
            (Dialect::Postgres, Param::Int(_)) => format!("${n}::int8"),
            (Dialect::Postgres, Param::Float(_)) => format!("${n}::float8"),
            (Dialect::Postgres, Param::Text(_)) => format!("${n}::text"),
            // Numbers RustGIS writes; a float with an exponent, so MySQL and SQL Server read it as
            // a float (`1.5e0`), in as many digits as give it back exactly.
            (_, Param::Int(i)) => i.to_string(),
            (_, Param::Float(x)) => format!("{x:e}"),
            (Dialect::Mysql, Param::Text(t)) => match role {
                Role::Value => format!("X'{}'", hex(t)),
                Role::Pattern => format!("(CONVERT(X'{}' USING utf8mb4) COLLATE utf8mb4_bin)", hex(t)),
            },
            // As `NVARCHAR(MAX)`: a text of 4,000 characters is bound as `NVARCHAR(4000)`, which
            // would cut the `.` off.
            (Dialect::SqlServer, Param::Text(_)) => format!("(CAST(@P{n} AS NVARCHAR(MAX)) + N'.')"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Dataset, Field, FieldType, GeometryType};

    fn cols() -> Vec<Option<Column>> {
        vec![
            Some(Column { sql: "\"week\"".into(), kind: Kind::Int }),
            Some(Column { sql: "\"area\"::float8".into(), kind: Kind::Float }),
            Some(Column { sql: "\"site\"::text".into(), kind: Kind::Text }),
            None,
        ]
    }

    fn ds() -> Dataset {
        Dataset::new(
            "t",
            GeometryType::Point,
            vec![
                Field::new("week", FieldType::Integer),
                Field::new("area", FieldType::Double),
                Field::new("site", FieldType::Text),
                Field::new("seen", FieldType::Date),
            ],
        )
    }

    fn sql(text: &str) -> Option<(String, Vec<Param>, bool)> {
        let e = crate::query::parse(text, &ds()).unwrap();
        translate(&e, &cols(), Dialect::Postgres).map(|(w, applied)| (w.sql(5), w.params, applied == Applied::Exactly))
    }

    const LOW: &str = "translate(replace(\"site\"::text, '\u{130}', 'i\u{307}'), 'ABCDEFGHIJKLMNOPQRSTUVWXYZ\u{212A}\u{17F}', 'abcdefghijklmnopqrstuvwxyzks') COLLATE \"C\"";

    #[test]
    fn numbers_compare_with_bound_values() {
        assert_eq!(sql("week = 49"), Some(("(\"week\" = $5::int8)".into(), vec![Param::Int(49)], true)));
        assert_eq!(sql("49 < week"), Some(("(\"week\" > $5::int8)".into(), vec![Param::Int(49)], true)));
        assert_eq!(sql("week >= 2.0"), Some(("(\"week\" >= $5::int8)".into(), vec![Param::Int(2)], true)));
        // NaN and the infinities take the answers the expression gives them, compared as text.
        let a = "\"area\"::float8";
        assert_eq!(
            sql("area > -5"),
            Some((
                format!(
                    "(CASE WHEN {a} = 'NaN'::float8 THEN TRUE WHEN {a} = 'Infinity'::float8 THEN TRUE \
                     WHEN {a} = '-Infinity'::float8 THEN TRUE ELSE {a} > $5::float8 END)"
                ),
                vec![Param::Float(-5.0)],
                true
            ))
        );
        assert!(sql("area < 3").unwrap().0.contains("'-Infinity'::float8 THEN TRUE ELSE"));
        assert_eq!(
            sql("week BETWEEN 1 AND 4"),
            Some(("((\"week\" >= $5::int8) AND (\"week\" <= $6::int8))".into(), vec![Param::Int(1), Param::Int(4)], true))
        );
        assert_eq!(
            sql("week NOT IN (1, NULL, 3)"),
            Some(("(\"week\" NOT IN ($5::int8, $6::int8))".into(), vec![Param::Int(1), Param::Int(3)], true))
        );
        assert_eq!(sql("area IS NULL"), Some(("(\"area\"::float8 IS NULL)".into(), vec![], true)));
        // A float column's list: each value as `=` compares it, so an infinity equals 1e308 as the
        // expression has it.
        let (text, params, all) = sql("area NOT IN (1e308, NULL, 2)").unwrap();
        assert_eq!((params, all), (vec![Param::Float(1e308), Param::Float(2.0)], true));
        assert!(text.starts_with("(NOT ((CASE") && text.contains(" END) OR (CASE") && text.ends_with("$6::float8 END)))"), "{text}");
        assert!(text.contains("'Infinity'::float8 THEN TRUE WHEN"), "{text}");
    }

    #[test]
    fn logic_keeps_its_shape() {
        assert_eq!(
            sql("NOT (week = 1 OR week IS NOT NULL)"),
            Some(("(NOT ((\"week\" = $5::int8) OR (\"week\" IS NOT NULL)))".into(), vec![Param::Int(1)], true))
        );
    }

    #[test]
    fn text_is_lowered_and_bound() {
        let quoted = "it's'; DROP TABLE t; --";
        assert_eq!(
            sql(&format!("site = '{}'", quoted.replace('\'', "''"))),
            Some((format!("({LOW} = $5::text)"), vec![Param::Text(quoted.to_ascii_lowercase())], true))
        );
        assert_eq!(sql("site = 'North'").unwrap().1, vec![Param::Text("north".into())]);
        // Sent, but not counted as all of the query: the expression may give up on a LIKE.
        assert_eq!(
            sql("site NOT LIKE 'N\\_%'"),
            Some((format!("({LOW} NOT LIKE $5::text ESCAPE '')"), vec![Param::Text("n\\_%".into())], false))
        );
        assert!(!sql("week = 1 AND (site LIKE 'a%' OR week = 2)").unwrap().2);
        // Every term sent with a LIKE among them is rechecked by the layer; a term left out is part.
        let applied = |text: &str| translate(&crate::query::parse(text, &ds()).unwrap(), &cols(), Dialect::Postgres).map(|(_, a)| a);
        assert_eq!(applied("week = 1 AND site LIKE 'a%'"), Some(Applied::Rechecked));
        assert_eq!(applied("upper(site) = 'A' AND site LIKE 'a%'"), Some(Applied::Part));
        assert_eq!(applied("week = 1"), Some(Applied::Exactly));
        assert_eq!(sql("site IN ('A', 'b')").unwrap().1, vec![Param::Text("a".into()), Param::Text("b".into())]);
    }

    #[test]
    fn what_isnt_exact_stays_local() {
        for text in [
            "site < 'M'",
            "site = 'München'",
            "site LIKE 'Mü%'",
            "site = 3",
            "week = 'x'",
            "week = 2.5",
            "area = 9007199254740993",
            "week + 1 = 3",
            "upper(site) = 'A'",
            "@row_number = 1",
            "seen IS NULL",
            "week IN (NULL)",
            "week = 1 OR seen IS NULL",
        ] {
            assert_eq!(sql(text), None, "{text}");
        }
        // A list past the parameters a statement can bind stays local, the terms before it sent.
        // Built directly: the parser's length limit refuses one this long as text.
        let list = |n: usize| Expr::In { field: 0, values: (0..n as i64).map(Value::Int).collect(), negate: false };
        let sent =
            |e: &Expr| translate(e, &cols(), Dialect::Postgres).map(|(w, applied)| (w.sql(5), w.params, applied == Applied::Exactly));
        assert_eq!(sent(&list(Dialect::Postgres.max_params() + 1)), None);
        let first = crate::query::parse("week = 1", &ds()).unwrap();
        assert_eq!(
            sent(&Expr::And(vec![first, list(Dialect::Postgres.max_params() + 1)])),
            Some(("(\"week\" = $5::int8)".into(), vec![Param::Int(1)], false))
        );
        assert_eq!(
            sent(&list(Dialect::Postgres.max_params())).map(|(_, p, all)| (p.len(), all)),
            Some((Dialect::Postgres.max_params(), true))
        );
        // The terms that translate are sent; the rest of the query stays to be applied.
        assert_eq!(sql("week = 49 AND upper(site) = 'A'"), Some(("(\"week\" = $5::int8)".into(), vec![Param::Int(49)], false)));
        assert_eq!(
            sql("upper(site) = 'A' AND week = 49 AND week <= 1"),
            Some(("(\"week\" = $5::int8) AND (\"week\" <= $6::int8)".into(), vec![Param::Int(49), Param::Int(1)], false))
        );
    }

    /// The letters [`lowered`] lowers past ASCII are all those Unicode folds into ASCII: any other
    /// character folds only to characters that aren't ASCII, so it never equals or matches ASCII.
    #[test]
    fn only_these_letters_fold_into_ascii() {
        for c in (0x80..=0x10FFFFu32).filter_map(char::from_u32) {
            let folded: String = crate::value::fold_case(c).collect();
            match c {
                '\u{212A}' => assert_eq!(folded, "k"),
                '\u{17F}' => assert_eq!(folded, "s"),
                '\u{130}' => assert_eq!(folded, "i\u{307}"),
                _ => assert!(folded.chars().all(|f| !f.is_ascii()) && folded.chars().count() == 1, "{c:?} folds to {folded:?}"),
            }
        }
    }

    fn sent_in(dialect: Dialect, text: &str) -> Option<(String, Vec<Param>, Applied)> {
        let cols: Vec<Option<Column>> = match dialect {
            Dialect::Mysql => vec![
                Some(Column { sql: "`week`".into(), kind: Kind::Int }),
                Some(Column { sql: "(CAST(`area` AS CHAR) + 0e0)".into(), kind: Kind::Float }),
                Some(Column { sql: "CAST(`site` AS CHAR)".into(), kind: Kind::Text }),
                None,
            ],
            _ => vec![
                Some(Column { sql: "CAST(t.[week] AS BIGINT)".into(), kind: Kind::Int }),
                Some(Column { sql: "CAST(t.[area] AS FLOAT)".into(), kind: Kind::Float }),
                Some(Column { sql: "CAST(t.[site] AS NVARCHAR(MAX))".into(), kind: Kind::Text }),
                None,
            ],
        };
        let e = crate::query::parse(text, &ds()).unwrap();
        translate(&e, &cols, dialect).map(|(w, applied)| (w.sql(3), w.bound().into_iter().cloned().collect(), applied))
    }

    /// MySQL has its values written in, numbers as numbers and text as hexadecimal, its text
    /// lowered by `REPLACE`s and compared as bytes; a float column has no NaN to answer for.
    #[test]
    fn mysql_writes_its_values_in() {
        let (sql, bound, applied) = sent_in(Dialect::Mysql, "week = 49 AND area > -5 AND area IN (1.5, 2)").unwrap();
        assert_eq!(sql, "(`week` = 49) AND ((CAST(`area` AS CHAR) + 0e0) > -5e0) AND ((CAST(`area` AS CHAR) + 0e0) IN (1.5e0, 2e0))");
        assert!(bound.is_empty());
        assert_eq!(applied, Applied::Exactly);
        let (sql, bound, _) = sent_in(Dialect::Mysql, "site IN ('North', 'a''b')").unwrap();
        let low = lowered(Dialect::Mysql, "CAST(`site` AS CHAR)");
        assert_eq!(sql, format!("(CAST({low} AS BINARY) IN (X'6E6F727468', X'612762'))"));
        assert!(bound.is_empty() && sql.is_ascii(), "{sql}");
        // Every letter folded, the three past ASCII in hexadecimal UTF-8.
        for part in [
            "X'C4B0' USING utf8mb4), CONVERT(X'69CC87'",
            "X'E284AA' USING utf8mb4), CONVERT(X'6B'",
            "X'C5BF' USING utf8mb4), CONVERT(X'73'",
            "'A', 'a'",
            "'Z', 'z'",
        ] {
            assert!(low.contains(part), "{part}: {low}");
        }
        assert!(
            low.starts_with(&"REPLACE(".repeat(29)) && low.contains("(CONVERT(CAST(`site` AS CHAR) USING utf8mb4) COLLATE utf8mb4_bin)"),
            "{low}"
        );
        // A LIKE compares characters in a binary collation; one with a backslash, MySQL's escape,
        // stays local.
        let (sql, _, applied) = sent_in(Dialect::Mysql, "site LIKE 'No%'").unwrap();
        assert_eq!(sql, format!("({low} LIKE (CONVERT(X'6E6F25' USING utf8mb4) COLLATE utf8mb4_bin))"));
        assert_eq!(applied, Applied::Rechecked);
        assert_eq!(sent_in(Dialect::Mysql, "site LIKE 'a\\b'"), None);
    }

    /// SQL Server binds text, numbered after the statement's own, with a `.` after it so trailing
    /// spaces count, and writes numbers in; a LIKE stays local, as does a list past its 2,100
    /// parameters.
    #[test]
    fn sql_server_binds_its_text() {
        let (sql, bound, applied) = sent_in(Dialect::SqlServer, "week IN (1, 2) AND site = 'North' AND site <> 'x' AND area <= 2").unwrap();
        let low = lowered(Dialect::SqlServer, "CAST(t.[site] AS NVARCHAR(MAX))");
        assert_eq!(
            sql,
            format!(
                "(CAST(t.[week] AS BIGINT) IN (1, 2)) AND (({low} + N'.') = (CAST(@P3 AS NVARCHAR(MAX)) + N'.')) AND (({low} + N'.') <> (CAST(@P4 AS NVARCHAR(MAX)) + N'.')) \
                 AND (CAST(t.[area] AS FLOAT) <= 2e0)"
            )
        );
        assert_eq!(bound, [Param::Text("north".into()), Param::Text("x".into())]);
        assert_eq!(applied, Applied::Exactly);
        assert!(
            sql.is_ascii()
                && low.contains(
                    "REPLACE((CAST(t.[site] AS NVARCHAR(MAX)) COLLATE Latin1_General_BIN2), NCHAR(304), NCHAR(105) + NCHAR(775))"
                ),
            "{low}"
        );
        assert_eq!(sent_in(Dialect::SqlServer, "site LIKE 'No%'"), None);
        assert_eq!(sent_in(Dialect::SqlServer, "week = 1 AND site LIKE 'No%'").map(|(_, _, a)| a), Some(Applied::Part));
        let list = |n: usize, v: fn(usize) -> Value| Expr::In { field: 0, values: (0..n).map(v).collect(), negate: false };
        let (int, text) = (|i: usize| Value::Int(i as i64), |i: usize| Value::Text(i.to_string()));
        let cols = |kind| vec![Some(Column { sql: "c".into(), kind })];
        assert!(translate(&list(2_000, int), &cols(Kind::Int), Dialect::SqlServer).is_some());
        assert!(translate(&list(2_001, int), &cols(Kind::Int), Dialect::SqlServer).is_none());
        assert!(translate(&list(10, text), &cols(Kind::Text), Dialect::SqlServer).is_some());
        assert!(translate(&list(11, text), &cols(Kind::Text), Dialect::SqlServer).is_none());
    }

    /// A float too small to be normal is sent only to PostgreSQL, which reads it as it is.
    #[test]
    fn a_float_too_small_to_be_normal_stays_with_the_layer() {
        for dialect in [Dialect::Mysql, Dialect::SqlServer] {
            assert_eq!(sent_in(dialect, "area <> 1e-310"), None, "{dialect:?}");
            assert!(sent_in(dialect, "area <> 1e-300").is_some(), "{dialect:?}");
        }
        assert!(sent_in(Dialect::Postgres, "area <> 1e-310").is_some());
    }
}
