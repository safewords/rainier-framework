//! Composable query scopes — [`Criteria`].
//!
//! A repository method cannot take "the filters" as an argument unless filters
//! are a *value*. `Criteria` is that value: it records predicates, joins,
//! ordering and paging, and [`statement`](crate::statement) replays them into
//! SQL at execution time.
//!
//! Making the filters data rather than a partially-applied builder buys three
//! things: a scope can be named and reused, two scopes can be merged by code
//! that owns neither, and [`Repository`](crate::Repository) stays `dyn`-safe
//! because its methods take one concrete parameter instead of a closure.
//!
//! ```
//! # use rainier_database::Criteria;
//! let published = Criteria::new().where_eq("published", true);
//! let newest = Criteria::new().order_by_desc("created_at").limit(10);
//!
//! let front_page = published.merge(newest);
//! assert_eq!(front_page.limit_value(), Some(10));
//! ```
//!
//! One filter a criteria does **not** have to record is the soft-delete one: if
//! the model marks a tombstone column, every read built from a criteria appends
//! `deleted_at IS NULL` by itself. [`with_trashed`](Criteria::with_trashed) and
//! [`only_trashed`](Criteria::only_trashed) are how a query that means to see
//! deleted rows says so, and [`trash_scope`](Criteria::trash_scope) reads back
//! which of the three it is.
//!
//! Reads only. The `UPDATE` and `DELETE` builders share this module's `WHERE`
//! construction and are deliberately left unscoped, which is what makes a bulk
//! tombstone or restore expressible at all — see [`rainier_orm::trash`].

use rainier_orm::sea_query::ExprTrait as _;
use rainier_orm::sea_query::{ColumnRef, Expr, Func, SimpleExpr, Value};
use rainier_orm::ColumnType;
use rainier_orm::TrashScope;

use crate::expression::{Expression, Predicate};

/// One recorded predicate.
#[derive(Debug, Clone)]
pub enum Constraint {
    /// `LOWER(column) = LOWER(value)`.
    EqCi(String, Value),
    /// `column = value`.
    Eq(String, Value),
    /// `column <> value`.
    Ne(String, Value),
    /// `column > value`.
    Gt(String, Value),
    /// `column >= value`.
    Gte(String, Value),
    /// `column < value`.
    Lt(String, Value),
    /// `column <= value`.
    Lte(String, Value),
    /// `column LIKE pattern`.
    Like(String, String),
    /// `column NOT LIKE pattern`.
    NotLike(String, String),
    /// `column IN (values)`.
    In(String, Vec<Value>),
    /// `column NOT IN (values)`.
    NotIn(String, Vec<Value>),
    /// `column IS NULL`.
    Null(String),
    /// `column IS NOT NULL`.
    NotNull(String),
}

impl Constraint {
    /// The column this constraint applies to.
    #[must_use]
    pub fn column(&self) -> &str {
        match self {
            Constraint::EqCi(column, _)
            | Constraint::Eq(column, _)
            | Constraint::Ne(column, _)
            | Constraint::Gt(column, _)
            | Constraint::Gte(column, _)
            | Constraint::Lt(column, _)
            | Constraint::Lte(column, _)
            | Constraint::Like(column, _)
            | Constraint::NotLike(column, _)
            | Constraint::In(column, _)
            | Constraint::NotIn(column, _)
            | Constraint::Null(column)
            | Constraint::NotNull(column) => column,
        }
    }

    /// The `(column, value)` pair if this is an equality, else `None`.
    ///
    /// Shard routing keys off equalities specifically: `user_id = 42` names one
    /// shard, whereas `user_id > 42` could span all of them.
    #[must_use]
    pub fn as_equality(&self) -> Option<(&str, &Value)> {
        match self {
            Constraint::Eq(column, value) => Some((column, value)),
            _ => None,
        }
    }

    /// Render as a `sea_query` expression against an already-resolved column.
    #[must_use]
    pub fn to_expr(&self, column: ColumnRef) -> SimpleExpr {
        let expr = Expr::col(column);
        match self {
            Constraint::Eq(_, value) => expr.eq(value.clone()),
            Constraint::Ne(_, value) => expr.ne(value.clone()),
            Constraint::Gt(_, value) => expr.gt(value.clone()),
            Constraint::Gte(_, value) => expr.gte(value.clone()),
            Constraint::Lt(_, value) => expr.lt(value.clone()),
            Constraint::Lte(_, value) => expr.lte(value.clone()),
            Constraint::Like(_, pattern) => expr.like(pattern.as_str()),
            Constraint::NotLike(_, pattern) => expr.not_like(pattern.as_str()),
            Constraint::In(_, values) => expr.is_in(values.clone()),
            Constraint::NotIn(_, values) => expr.is_not_in(values.clone()),
            // `LOWER(col) = LOWER(?)`, which is the same in every dialect —
            // unlike a date part, this needs no per-dialect branch.
            Constraint::EqCi(_, value) => SimpleExpr::FunctionCall(Func::lower(expr))
                .eq(SimpleExpr::FunctionCall(Func::lower(Expr::val(value.clone())))),
            Constraint::Null(_) => expr.is_null(),
            Constraint::NotNull(_) => expr.is_not_null(),
        }
    }
}

/// A part of a date, extracted in whatever way the dialect spells it.
///
/// The spelling is the whole reason this exists as a value rather than a
/// string: MySQL writes `MONTH(x)`, SQLite `CAST(strftime('%m', x) AS INTEGER)`
/// and Postgres `EXTRACT(MONTH FROM x)`. An application that writes one of
/// those by hand works on one dialect and fails on the others — including on
/// the SQLite its own test suite runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DatePart {
    /// The calendar year.
    Year,
    /// The month, 1–12.
    Month,
    /// The day of the month.
    Day,
}

/// Something a query can select or group by that is not simply a column.
///
/// Enough to express the aggregate reporting queries that would otherwise be
/// written as raw SQL — which is the point: raw SQL in a handler is a query
/// nothing can check, and it silently picks a dialect.
#[derive(Debug, Clone, PartialEq)]
pub enum Projection {
    /// A plain column.
    Column(String),
    /// Part of a date column, extracted per dialect.
    DatePart(DatePart, String),
    /// A timestamp truncated to its calendar date, per dialect.
    ///
    /// Distinct from [`Projection::DatePart`] with [`DatePart::Day`], and the
    /// difference matters: a day-of-month is 1–31, so grouping by it collapses
    /// the same day of different months into one bucket. A daily revenue chart
    /// grouped that way silently adds January to February.
    DateOf(String),
    /// `COUNT(*)`.
    CountAll,
    /// `COUNT(column)` — nulls excluded, as SQL defines it.
    Count(String),
    /// `SUM(column)`.
    Sum(String),
    /// `MIN(column)` / `MAX(column)` / `AVG(column)`.
    Min(String),
    /// See [`Projection::Min`].
    Max(String),
    /// See [`Projection::Min`].
    Avg(String),
    /// `SUM(CASE WHEN column IN (values) THEN 1 ELSE 0 END)` — counting the
    /// rows in a group that match, which is the shape every "how many of these
    /// were resolved" report needs.
    CountWhenIn(String, Vec<Value>),
    /// An aggregate over an [`Operand`] rather than a bare column, so a total
    /// can be `SUM(size * views)` and not only `SUM(size)`.
    ///
    /// The single-column variants above stay: they are what most callers want
    /// and they read better than `Aggregate(AggregateFn::Sum,
    /// Operand::column("x"))` for the same thing.
    Aggregate(AggregateFn, Operand),
    /// Any [`Expression`] — a function, a `CASE`, a cast, a window, an
    /// aggregate over any of those. The general form of every variant above;
    /// see [`crate::expression`].
    Expression(Box<Expression>),
}

impl From<Expression> for Projection {
    fn from(expression: Expression) -> Self {
        Projection::Expression(Box::new(expression))
    }
}

/// An arithmetic operator between two [`Operand`]s.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Operator {
    /// `a + b`.
    Add,
    /// `a - b`.
    Subtract,
    /// `a * b`.
    Multiply,
    /// `a / b`. Division by zero is the dialect's business, not this type's:
    /// MySQL and Postgres answer `NULL`, SQLite answers `NULL`, and none of
    /// them error — so guard the divisor if a zero would mean something.
    Divide,
}

/// What an aggregate reads: a column, a bound value, or arithmetic over them.
///
/// # Why this exists
///
/// `SUM(column)` covers most reporting and then abruptly does not. "Bytes
/// served" is `SUM(size * views)`, "revenue" is `SUM(price * quantity)`, and
/// neither is expressible as an aggregate over one column. Every application
/// that needed one dropped out of the query builder and wrote the whole
/// statement as a string — losing the dialect handling, the shard routing and
/// the soft-delete scope along with it, none of which the string knows about.
///
/// # The general form
///
/// This is arithmetic over columns and literals, and nothing more. Function
/// calls, `CASE`, casts, windows and predicates of any shape are
/// [`crate::expression`], which [`Projection::Expression`] and the
/// `*_expr` methods on [`Criteria`] accept; `Operand` stays for the aggregates
/// that already use it.
#[derive(Debug, Clone, PartialEq)]
pub enum Operand {
    /// A column — `"name"` on the query's own table, `"table.name"` on a joined
    /// one, exactly as everywhere else in this module.
    Column(String),
    /// A bound literal. Bound, not interpolated, so it is never injectable.
    Literal(Value),
    /// `left <op> right`.
    Arithmetic(Box<Operand>, Operator, Box<Operand>),
}

impl Operand {
    /// A column operand.
    pub fn column(name: impl Into<String>) -> Self {
        Self::Column(name.into())
    }

    /// A literal operand, bound as a parameter.
    pub fn literal(value: impl Into<Value>) -> Self {
        Self::Literal(value.into())
    }

    /// `self * other`.
    #[must_use]
    pub fn times(self, other: Operand) -> Self {
        Self::Arithmetic(Box::new(self), Operator::Multiply, Box::new(other))
    }

    /// `self + other`.
    #[must_use]
    pub fn plus(self, other: Operand) -> Self {
        Self::Arithmetic(Box::new(self), Operator::Add, Box::new(other))
    }

    /// `self - other`.
    #[must_use]
    pub fn minus(self, other: Operand) -> Self {
        Self::Arithmetic(Box::new(self), Operator::Subtract, Box::new(other))
    }

    /// `self / other`. See [`Operator::Divide`] on what a zero divisor does.
    #[must_use]
    pub fn divided_by(self, other: Operand) -> Self {
        Self::Arithmetic(Box::new(self), Operator::Divide, Box::new(other))
    }

    /// Every column this operand reads, in the order they appear.
    ///
    /// Used to decide typing and qualification, both of which have to consider
    /// the whole expression rather than one side of it.
    #[must_use]
    pub fn columns(&self) -> Vec<&str> {
        let mut found = Vec::new();
        self.collect_columns(&mut found);
        found
    }

    fn collect_columns<'a>(&'a self, into: &mut Vec<&'a str>) {
        match self {
            Self::Column(name) => into.push(name.as_str()),
            Self::Literal(_) => {}
            Self::Arithmetic(left, _, right) => {
                left.collect_columns(into);
                right.collect_columns(into);
            }
        }
    }
}

/// Which aggregate [`Projection::Aggregate`] applies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AggregateFn {
    /// `COUNT(expr)` — nulls excluded, as SQL defines it.
    Count,
    /// `SUM(expr)`.
    Sum,
    /// `MIN(expr)`.
    Min,
    /// `MAX(expr)`.
    Max,
    /// `AVG(expr)`, which is fractional even over integers.
    Avg,
}

impl Projection {
    /// The column this reads, for qualification against the model's table.
    #[must_use]
    pub fn column(&self) -> Option<&str> {
        match self {
            Projection::CountAll => None,
            Projection::Column(c)
            | Projection::DatePart(_, c)
            | Projection::Count(c)
            | Projection::Sum(c)
            | Projection::Min(c)
            | Projection::Max(c)
            | Projection::Avg(c)
            | Projection::DateOf(c)
            | Projection::CountWhenIn(c, _) => Some(c),
            // An aggregate over a bare column still has one.
            Projection::Aggregate(_, Operand::Column(c)) => Some(c),
            // An aggregate over an expression reads several columns or none,
            // and "the column" has no answer then — returning either side of
            // `a * b` would qualify half of it and leave the rest ambiguous.
            // Callers wanting the set ask [`Operand::columns`].
            Projection::Aggregate(..) => None,
            // The same answer for the same reason: an expression names a
            // column only when it *is* one.
            Projection::Expression(e) => match e.as_ref() {
                Expression::Column(c) => Some(c),
                _ => None,
            },
        }
    }
}

/// How a scalar subquery's one value is compared against a bound value.
///
/// An enum rather than six `where_subquery_gte`-shaped methods: the left-hand
/// operand is a whole [`Subquery`], so every one of those would have to repeat
/// the subquery argument, and the set of operators would still be closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Comparison {
    /// `=`.
    Eq,
    /// `<>`.
    Ne,
    /// `>`.
    Gt,
    /// `>=`.
    Gte,
    /// `<`.
    Lt,
    /// `<=`.
    Lte,
}

/// A subquery over another table, run once for each row the outer query
/// examines, and tied to that row.
///
/// The tie is the whole point. `EXISTS (SELECT 1 FROM t WHERE t.owner = <the
/// outer row>.id)` compares a column against **another column**, not against a
/// bound value, and a builder that only knows `column = value` cannot say it —
/// which is why the two query shapes this type exists for were the last ones an
/// application still had to write as raw SQL.
///
/// # Why it cannot be built uncorrelated
///
/// Forgetting the correlation produces the worst kind of wrong answer.
/// `EXISTS (SELECT 1 FROM t)` is true for *every* outer row the moment `t` holds
/// a single row, so the predicate silently matches the entire table. Nothing
/// errors, the SQL reads plausibly, and the only symptom is more rows than the
/// caller meant to expose — which, for a visibility filter, is the rows of every
/// other user.
///
/// So a `Subquery` cannot be constructed at all without one:
/// [`Subquery::count`] and [`Subquery::select`] hand back a [`SubqueryDraft`],
/// [`SubqueryDraft::correlate`] is the only way to turn a draft into a
/// `Subquery`, and every method that accepts a subquery accepts the correlated
/// type. The mistake is not caught late — it is unwritable.
///
/// ```
/// # use rainier_database::{Criteria, Subquery};
/// // "rows that have at least one approved child"
/// let scope = Criteria::new().where_exists(
///     Subquery::count("children").correlate("parent_id", "id").where_eq("approved", true),
/// );
/// assert_eq!(scope.subquery_predicates().len(), 1);
/// ```
///
/// # What it deliberately cannot do
///
/// A subquery holds `AND`-combined column-against-value predicates and its
/// correlations, and nothing else: no joins, no `OR` groups, and no subquery of
/// its own. That bound is enforced by the type rather than documented and
/// dropped at render time — there is no closure here through which a nested
/// predicate could be handed in and then quietly ignored.
#[derive(Debug, Clone)]
pub struct Subquery {
    table: String,
    projection: Projection,
    /// `(inner_column, outer_column)`, never empty — see the type's docs.
    correlations: Vec<(String, String)>,
    constraints: Vec<Constraint>,
}

/// A [`Subquery`] that is not correlated yet, and so cannot be used.
///
/// It exists only to be consumed by [`correlate`](Self::correlate). See
/// [`Subquery`] for why the uncorrelated state is worth a type of its own.
#[derive(Debug, Clone)]
#[must_use = "a draft is not a subquery until `correlate` ties it to the outer row"]
pub struct SubqueryDraft {
    table: String,
    projection: Projection,
}

impl SubqueryDraft {
    /// Tie the subquery to the outer row: `inner_column = outer_column`.
    ///
    /// `inner_column` is a column of the subquery's own table.
    /// `outer_column` is read like every other column spec in this module —
    /// `"name"` is a column of the outer query's own table, `"table.name"` one
    /// of a table it joined.
    ///
    /// Call it again on the result to correlate on a second column, which is
    /// what a composite foreign key needs; matching on only half of one is the
    /// same silent over-match a missing correlation is.
    pub fn correlate(
        self,
        inner_column: impl Into<String>,
        outer_column: impl Into<String>,
    ) -> Subquery {
        Subquery {
            table: self.table,
            projection: self.projection,
            correlations: vec![(inner_column.into(), outer_column.into())],
            constraints: Vec::new(),
        }
    }
}

impl Subquery {
    /// `SELECT COUNT(*) FROM table …` — the counting form.
    ///
    /// Returns a [`SubqueryDraft`]; correlate it to get a usable `Subquery`.
    pub fn count(table: impl Into<String>) -> SubqueryDraft {
        Self::select(table, Projection::CountAll)
    }

    /// `SELECT <projection> FROM table …` — the general form.
    ///
    /// Any [`Projection`] the outer query could select is available here, so a
    /// `SUM` or a `MAX` over related rows needs nothing new. Mind the empty-set
    /// behaviour when the result is assigned: `COUNT` of no rows is `0`, but
    /// `SUM`, `MIN`, `MAX` and `AVG` of no rows are `NULL` — which writes `NULL`
    /// into the target column, or fails outright if it is `NOT NULL`.
    pub fn select(table: impl Into<String>, projection: Projection) -> SubqueryDraft {
        SubqueryDraft { table: table.into(), projection }
    }

    /// Correlate on a further column pair — see [`SubqueryDraft::correlate`].
    #[must_use]
    pub fn correlate(
        mut self,
        inner_column: impl Into<String>,
        outer_column: impl Into<String>,
    ) -> Self {
        self.correlations.push((inner_column.into(), outer_column.into()));
        self
    }

    /// `column = value`, on the subquery's own table.
    #[must_use]
    pub fn where_eq(self, column: impl Into<String>, value: impl Into<Value>) -> Self {
        self.and(Constraint::Eq(column.into(), value.into()))
    }

    /// `column <> value`.
    #[must_use]
    pub fn where_ne(self, column: impl Into<String>, value: impl Into<Value>) -> Self {
        self.and(Constraint::Ne(column.into(), value.into()))
    }

    /// `LOWER(column) = LOWER(value)` — see [`Criteria::where_eq_ci`].
    #[must_use]
    pub fn where_eq_ci(self, column: impl Into<String>, value: impl Into<Value>) -> Self {
        self.and(Constraint::EqCi(column.into(), value.into()))
    }

    /// `column > value`.
    #[must_use]
    pub fn where_gt(self, column: impl Into<String>, value: impl Into<Value>) -> Self {
        self.and(Constraint::Gt(column.into(), value.into()))
    }

    /// `column >= value`.
    #[must_use]
    pub fn where_gte(self, column: impl Into<String>, value: impl Into<Value>) -> Self {
        self.and(Constraint::Gte(column.into(), value.into()))
    }

    /// `column < value`.
    #[must_use]
    pub fn where_lt(self, column: impl Into<String>, value: impl Into<Value>) -> Self {
        self.and(Constraint::Lt(column.into(), value.into()))
    }

    /// `column <= value`.
    #[must_use]
    pub fn where_lte(self, column: impl Into<String>, value: impl Into<Value>) -> Self {
        self.and(Constraint::Lte(column.into(), value.into()))
    }

    /// `column LIKE pattern`.
    #[must_use]
    pub fn where_like(self, column: impl Into<String>, pattern: impl Into<String>) -> Self {
        self.and(Constraint::Like(column.into(), pattern.into()))
    }

    /// `column NOT LIKE pattern`.
    #[must_use]
    pub fn where_not_like(self, column: impl Into<String>, pattern: impl Into<String>) -> Self {
        self.and(Constraint::NotLike(column.into(), pattern.into()))
    }

    /// `column IN (values)`. An empty set matches nothing.
    #[must_use]
    pub fn where_in<V: Into<Value>>(
        self,
        column: impl Into<String>,
        values: impl IntoIterator<Item = V>,
    ) -> Self {
        let values = values.into_iter().map(Into::into).collect();
        self.and(Constraint::In(column.into(), values))
    }

    /// `column NOT IN (values)`.
    #[must_use]
    pub fn where_not_in<V: Into<Value>>(
        self,
        column: impl Into<String>,
        values: impl IntoIterator<Item = V>,
    ) -> Self {
        let values = values.into_iter().map(Into::into).collect();
        self.and(Constraint::NotIn(column.into(), values))
    }

    /// `column IS NULL`.
    #[must_use]
    pub fn where_null(self, column: impl Into<String>) -> Self {
        self.and(Constraint::Null(column.into()))
    }

    /// `column IS NOT NULL`.
    #[must_use]
    pub fn where_not_null(self, column: impl Into<String>) -> Self {
        self.and(Constraint::NotNull(column.into()))
    }

    fn and(mut self, constraint: Constraint) -> Self {
        self.constraints.push(constraint);
        self
    }

    /// The table the subquery reads.
    #[must_use]
    pub fn table(&self) -> &str {
        &self.table
    }

    /// What it selects — ignored where only existence is asked for.
    #[must_use]
    pub fn projection(&self) -> &Projection {
        &self.projection
    }

    /// The `(inner_column, outer_column)` pairs tying it to the outer row.
    /// Never empty.
    #[must_use]
    pub fn correlations(&self) -> &[(String, String)] {
        &self.correlations
    }

    /// Its own predicates, `AND`-combined with the correlations.
    #[must_use]
    pub fn constraints(&self) -> &[Constraint] {
        &self.constraints
    }
}

/// A predicate whose left-hand side is a whole [`Subquery`] rather than a
/// column.
///
/// Kept apart from [`Constraint`] because a `Constraint` is defined by the
/// column it applies to — [`Constraint::column`] returns one, and shard routing
/// reads it. A subquery predicate has no such column, so folding it in would
/// mean either a lying `column()` or an `Option` at every existing call site.
#[derive(Debug, Clone)]
pub enum SubqueryPredicate {
    /// `EXISTS (…)`.
    Exists(Subquery),
    /// `NOT EXISTS (…)`.
    NotExists(Subquery),
    /// `(…) <op> value` — the scalar form.
    Compare(Subquery, Comparison, Value),
}

impl SubqueryPredicate {
    /// The subquery this predicate runs.
    #[must_use]
    pub fn subquery(&self) -> &Subquery {
        match self {
            SubqueryPredicate::Exists(sub)
            | SubqueryPredicate::NotExists(sub)
            | SubqueryPredicate::Compare(sub, _, _) => sub,
        }
    }
}

/// One [`or_where`](Criteria::or_where) group: predicates combined with `OR`
/// and, as a whole, `AND`-ed with the rest of the query.
///
/// # Why this is a type and not a [`Criteria`]
///
/// The closure used to receive a `Criteria` and only its plain constraints were
/// kept, which made two silent wrongs writable. A group mixing a column
/// predicate with a [`where_exists`](Self::where_exists) lost the `EXISTS`
/// branch, so the result *narrowed*. Worse, a group holding **only** an
/// `EXISTS` came out empty and was skipped entirely — the whole `AND (…)`
/// vanished and the query returned rows it was written to exclude. Both compile,
/// both run, and neither says anything.
///
/// So the bound is the type, exactly as it is for [`Subquery`]: an `OR` group
/// holds predicates and nothing else, and what cannot be `OR`-ed is not a method
/// here. A join, a limit, an ordering or a nested group is a compile error
/// rather than something quietly dropped on the way to SQL — there is no
/// argument through which one can be handed in and then ignored.
///
/// ```
/// # use rainier_database::{Criteria, Subquery};
/// // "active, and either named like this or owned by someone who is"
/// let scope = Criteria::new().where_eq("state", "active").or_where(|any| {
///     any.where_like("name", "%ada%")
///         .where_exists(Subquery::count("owners").correlate("thing_id", "id"))
/// });
///
/// let group = &scope.or_groups()[0];
/// assert_eq!(group.constraints().len(), 1);
/// assert_eq!(group.subquery_predicates().len(), 1, "the EXISTS is a branch of the OR");
/// ```
#[derive(Debug, Clone, Default)]
pub struct OrGroup {
    constraints: Vec<Constraint>,
    subqueries: Vec<SubqueryPredicate>,
}

impl OrGroup {
    /// An empty group — nothing to `OR`.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// `LOWER(column) = LOWER(value)` — see [`Criteria::where_eq_ci`].
    #[must_use]
    pub fn where_eq_ci(self, column: impl Into<String>, value: impl Into<Value>) -> Self {
        self.or(Constraint::EqCi(column.into(), value.into()))
    }

    /// `column = value`.
    #[must_use]
    pub fn where_eq(self, column: impl Into<String>, value: impl Into<Value>) -> Self {
        self.or(Constraint::Eq(column.into(), value.into()))
    }

    /// `column <> value`.
    #[must_use]
    pub fn where_ne(self, column: impl Into<String>, value: impl Into<Value>) -> Self {
        self.or(Constraint::Ne(column.into(), value.into()))
    }

    /// `column > value`.
    #[must_use]
    pub fn where_gt(self, column: impl Into<String>, value: impl Into<Value>) -> Self {
        self.or(Constraint::Gt(column.into(), value.into()))
    }

    /// `column >= value`.
    #[must_use]
    pub fn where_gte(self, column: impl Into<String>, value: impl Into<Value>) -> Self {
        self.or(Constraint::Gte(column.into(), value.into()))
    }

    /// `column < value`.
    #[must_use]
    pub fn where_lt(self, column: impl Into<String>, value: impl Into<Value>) -> Self {
        self.or(Constraint::Lt(column.into(), value.into()))
    }

    /// `column <= value`.
    #[must_use]
    pub fn where_lte(self, column: impl Into<String>, value: impl Into<Value>) -> Self {
        self.or(Constraint::Lte(column.into(), value.into()))
    }

    /// `column LIKE pattern` — use `%` and `_` wildcards.
    #[must_use]
    pub fn where_like(self, column: impl Into<String>, pattern: impl Into<String>) -> Self {
        self.or(Constraint::Like(column.into(), pattern.into()))
    }

    /// `column NOT LIKE pattern`.
    #[must_use]
    pub fn where_not_like(self, column: impl Into<String>, pattern: impl Into<String>) -> Self {
        self.or(Constraint::NotLike(column.into(), pattern.into()))
    }

    /// `column IN (values)`. An empty set matches nothing.
    #[must_use]
    pub fn where_in<V: Into<Value>>(
        self,
        column: impl Into<String>,
        values: impl IntoIterator<Item = V>,
    ) -> Self {
        let values = values.into_iter().map(Into::into).collect();
        self.or(Constraint::In(column.into(), values))
    }

    /// `column NOT IN (values)`.
    #[must_use]
    pub fn where_not_in<V: Into<Value>>(
        self,
        column: impl Into<String>,
        values: impl IntoIterator<Item = V>,
    ) -> Self {
        let values = values.into_iter().map(Into::into).collect();
        self.or(Constraint::NotIn(column.into(), values))
    }

    /// `column IS NULL`.
    #[must_use]
    pub fn where_null(self, column: impl Into<String>) -> Self {
        self.or(Constraint::Null(column.into()))
    }

    /// `column IS NOT NULL`.
    #[must_use]
    pub fn where_not_null(self, column: impl Into<String>) -> Self {
        self.or(Constraint::NotNull(column.into()))
    }

    /// `EXISTS (<subquery>)` as one branch of the `OR` — see
    /// [`Criteria::where_exists`].
    #[must_use]
    pub fn where_exists(mut self, subquery: Subquery) -> Self {
        self.subqueries.push(SubqueryPredicate::Exists(subquery));
        self
    }

    /// `NOT EXISTS (<subquery>)` as one branch — see
    /// [`Criteria::where_not_exists`].
    #[must_use]
    pub fn where_not_exists(mut self, subquery: Subquery) -> Self {
        self.subqueries.push(SubqueryPredicate::NotExists(subquery));
        self
    }

    /// `(<subquery>) <op> value` as one branch — see
    /// [`Criteria::where_subquery`].
    #[must_use]
    pub fn where_subquery(
        mut self,
        subquery: Subquery,
        comparison: Comparison,
        value: impl Into<Value>,
    ) -> Self {
        self.subqueries.push(SubqueryPredicate::Compare(subquery, comparison, value.into()));
        self
    }

    /// The column predicates in this group.
    #[must_use]
    pub fn constraints(&self) -> &[Constraint] {
        &self.constraints
    }

    /// The subquery predicates in this group, `OR`-ed with the constraints
    /// rather than `AND`-ed with the query.
    #[must_use]
    pub fn subquery_predicates(&self) -> &[SubqueryPredicate] {
        &self.subqueries
    }

    /// Whether the group holds no predicate of any kind.
    ///
    /// Every kind counts. Reporting a group of one `EXISTS` as empty is what let
    /// the `AND (…)` around it disappear, and a disappearing filter returns
    /// *more* rows — the direction that leaks.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.constraints.is_empty() && self.subqueries.is_empty()
    }

    fn or(mut self, constraint: Constraint) -> Self {
        self.constraints.push(constraint);
        self
    }
}

/// What an `UPDATE … SET` writes into a column.
///
/// A bound value is the ordinary case. The subquery case is what makes a bulk
/// counter recomputation one statement: `SET n = (SELECT COUNT(*) … WHERE …
/// = <this row>.id)` visits every row once, and — because a `COUNT` over no
/// rows is `0` rather than no row at all — it writes zero to the rows with no
/// related records instead of leaving whatever was there before.
///
/// The loop it replaces cannot do that. A `GROUP BY` produces no group for a
/// count of zero, so a per-row loop has to zero every counter first and fill
/// them back in, leaving a window in which every row on the platform reads zero.
/// One statement has no such window.
#[derive(Debug, Clone)]
pub enum Assignment {
    /// A bound value.
    Value(Value),
    /// `column = column + amount` — add to the stored value without reading it.
    ///
    /// [`Value`](Assignment::Value) cannot express this, because the new total
    /// is not known until the stored one is. Working it out in the process means
    /// reading the row, adding, and writing the result back — and under any
    /// concurrency that loses additions: two callers read the same stored value,
    /// both compute the same total, and the second write overwrites the first.
    /// No statement errors and no row count says a write was dropped; the number
    /// is merely too low, so the only way to notice is to already know what it
    /// should have been. Doing the arithmetic inside the statement makes the
    /// read and the write one operation, which the database serialises on the
    /// row it is already locking.
    ///
    /// [`Subquery`](Assignment::Subquery) is not a stand-in for this, on two
    /// counts. [`Projection`] has no arithmetic, so there is nothing to write
    /// `n + ?` with; and a subquery reading the table being updated is MySQL
    /// error 1093 — a restriction with no portable way around it.
    ///
    /// The amount is **signed**, so a decrement is this same primitive with a
    /// negative argument rather than a second variant. One rendering means one
    /// place for the `+` to be right, and it keeps a decrement from being
    /// spelled as an unsigned subtraction that wraps underneath.
    ///
    /// `NULL + n` is `NULL` on every dialect, so this leaves a counter that has
    /// never been set at `NULL` rather than raising it to `n`. Give such a
    /// column a `NOT NULL DEFAULT 0` — the arithmetic cannot fix it, and it
    /// fails by writing nothing rather than by erroring.
    Increment(i64),
    /// A correlated subquery, re-evaluated for each updated row.
    Subquery(Subquery),
    /// Any [`Expression`] over the row being written — `SET n =
    /// GREATEST(CAST(n AS SIGNED) - ?, 0)`, `SET name = TRIM(name)`.
    ///
    /// Unqualified columns name the row being updated. The general form of
    /// [`Increment`](Assignment::Increment), which stays because it reads
    /// better for the common case.
    Expression(Expression),
}

impl From<Expression> for Assignment {
    fn from(expression: Expression) -> Self {
        Assignment::Expression(expression)
    }
}

impl From<Value> for Assignment {
    fn from(value: Value) -> Self {
        Assignment::Value(value)
    }
}

impl From<Subquery> for Assignment {
    fn from(subquery: Subquery) -> Self {
        Assignment::Subquery(subquery)
    }
}

/// How two tables are joined.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JoinKind {
    /// Rows must match on both sides.
    Inner,
    /// Keep the left row when the right side has none — which is what makes a
    /// count of "reports, and how many have a closed case" answerable in one
    /// query rather than two.
    Left,
}

/// A subquery joined as though it were a table.
///
/// # Why a query builder needs these
///
/// SQL will not nest aggregates: `SUM(AVG(size) * views)` is not a query, it is
/// a parse error. The answer is always the same shape — aggregate once in a
/// derived table, join it, aggregate again outside — and without it the caller
/// has two choices, both bad: write the statement as a string, or run the inner
/// aggregate as its own query and multiply the rows together in application
/// code. The second reads as "just one more query" and is a table scan moved
/// somewhere it cannot be indexed.
///
/// It is also how a *latest* row per group gets joined: `MAX(snapshot)` grouped
/// by owner, joined back. Joining the raw table instead multiplies every outer
/// row by however many snapshots it has, which is the kind of wrong that grows
/// quietly with the age of the data.
///
/// # Shape
///
/// A derived table selects from one table, filters, groups, and is joined on
/// one column pair. It deliberately cannot join, nest another derived table, or
/// order — each of those turns this into a second query language, and the
/// escape hatch remains for anything that genuinely needs one.
// No `PartialEq`: `Constraint` holds bound `Value`s and does not implement it,
// and a derived table is built to be run rather than compared.
#[derive(Debug, Clone)]
pub struct Derived {
    table: String,
    alias: String,
    projections: Vec<(Projection, String)>,
    groups: Vec<Projection>,
    constraints: Vec<Constraint>,
}

impl Derived {
    /// `(SELECT … FROM table …) AS alias`.
    ///
    /// The alias is how the outer query names these columns —
    /// `"alias.column"`, like any other joined table — so it has to be given
    /// rather than generated.
    pub fn from(table: impl Into<String>, alias: impl Into<String>) -> Self {
        Self {
            table: table.into(),
            alias: alias.into(),
            projections: Vec::new(),
            groups: Vec::new(),
            constraints: Vec::new(),
        }
    }

    /// Select a projection under a name the outer query can read.
    #[must_use]
    pub fn select(mut self, projection: Projection, alias: impl Into<String>) -> Self {
        self.projections.push((projection, alias.into()));
        self
    }

    /// `GROUP BY projection`.
    #[must_use]
    pub fn group_by(mut self, projection: Projection) -> Self {
        self.groups.push(projection);
        self
    }

    /// `column = value`.
    #[must_use]
    pub fn where_eq(mut self, column: impl Into<String>, value: impl Into<Value>) -> Self {
        self.constraints.push(Constraint::Eq(column.into(), value.into()));
        self
    }

    /// `column <> value`.
    #[must_use]
    pub fn where_ne(mut self, column: impl Into<String>, value: impl Into<Value>) -> Self {
        self.constraints.push(Constraint::Ne(column.into(), value.into()));
        self
    }

    /// `column IS NULL`.
    #[must_use]
    pub fn where_null(mut self, column: impl Into<String>) -> Self {
        self.constraints.push(Constraint::Null(column.into()));
        self
    }

    /// `column IS NOT NULL`.
    #[must_use]
    pub fn where_not_null(mut self, column: impl Into<String>) -> Self {
        self.constraints.push(Constraint::NotNull(column.into()));
        self
    }

    /// `column LIKE pattern`.
    #[must_use]
    pub fn where_like(mut self, column: impl Into<String>, pattern: impl Into<String>) -> Self {
        self.constraints.push(Constraint::Like(column.into(), pattern.into()));
        self
    }

    /// The table this selects from.
    #[must_use]
    pub fn table(&self) -> &str {
        &self.table
    }

    /// The name the outer query refers to it by.
    #[must_use]
    pub fn alias(&self) -> &str {
        &self.alias
    }

    /// What it selects.
    #[must_use]
    pub fn projections(&self) -> &[(Projection, String)] {
        &self.projections
    }

    /// What it groups by.
    #[must_use]
    pub fn groups(&self) -> &[Projection] {
        &self.groups
    }

    /// Its own filters.
    #[must_use]
    pub fn constraints(&self) -> &[Constraint] {
        &self.constraints
    }
}

/// A recorded, replayable set of query constraints.
///
/// Predicates are AND-combined. A column is `"name"` (qualified to the model's
/// table) or `"table.name"` (a joined table).
#[derive(Debug, Clone, Default)]
pub struct Criteria {
    constraints: Vec<Constraint>,
    /// `(table, local_column, foreign_column)`.
    joins: Vec<(String, String, String)>,
    /// `(table, local, foreign, kind)` — the join list that can express an
    /// outer join. Kept beside `joins` rather than replacing it so existing
    /// callers and `joins()` keep working unchanged.
    typed_joins: Vec<(String, String, String, JoinKind)>,
    derived_joins: Vec<(Derived, String, String, JoinKind)>,
    projection_types: Vec<(String, ColumnType)>,
    /// `(projection, alias)` — an empty list means "every column of the model".
    projections: Vec<(Projection, String)>,
    /// What to group by.
    groups: Vec<Projection>,
    /// Predicate groups combined with `OR` internally, `AND`-ed with the rest.
    or_groups: Vec<OrGroup>,
    /// Predicates whose left side is a correlated subquery, `AND`-ed with the
    /// rest.
    subqueries: Vec<SubqueryPredicate>,
    /// `SELECT DISTINCT`.
    distinct: bool,
    /// `(alias, descending)` — ordering by a selected projection's alias.
    alias_orders: Vec<(String, bool)>,
    /// `(column, descending)`.
    orders: Vec<(String, bool)>,
    limit: Option<u64>,
    offset: Option<u64>,
    /// Which rows of a soft-deleting model this criteria may see. Means nothing
    /// to a model with no tombstone column — see [`with_trashed`](Criteria::with_trashed).
    trash: TrashScope,
    /// General predicates, `AND`-ed with the rest — see [`where_expr`](Criteria::where_expr).
    predicates: Vec<Predicate>,
    /// `HAVING` predicates, `AND`-ed — see [`having`](Criteria::having).
    havings: Vec<Predicate>,
    /// `(expression, descending)`, rendered after the column orders.
    expr_orders: Vec<(Expression, bool)>,
    /// `(table, alias, kind, on)` — see [`join_as`](Criteria::join_as).
    on_joins: Vec<(String, String, JoinKind, Predicate)>,
}

impl Criteria {
    /// No constraints — every row.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// `LOWER(column) = LOWER(value)` — equality ignoring case.
    ///
    /// Not a nicety. MySQL's usual collations compare text case-insensitively,
    /// while SQLite and Postgres do not, so a plain `where_eq` on a username
    /// behaves differently depending on which database is behind it. An
    /// application ported from MySQL keeps working in production and starts
    /// failing to find rows in its own test suite — the same shape of bug as a
    /// dialect-specific function, arrived at through a default nobody set.
    #[must_use]
    pub fn where_eq_ci(mut self, column: impl Into<String>, value: impl Into<Value>) -> Self {
        self.constraints.push(Constraint::EqCi(column.into(), value.into()));
        self
    }

    /// `SELECT DISTINCT …`.
    #[must_use]
    pub fn distinct(mut self) -> Self {
        self.distinct = true;
        self
    }

    // --- soft deletes ------------------------------------------------------

    /// Include tombstoned rows.
    ///
    /// A read over a model that marks a column `#[orm(soft_delete)]` appends
    /// `deleted_at IS NULL` on its own — see
    /// [`rainier_orm::trash`] — and this suppresses that.
    ///
    /// # When you need it, and why it is worth saying out loud
    ///
    /// A restore endpoint, an admin trash view, a purge job and a support
    /// lookup all mean to see tombstoned rows. Under an automatic scope each of
    /// them returns **nothing**, and nothing about the empty result says the
    /// rows were filtered rather than absent. That is the one hazard automatic
    /// scoping introduces, and this method is the whole of the cure — so a
    /// query that means to see deleted rows must say so, in the source, where a
    /// reviewer can see it too.
    ///
    /// ```
    /// # use rainier_database::Criteria;
    /// # use rainier_orm::TrashScope;
    /// let restorable = Criteria::new().where_eq("owner_id", 7_u64).with_trashed();
    /// assert_eq!(restorable.trash_scope(), TrashScope::WithTrashed);
    /// ```
    ///
    /// Harmless on a model with no tombstone column: there was no predicate to
    /// suppress. Unlike [`Query::with_trashed`](rainier_orm::Query::with_trashed),
    /// which refuses that case at compile time, a `Criteria` is built without
    /// knowing which model it will be run against, so there is no type here to
    /// refuse it with.
    #[must_use]
    pub fn with_trashed(mut self) -> Self {
        self.trash = TrashScope::WithTrashed;
        self
    }

    /// Match **only** tombstoned rows — `deleted_at IS NOT NULL`. What a trash
    /// listing selects, and what a purge counts.
    ///
    /// On a model with **no** tombstone column this matches nothing, rather
    /// than everything. The empty set is the honest answer — a table that
    /// cannot delete rows has no deleted ones — and it is the safe direction:
    /// the alternative reading ("no column, so no predicate") hands a trash view
    /// every live row in the table.
    #[must_use]
    pub fn only_trashed(mut self) -> Self {
        self.trash = TrashScope::OnlyTrashed;
        self
    }

    /// Which rows of a soft-deleting model this criteria may see.
    ///
    /// [`Active`](TrashScope::Active) unless [`with_trashed`](Self::with_trashed)
    /// or [`only_trashed`](Self::only_trashed) was called — the default that
    /// makes forgetting to choose the safe outcome rather than the leaky one.
    #[must_use]
    pub fn trash_scope(&self) -> TrashScope {
        self.trash
    }

    /// Whether the query is `DISTINCT`.
    #[must_use]
    pub fn is_distinct(&self) -> bool {
        self.distinct
    }

    /// `column = value`.
    #[must_use]
    pub fn where_eq(mut self, column: impl Into<String>, value: impl Into<Value>) -> Self {
        self.constraints.push(Constraint::Eq(column.into(), value.into()));
        self
    }

    /// `column <> value`.
    #[must_use]
    pub fn where_ne(mut self, column: impl Into<String>, value: impl Into<Value>) -> Self {
        self.constraints.push(Constraint::Ne(column.into(), value.into()));
        self
    }

    /// `column > value`.
    #[must_use]
    pub fn where_gt(mut self, column: impl Into<String>, value: impl Into<Value>) -> Self {
        self.constraints.push(Constraint::Gt(column.into(), value.into()));
        self
    }

    /// `column >= value`.
    #[must_use]
    pub fn where_gte(mut self, column: impl Into<String>, value: impl Into<Value>) -> Self {
        self.constraints.push(Constraint::Gte(column.into(), value.into()));
        self
    }

    /// `column < value`.
    #[must_use]
    pub fn where_lt(mut self, column: impl Into<String>, value: impl Into<Value>) -> Self {
        self.constraints.push(Constraint::Lt(column.into(), value.into()));
        self
    }

    /// `column <= value`.
    #[must_use]
    pub fn where_lte(mut self, column: impl Into<String>, value: impl Into<Value>) -> Self {
        self.constraints.push(Constraint::Lte(column.into(), value.into()));
        self
    }

    /// `column LIKE pattern` — use `%` and `_` wildcards.
    #[must_use]
    pub fn where_like(mut self, column: impl Into<String>, pattern: impl Into<String>) -> Self {
        self.constraints.push(Constraint::Like(column.into(), pattern.into()));
        self
    }

    /// `column NOT LIKE pattern`.
    #[must_use]
    pub fn where_not_like(mut self, column: impl Into<String>, pattern: impl Into<String>) -> Self {
        self.constraints.push(Constraint::NotLike(column.into(), pattern.into()));
        self
    }

    /// `column IN (values)`. An empty set matches nothing.
    #[must_use]
    pub fn where_in<V: Into<Value>>(
        mut self,
        column: impl Into<String>,
        values: impl IntoIterator<Item = V>,
    ) -> Self {
        let values = values.into_iter().map(Into::into).collect();
        self.constraints.push(Constraint::In(column.into(), values));
        self
    }

    /// `column NOT IN (values)`.
    #[must_use]
    pub fn where_not_in<V: Into<Value>>(
        mut self,
        column: impl Into<String>,
        values: impl IntoIterator<Item = V>,
    ) -> Self {
        let values = values.into_iter().map(Into::into).collect();
        self.constraints.push(Constraint::NotIn(column.into(), values));
        self
    }

    /// `column IS NULL`.
    #[must_use]
    pub fn where_null(mut self, column: impl Into<String>) -> Self {
        self.constraints.push(Constraint::Null(column.into()));
        self
    }

    /// `column IS NOT NULL`.
    #[must_use]
    pub fn where_not_null(mut self, column: impl Into<String>) -> Self {
        self.constraints.push(Constraint::NotNull(column.into()));
        self
    }

    /// `INNER JOIN table ON model.local = table.foreign`.
    ///
    /// For filtering the root model only — the joined table is not decoded, and
    /// the join cannot span backends. Compose across entities in your own code
    /// instead; see Rainier ORM's notes on why relationships stay explicit.
    #[must_use]
    pub fn join(
        mut self,
        table: impl Into<String>,
        local: impl Into<String>,
        foreign: impl Into<String>,
    ) -> Self {
        self.joins.push((table.into(), local.into(), foreign.into()));
        self
    }

    /// `INNER JOIN (subquery) AS alias ON model.local = alias.foreign`.
    ///
    /// See [`Derived`] for what this is for — chiefly aggregating twice, which
    /// SQL will not let a single statement do, and joining the latest row per
    /// group without multiplying by every row in it.
    #[must_use]
    pub fn join_derived(
        mut self,
        derived: Derived,
        local: impl Into<String>,
        foreign: impl Into<String>,
    ) -> Self {
        self.derived_joins.push((derived, local.into(), foreign.into(), JoinKind::Inner));
        self
    }

    /// `LEFT JOIN (subquery) AS alias ON model.local = alias.foreign`.
    ///
    /// Keeps the outer row when the derived table has nothing for it — which
    /// for an aggregate means the joined columns come back `NULL`, not zero.
    #[must_use]
    pub fn left_join_derived(
        mut self,
        derived: Derived,
        local: impl Into<String>,
        foreign: impl Into<String>,
    ) -> Self {
        self.derived_joins.push((derived, local.into(), foreign.into(), JoinKind::Left));
        self
    }

    /// `LEFT JOIN table ON model.local = table.foreign`.
    #[must_use]
    pub fn left_join(
        mut self,
        table: impl Into<String>,
        local: impl Into<String>,
        foreign: impl Into<String>,
    ) -> Self {
        self.typed_joins.push((table.into(), local.into(), foreign.into(), JoinKind::Left));
        self
    }

    /// Select a projection under an alias, saying what type to read it back as.
    ///
    /// # When the entity cannot answer
    ///
    /// A projection's type is normally inferred from the column it reads. That
    /// works right up to the first projection that reads a *joined* table's
    /// column, or arithmetic over two of them — the entity does not declare
    /// those, so there is nothing to infer from, and the fallback is a guess.
    ///
    /// A guess here is not a wrong number, it is a decode error at runtime on
    /// a query that is otherwise correct. Saying it is better than inferring
    /// it.
    ///
    /// # It is a request, not an annotation
    ///
    /// The type asked for is the type produced: on MySQL an aggregate is
    /// `DECIMAL` whatever it aggregated, so asking for an integer emits the
    /// `CAST` that makes it one. Otherwise this would document the mismatch
    /// rather than fix it.
    #[must_use]
    pub fn select_as(
        mut self,
        projection: Projection,
        alias: impl Into<String>,
        ty: ColumnType,
    ) -> Self {
        let alias = alias.into();
        self.projection_types.push((alias.clone(), ty));
        self.projections.push((projection, alias));
        self
    }

    /// The type a caller asked for an alias to be read back as, if any.
    #[must_use]
    pub fn projection_type(&self, alias: &str) -> Option<ColumnType> {
        self.projection_types.iter().find(|(name, _)| name == alias).map(|(_, ty)| *ty)
    }

    /// Select a projection under an alias.
    ///
    /// Selecting anything at all switches the query from "the model's columns"
    /// to exactly what was asked for, so a result is read by alias rather than
    /// decoded into the entity.
    #[must_use]
    pub fn select(mut self, projection: Projection, alias: impl Into<String>) -> Self {
        self.projections.push((projection, alias.into()));
        self
    }

    /// Add a group of predicates combined with `OR`, `AND`-ed with the rest.
    ///
    /// `Criteria`'s own predicates are `AND`-combined, which covers most
    /// filtering and cannot express "matches either of these" — a search over
    /// two columns, most obviously. Rather than make every predicate carry a
    /// combinator, an `OR` is a nested group: the shape it actually has in SQL,
    /// and impossible to write ambiguously.
    ///
    /// ```ignore
    /// Criteria::new()
    ///     .where_eq("state", "active")
    ///     .or_where(|any| {
    ///         any.where_like("username", "%ada%").where_like("display_name", "%ada%")
    ///     })
    /// ```
    ///
    /// renders `state = ? AND (username LIKE ? OR display_name LIKE ?)`.
    ///
    /// The closure builds an [`OrGroup`], not a `Criteria`, and every kind of
    /// predicate it can hold — including an
    /// [`EXISTS`](OrGroup::where_exists) — is carried into the SQL. See
    /// [`OrGroup`] for what happened when it was not, and for why the things an
    /// `OR` group cannot express are absent rather than ignored.
    ///
    /// A group with no predicates at all is dropped, because `AND ()` is not
    /// SQL. That is the one empty case: a group holding only a subquery
    /// predicate is *not* empty and is not dropped.
    #[must_use]
    pub fn or_where(mut self, group: impl FnOnce(OrGroup) -> OrGroup) -> Self {
        let built = group(OrGroup::new());
        if !built.is_empty() {
            self.or_groups.push(built);
        }
        self
    }

    /// The `OR` groups, each `AND`-ed with the top-level predicates.
    #[must_use]
    pub fn or_groups(&self) -> &[OrGroup] {
        &self.or_groups
    }

    /// `EXISTS (<subquery>)` — keep the rows a related table has a match for.
    ///
    /// The reason to reach for this over a join: a join that matches twice
    /// duplicates the outer row, so "posts with at least one comment" has to be
    /// followed by a `DISTINCT` that then has to be kept in step with every
    /// column the query selects. `EXISTS` stops at the first matching inner row
    /// and cannot change the outer row count.
    ///
    /// The subquery's own projection is ignored here and `SELECT 1` is emitted
    /// instead — deliberately, because `EXISTS (SELECT COUNT(*) …)` is true for
    /// every row: an aggregate with no `GROUP BY` always returns exactly one
    /// row, even when it counts nothing.
    ///
    /// ```
    /// # use rainier_database::{Criteria, Subquery};
    /// Criteria::new().where_exists(
    ///     Subquery::count("comments").correlate("post_id", "id").where_null("deleted_at"),
    /// );
    /// ```
    #[must_use]
    pub fn where_exists(mut self, subquery: Subquery) -> Self {
        self.subqueries.push(SubqueryPredicate::Exists(subquery));
        self
    }

    /// `NOT EXISTS (<subquery>)` — keep the rows a related table has *no* match
    /// for.
    ///
    /// The anti-join. Its usual stand-in — `LEFT JOIN … WHERE right.col IS
    /// NULL` — reads "no matching row" off a null, so it is wrong for any
    /// column the matching row could itself hold null in: the row is there and
    /// the test says it is not.
    #[must_use]
    pub fn where_not_exists(mut self, subquery: Subquery) -> Self {
        self.subqueries.push(SubqueryPredicate::NotExists(subquery));
        self
    }

    /// `(<subquery>) <op> value` — compare a correlated scalar against a bound
    /// value.
    ///
    /// What answers "rows whose related table holds exactly *n* matches" —
    /// which `EXISTS` cannot state, since it stops at the first match. The
    /// alternative is a join with `GROUP BY … HAVING COUNT(*) = ?`, and that
    /// changes the outer query rather than filtering it: the result becomes one
    /// row per group, and every column being selected has to join the `GROUP BY`
    /// to stay legal. A correlated scalar leaves the outer query's shape alone.
    ///
    /// ```
    /// # use rainier_database::{Comparison, Criteria, Subquery};
    /// // rows related to exactly two others
    /// Criteria::new().where_subquery(
    ///     Subquery::count("links").correlate("parent_id", "id"),
    ///     Comparison::Eq,
    ///     2_i64,
    /// );
    /// ```
    #[must_use]
    pub fn where_subquery(
        mut self,
        subquery: Subquery,
        comparison: Comparison,
        value: impl Into<Value>,
    ) -> Self {
        self.subqueries.push(SubqueryPredicate::Compare(subquery, comparison, value.into()));
        self
    }

    /// The subquery predicates, each `AND`-ed with the rest.
    #[must_use]
    pub fn subquery_predicates(&self) -> &[SubqueryPredicate] {
        &self.subqueries
    }

    /// `GROUP BY projection`.
    #[must_use]
    pub fn group_by(mut self, projection: Projection) -> Self {
        self.groups.push(projection);
        self
    }

    /// `ORDER BY alias` — ordering by something [`select`](Self::select) named.
    #[must_use]
    pub fn order_by_alias(mut self, alias: impl Into<String>, descending: bool) -> Self {
        self.alias_orders.push((alias.into(), descending));
        self
    }

    /// The selected projections, if any.
    #[must_use]
    pub fn projections(&self) -> &[(Projection, String)] {
        &self.projections
    }

    /// What the query groups by.
    #[must_use]
    pub fn groups(&self) -> &[Projection] {
        &self.groups
    }

    /// Ordering expressed against selected aliases.
    #[must_use]
    pub fn alias_orders(&self) -> &[(String, bool)] {
        &self.alias_orders
    }

    /// The derived tables joined in, with the column pair each is joined on.
    pub fn derived_joins(&self) -> impl Iterator<Item = (&Derived, &str, &str, JoinKind)> {
        self.derived_joins.iter().map(|(d, l, f, k)| (d, l.as_str(), f.as_str(), *k))
    }

    /// Joins that carry a kind, including outer ones.
    pub fn typed_joins(&self) -> impl Iterator<Item = (&str, &str, &str, JoinKind)> {
        self.typed_joins.iter().map(|(t, l, f, k)| (t.as_str(), l.as_str(), f.as_str(), *k))
    }

    /// `ORDER BY column ASC`.
    #[must_use]
    pub fn order_by(mut self, column: impl Into<String>) -> Self {
        self.orders.push((column.into(), false));
        self
    }

    /// `ORDER BY column DESC`.
    #[must_use]
    pub fn order_by_desc(mut self, column: impl Into<String>) -> Self {
        self.orders.push((column.into(), true));
        self
    }

    /// `LIMIT n`.
    ///
    /// Clamped to `i64::MAX`. Drivers bind these as a signed 64-bit integer and
    /// **panic** on anything larger — so `limit(u64::MAX)`, the obvious way to
    /// write "no limit", used to take the process down inside sea-query rather
    /// than return an error. No table has more than `i64::MAX` rows, so the
    /// clamp changes no result.
    #[must_use]
    pub fn limit(mut self, n: u64) -> Self {
        self.limit = Some(Ord::min(n, i64::MAX as u64));
        self
    }

    /// `OFFSET n`. Clamped like [`limit`](Self::limit), and for the same
    /// reason.
    #[must_use]
    pub fn offset(mut self, n: u64) -> Self {
        self.offset = Some(Ord::min(n, i64::MAX as u64));
        self
    }

    /// `AND` any [`Predicate`] — nested `AND`/`OR`/`NOT`, column-to-column
    /// comparisons, functions, `BETWEEN`, `IN (SELECT …)`, `EXISTS`. See
    /// [`crate::expression`].
    ///
    /// It filters every statement this criteria builds — the `SELECT`, its
    /// `COUNT`, and an `UPDATE` or `DELETE` by it — exactly as the `where_*`
    /// methods do.
    #[must_use]
    pub fn where_expr(mut self, predicate: Predicate) -> Self {
        self.predicates.push(predicate);
        self
    }

    /// `HAVING predicate` — a filter on groups, after aggregation. Only an
    /// aggregate query ([`Repository::aggregate`](crate::Repository::aggregate))
    /// has groups to filter.
    #[must_use]
    pub fn having(mut self, predicate: Predicate) -> Self {
        self.havings.push(predicate);
        self
    }

    /// Select an [`Expression`] as `alias`. The expression form of
    /// [`select`](Criteria::select).
    #[must_use]
    pub fn select_expr(self, expression: Expression, alias: impl Into<String>) -> Self {
        self.select(Projection::from(expression), alias)
    }

    /// `GROUP BY expression`.
    #[must_use]
    pub fn group_by_expr(self, expression: Expression) -> Self {
        self.group_by(Projection::from(expression))
    }

    /// `ORDER BY expression` — a `CASE`, a function, arithmetic.
    ///
    /// Expression orders come **after** the column orders from
    /// [`order_by`](Criteria::order_by), whatever order they were called in.
    /// When the two are mixed and the order matters, write every term here —
    /// `order_by_expr(col("x"), false)` is a column order.
    #[must_use]
    pub fn order_by_expr(mut self, expression: Expression, descending: bool) -> Self {
        self.expr_orders.push((expression, descending));
        self
    }

    /// `INNER JOIN table AS alias ON predicate`.
    ///
    /// The general join: any `ON` condition, and an alias, which is what
    /// joining one table twice needs — a follower of a follower, or both ends
    /// of a block list. Columns of the joined table are `"alias.column"`.
    #[must_use]
    pub fn join_as(
        mut self,
        table: impl Into<String>,
        alias: impl Into<String>,
        on: Predicate,
    ) -> Self {
        self.on_joins.push((table.into(), alias.into(), JoinKind::Inner, on));
        self
    }

    /// `LEFT JOIN table AS alias ON predicate`.
    ///
    /// With a bound predicate in the `ON` and an `IS NULL` on the joined key
    /// in the `WHERE`, this is an anti-join: "rows with no matching row for
    /// *this* viewer", which a `WHERE` alone cannot say without losing the
    /// rows that have no match at all.
    #[must_use]
    pub fn left_join_as(
        mut self,
        table: impl Into<String>,
        alias: impl Into<String>,
        on: Predicate,
    ) -> Self {
        self.on_joins.push((table.into(), alias.into(), JoinKind::Left, on));
        self
    }

    /// The recorded general predicates.
    #[must_use]
    pub fn predicates(&self) -> &[Predicate] {
        &self.predicates
    }

    /// The recorded `HAVING` predicates.
    #[must_use]
    pub fn havings(&self) -> &[Predicate] {
        &self.havings
    }

    /// The recorded expression orders.
    #[must_use]
    pub fn expr_orders(&self) -> &[(Expression, bool)] {
        &self.expr_orders
    }

    /// The recorded aliased joins, as `(table, alias, kind, on)`.
    pub fn on_joins(&self) -> impl Iterator<Item = (&str, &str, JoinKind, &Predicate)> {
        self.on_joins.iter().map(|(t, a, k, p)| (t.as_str(), a.as_str(), *k, p))
    }

    /// Combine with `other`: every filter, join, projection, group and order
    /// of it is appended,
    /// its paging wins wherever it sets any, and a soft-delete scope on either
    /// side survives.
    #[must_use]
    pub fn merge(mut self, other: Criteria) -> Self {
        self.constraints.extend(other.constraints);
        self.joins.extend(other.joins);
        // Dropping either of these would *widen* the result: a scope whose whole
        // purpose is an `EXISTS` — "only the chats I am in" — would merge into
        // an unfiltered query and return everything, and an `OR` group is one
        // `AND`-ed parenthesised predicate that goes the same way.
        self.subqueries.extend(other.subqueries);
        self.or_groups.extend(other.or_groups);
        self.predicates.extend(other.predicates);
        // Every other part too. This used to carry only the fields above and
        // silently drop the rest — a scope that added a left join, a derived
        // join or a projection merged into nothing, and the query it was meant
        // to shape ran without it.
        self.typed_joins.extend(other.typed_joins);
        self.derived_joins.extend(other.derived_joins);
        self.on_joins.extend(other.on_joins);
        self.projections.extend(other.projections);
        self.projection_types.extend(other.projection_types);
        self.groups.extend(other.groups);
        self.havings.extend(other.havings);
        self.distinct |= other.distinct;
        self.alias_orders.extend(other.alias_orders);
        self.expr_orders.extend(other.expr_orders);
        self.orders.extend(other.orders);
        self.limit = other.limit.or(self.limit);
        self.offset = other.offset.or(self.offset);
        // A soft-delete scope only ever *widens*, so it can only be set by
        // somebody who meant to: the safe value is the default, and a merge that
        // let it be reset would take a deliberate `with_trashed()` back off a
        // query silently — the trash view that stops showing trash, again.
        if other.trash != TrashScope::Active {
            self.trash = other.trash;
        }
        self
    }

    /// Apply `scope` only if `condition` holds.
    #[must_use]
    pub fn when(self, condition: bool, scope: impl FnOnce(Self) -> Self) -> Self {
        if condition {
            scope(self)
        } else {
            self
        }
    }

    /// Whether any filter or join is recorded. Ordering and paging alone do
    /// not make a criteria non-empty.
    ///
    /// Every form of filtering counts, including the ones that are not plain
    /// constraints. A criteria whose only predicate is an `OR` group or an
    /// `EXISTS` is filtering just as hard, and reporting it empty invites a
    /// caller to skip the `WHERE` and read the whole table.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.constraints.is_empty()
            && self.joins.is_empty()
            && self.typed_joins.is_empty()
            && self.derived_joins.is_empty()
            && self.on_joins.is_empty()
            && self.or_groups.is_empty()
            && self.subqueries.is_empty()
            && self.predicates.is_empty()
    }

    /// The recorded predicates.
    #[must_use]
    pub fn constraints(&self) -> &[Constraint] {
        &self.constraints
    }

    /// The recorded joins, as `(table, local, foreign)`.
    pub fn joins(&self) -> impl Iterator<Item = (&str, &str, &str)> {
        self.joins.iter().map(|(t, l, f)| (t.as_str(), l.as_str(), f.as_str()))
    }

    /// The recorded ordering, as `(column, descending)`.
    #[must_use]
    pub fn orders(&self) -> &[(String, bool)] {
        &self.orders
    }

    /// The recorded limit.
    #[must_use]
    pub fn limit_value(&self) -> Option<u64> {
        self.limit
    }

    /// The recorded offset.
    #[must_use]
    pub fn offset_value(&self) -> Option<u64> {
        self.offset
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn starts_empty() {
        let criteria = Criteria::new();
        assert!(criteria.is_empty());
        assert_eq!(criteria.limit_value(), None);
        assert!(criteria.constraints().is_empty());
    }

    #[test]
    fn a_limit_beyond_what_a_driver_can_bind_is_clamped() {
        // `u64::MAX` is how you write "everything", and the sqlite and postgres
        // binders both `unwrap` the conversion to `i64` — so this used to be a
        // panic from inside the driver, several layers below the caller.
        let criteria = Criteria::new().limit(u64::MAX).offset(u64::MAX);

        assert_eq!(criteria.limit_value(), Some(i64::MAX as u64));
        assert_eq!(criteria.offset_value(), Some(i64::MAX as u64));
    }

    #[test]
    fn records_constraints_in_order() {
        let criteria = Criteria::new().where_eq("published", true).where_gt("views", 100_i64);

        assert!(!criteria.is_empty());
        assert_eq!(criteria.constraints().len(), 2);
        assert_eq!(criteria.constraints()[0].column(), "published");
        assert_eq!(criteria.constraints()[1].column(), "views");
    }

    #[test]
    fn only_equalities_report_a_routable_pair() {
        let criteria = Criteria::new().where_eq("user_id", 1_u64).where_gt("user_id", 1_u64);

        assert!(criteria.constraints()[0].as_equality().is_some());
        assert!(
            criteria.constraints()[1].as_equality().is_none(),
            "a range could span every shard"
        );
    }

    #[test]
    fn ordering_and_paging_alone_leave_it_empty() {
        let criteria = Criteria::new().order_by_desc("id").limit(5);
        assert!(criteria.is_empty(), "nothing is being filtered");
        assert_eq!(criteria.limit_value(), Some(5));
    }

    #[test]
    fn merge_appends_and_prefers_the_others_paging() {
        let base = Criteria::new().where_eq("a", 1_i64).limit(5).offset(10);
        let extra = Criteria::new().where_eq("b", 2_i64).limit(20);

        let merged = base.merge(extra);
        assert_eq!(merged.constraints().len(), 2);
        assert_eq!(merged.limit_value(), Some(20), "the merged-in limit wins");
        assert_eq!(merged.offset_value(), Some(10), "the original offset survives");
    }

    #[test]
    fn merge_keeps_the_original_paging_when_the_other_sets_none() {
        let merged = Criteria::new().limit(5).merge(Criteria::new().where_eq("a", 1_i64));
        assert_eq!(merged.limit_value(), Some(5));
    }

    #[test]
    fn when_applies_a_scope_conditionally() {
        assert_eq!(Criteria::new().when(true, |c| c.where_eq("a", 1_i64)).constraints().len(), 1);
        assert!(Criteria::new().when(false, |c| c.where_eq("a", 1_i64)).is_empty());
    }

    #[test]
    fn joins_are_recorded_with_both_sides() {
        let criteria = Criteria::new().join("authors", "author_id", "id");
        assert!(!criteria.is_empty());
        assert_eq!(criteria.joins().collect::<Vec<_>>(), vec![("authors", "author_id", "id")]);
    }

    #[test]
    fn ordering_records_its_direction() {
        let criteria = Criteria::new().order_by("a").order_by_desc("b");
        assert_eq!(criteria.orders(), &[("a".to_string(), false), ("b".to_string(), true)]);
    }

    // --- correlated subqueries ---------------------------------------------

    fn children() -> Subquery {
        Subquery::count("children").correlate("parent_id", "id")
    }

    #[test]
    fn a_subquery_is_correlated_the_moment_it_exists() {
        // The guarantee the two-type split buys: there is no path to a
        // `Subquery` that skips `correlate`, so `correlations()` is never empty
        // and an `EXISTS` can never degenerate into "the inner table has rows".
        //
        // The compile-time half of this cannot be asserted here — it is that
        // `Criteria::where_exists` takes a `Subquery` and `Subquery::count`
        // returns a `SubqueryDraft`, so an uncorrelated one does not typecheck.
        assert_eq!(children().correlations(), &[("parent_id".to_string(), "id".to_string())]);
    }

    #[test]
    fn a_subquery_records_its_table_projection_and_predicates() {
        let subquery = Subquery::select("children", Projection::Sum("weight".into()))
            .correlate("parent_id", "id")
            .where_eq("approved", true)
            .where_null("deleted_at");

        assert_eq!(subquery.table(), "children");
        assert_eq!(subquery.projection(), &Projection::Sum("weight".into()));
        assert_eq!(subquery.constraints().len(), 2);
        assert_eq!(subquery.constraints()[0].column(), "approved");
        assert_eq!(subquery.constraints()[1].column(), "deleted_at");
    }

    #[test]
    fn correlating_again_adds_a_pair_rather_than_replacing_one() {
        let subquery = children().correlate("tenant_id", "tenant_id");
        assert_eq!(subquery.correlations().len(), 2, "a composite key needs both halves");
    }

    #[test]
    fn a_criteria_filtered_only_by_a_subquery_is_not_empty() {
        // Reporting it empty invites a caller to skip the `WHERE` — and this
        // particular filter is usually the one deciding whose rows these are.
        assert!(!Criteria::new().where_exists(children()).is_empty());
        assert!(!Criteria::new().where_not_exists(children()).is_empty());
        assert!(!Criteria::new().where_subquery(children(), Comparison::Eq, 2_i64).is_empty());
        assert!(!Criteria::new().or_where(|any| any.where_eq("a", 1_i64)).is_empty());
    }

    #[test]
    fn subquery_predicates_are_recorded_in_order_with_their_kind() {
        let criteria = Criteria::new()
            .where_exists(children())
            .where_not_exists(Subquery::count("bans").correlate("parent_id", "id"))
            .where_subquery(children(), Comparison::Gte, 3_i64);

        let recorded = criteria.subquery_predicates();
        assert_eq!(recorded.len(), 3);
        assert!(matches!(recorded[0], SubqueryPredicate::Exists(_)));
        assert!(matches!(recorded[1], SubqueryPredicate::NotExists(_)));
        assert!(matches!(recorded[2], SubqueryPredicate::Compare(_, Comparison::Gte, _)));
        assert_eq!(recorded[1].subquery().table(), "bans");
    }

    #[test]
    fn merging_carries_the_subquery_predicates_across() {
        // Dropping them widens the result, which is the direction that leaks.
        let visible = Criteria::new().where_exists(children());
        let newest = Criteria::new().order_by_desc("id").limit(10);

        assert_eq!(visible.clone().merge(newest.clone()).subquery_predicates().len(), 1);
        assert_eq!(newest.merge(visible).subquery_predicates().len(), 1, "either direction");
    }

    // --- OR groups ----------------------------------------------------------

    #[test]
    fn an_or_group_carries_both_kinds_of_predicate() {
        let criteria = Criteria::new().where_eq("state", "active").or_where(|any| {
            any.where_like("name", "%ada%").where_exists(children()).where_subquery(
                children(),
                Comparison::Gte,
                2_i64,
            )
        });

        assert_eq!(criteria.constraints().len(), 1, "the top-level predicate stays where it is");
        let group = &criteria.or_groups()[0];
        assert_eq!(group.constraints().len(), 1);
        assert_eq!(group.subquery_predicates().len(), 2, "the EXISTS branches survive the group");
    }

    #[test]
    fn a_group_of_only_a_subquery_is_kept_rather_than_vanishing() {
        // The silent over-match. If a subquery-only group counts as empty it is
        // dropped, the `AND (…)` around it disappears, and the query returns the
        // rows that group existed to exclude — with nothing to say so.
        let criteria = Criteria::new().or_where(|any| any.where_not_exists(children()));

        assert_eq!(criteria.or_groups().len(), 1, "the group must not be dropped");
        assert!(criteria.or_groups()[0].constraints().is_empty());
        assert_eq!(criteria.or_groups()[0].subquery_predicates().len(), 1);
        assert!(!criteria.is_empty(), "it is filtering, so it is not empty");
    }

    #[test]
    fn a_group_with_no_predicates_at_all_is_still_dropped() {
        // The one thing that legitimately disappears, because `AND ()` is not
        // SQL. Both halves have to be empty for that.
        assert!(Criteria::new().or_where(|any| any).or_groups().is_empty());
        assert!(!OrGroup::new().where_exists(children()).is_empty());
        assert!(!OrGroup::new().where_eq("a", 1_i64).is_empty());
        assert!(OrGroup::new().is_empty());
    }

    #[test]
    fn merging_carries_the_or_groups_across() {
        // Same reason as the subquery predicates beside them: an `OR` group is
        // one `AND`-ed predicate, so dropping it on a merge widens the result.
        let named = Criteria::new().or_where(|any| any.where_exists(children()));
        let newest = Criteria::new().order_by_desc("id").limit(10);

        assert_eq!(named.clone().merge(newest.clone()).or_groups().len(), 1);
        assert_eq!(newest.merge(named).or_groups().len(), 1, "either direction");
    }

    #[test]
    fn an_assignment_converts_from_both_a_value_and_a_subquery() {
        assert!(matches!(Assignment::from(Value::from(1_i64)), Assignment::Value(_)));
        assert!(matches!(Assignment::from(children()), Assignment::Subquery(_)));
    }
}
