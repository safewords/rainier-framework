//! Generic CRUD over any [`Entity`], plus a keyset [`Cursor`] for walking
//! large tables without holding them in memory.
//!
//! Each function builds a `sea_query` statement from the entity's metadata,
//! renders it for the executor's dialect, and runs it. No per-entity SQL is
//! written anywhere — this module *is* the repository for every derived
//! struct.
//!
//! # Soft deletes are scoped for you
//!
//! If the entity marks a column `#[orm(soft_delete)]`, every **read** here —
//! [`find_by_pk`], [`find_by_keys`], [`find_by`], [`find_one_by`], [`all`] and
//! each page of a [`Cursor`] — appends `deleted_at IS NULL`, so a tombstoned row
//! is not returned by any of them. See [`crate::trash`] for the argument; the
//! short version is that the alternative is a predicate every call site has to
//! remember, whose omission raises nothing and shows deleted rows to users.
//!
//! The reads here take no scope argument, and that is not an oversight: they are
//! the shorthands, and a shorthand that needed a scope parameter would stop being
//! one. To read tombstoned rows deliberately, use the builder —
//! [`query`]`::<E>()` carries [`with_trashed`](crate::Query::with_trashed) and
//! [`only_trashed`](crate::Query::only_trashed) and can express everything below
//! — or a [`Cursor`], which carries both for the purge case.
//!
//! The **writes** here are not scoped: [`update`], [`delete_by_pk`] and
//! [`delete_by_keys`] name a row by its key and act on it whether or not it is
//! tombstoned. That is what makes a restore and a purge writable at all.
//!
//! # Every future here must be `Send`
//!
//! `sea_query`'s statement builders hold `Rc<dyn Iden>`, which is `!Send`. A
//! value that is merely **in scope** across an `.await` is captured by the
//! generated future — even if it is never read again — so leaving a statement
//! alive across the executor call makes the whole future `!Send`.
//!
//! That is not a cosmetic problem: a `!Send` future cannot be `tokio::spawn`ed,
//! so a multi-threaded web server could not call any of these from a request
//! handler.
//!
//! So every function here follows the same shape — build and render the
//! statement inside a block that **ends before the await**, and carry only the
//! rendered `String` and `Vec<Value>` across it:
//!
//! ```ignore
//! let (route, sql, params) = {
//!     let mut stmt = Query::select();
//!     // …
//!     let (sql, params) = exec.dialect().build_query(&stmt);
//!     (route, sql, into_vec(params))
//! };                                    // <- stmt dropped here
//! let rows = exec.fetch_all_routed(route, &sql, params).await?;
//! ```
//!
//! `tests/send_futures.rs` asserts this at compile time for every public async
//! API, so a regression fails the build rather than surfacing as a confusing
//! error in a downstream crate.

use crate::key::{key_condition, key_route, row_key_condition};
use crate::route::route_for;
use crate::trash::{scope_predicate, SoftDeletes, TrashScope};
use crate::{ChangeKind, Entity, Executor, Result, RowChange, ShardRoute, SingleKey};
use core::future::Future;
use sea_query::ExprTrait as _;
use sea_query::{
    Alias, Expr, IntoColumnRef, OnConflict, Order, Query, SelectStatement, SimpleExpr, Value,
};

fn col(name: &str) -> Alias {
    Alias::new(name)
}

/// Append the soft-delete predicate to a `SELECT` this module is building.
///
/// Every read below calls it, and none of the writes do. Columns are left
/// unqualified because that is how the rest of this module writes them and
/// nothing here joins, so there is no other table for the name to collide with.
///
/// A `TrashScope` parameter rather than a hardcoded `Active`, so the one caller
/// that legitimately walks tombstoned rows — [`Cursor`], which a purge job
/// drives — goes through the same function as everything else instead of
/// building its own predicate.
fn scope_select<E: Entity>(stmt: &mut SelectStatement, scope: TrashScope) {
    if let Some(predicate) =
        scope_predicate::<E>(scope, |name| Alias::new(name.to_owned()).into_column_ref())
    {
        stmt.and_where(predicate);
    }
}

/// The shard route for an entity instance: the first of its `(column, value)`
/// pairs that names a shard-encoded column. `Global` if none (a global entity,
/// or a single-database backend ignores it anyway).
fn route_from_pairs<E: Entity>(pairs: &[(&'static str, Value)]) -> ShardRoute {
    if E::shard_columns().is_empty() {
        return ShardRoute::Global;
    }
    for (c, v) in pairs {
        let r = route_for::<E>(c, v);
        if !matches!(r, ShardRoute::Global) {
            return r;
        }
    }
    ShardRoute::Global
}

/// If `E`'s primary key is itself a shard key, is not auto-increment, and is
/// unset (0), mint a shard-encoded id for it from another shard-key column's
/// value (the owning `user_id`) via the executor — transparent id assignment
/// for the sharded data tier. Returns the new id (caller writes it into the pk
/// pair). `None` for global entities, auto-increment keys, an already-set key,
/// or an executor that doesn't allocate (single-DB).
fn assign_shard_pk<E: Entity, X: Executor>(exec: &X, pairs: &[(&str, Value)]) -> Option<u64> {
    // A minted id *is* the whole key, so this only applies to a single-column
    // one. On a composite key there is no single column to write the allocated
    // id into, and picking the first would leave the rest unset.
    if E::primary_key_columns().len() != 1 {
        return None;
    }
    let pk = E::primary_key();
    if !E::shard_columns().contains(&pk) {
        return None;
    }
    let pk_spec = E::columns().iter().find(|c| c.name == pk)?;
    if pk_spec.auto_increment {
        return None;
    }
    // pk currently unset?
    let pk_val = pairs.iter().find(|(c, _)| *c == pk).map(|(_, v)| v)?;
    if crate::route::routing_key(pk_val) != Some(0) {
        return None;
    }
    // derive the shard from another shard-key column (the user id)
    let (_, sk_val) = pairs.iter().find(|(c, v)| {
        *c != pk && E::shard_columns().contains(c) && crate::route::routing_key(v).is_some()
    })?;
    let shard_key = crate::route::routing_key(sk_val)?;
    exec.allocate_id(shard_key)
}

/// Start a fluent [`Query`](crate::Query) over `E` — `where_eq` / `where_like`
/// / `where_in` / joins / `first_or_create` / etc. Sugar for
/// `Query::<E>::new()`.
#[must_use]
pub fn query<E: Entity>() -> crate::Query<E> {
    crate::Query::new()
}

/// Insert `entity`. Returns the autogenerated key
/// ([`last_insert_id`](crate::ExecOutcome::last_insert_id)) when the table has an auto-increment
/// primary key, else `0`.
pub async fn insert<E, X>(exec: &X, entity: &E) -> Result<i64>
where
    E: Entity,
    X: Executor,
{
    // Everything `sea_query` is built *and dropped* inside this block, so only
    // the rendered `String` and `Vec<Value>` survive to the await. See the
    // module docs on why that matters.
    let (route, sql, params, assigned) = {
        let mut pairs = entity.insert_values();
        // Transparent shard-encoded pk: the connector mints it (see `allocate_id`).
        let assigned = assign_shard_pk::<E, X>(exec, &pairs);
        if let Some(id) = assigned {
            let pk = E::primary_key();
            for (c, v) in &mut pairs {
                if *c == pk {
                    *v = id.into();
                }
            }
        }
        let route = route_from_pairs::<E>(&pairs);
        let mut stmt = Query::insert();
        stmt.into_table(col(E::table()));
        stmt.columns(pairs.iter().map(|(c, _)| col(c)));
        stmt.values_panic(pairs.into_iter().map(|(_, v)| SimpleExpr::from(Expr::val(v))));

        let (sql, params) = exec.dialect().build_query(&stmt);
        (route, sql, into_vec(params), assigned)
    };

    let outcome = exec.execute_routed(route, &sql, params).await?;
    exec.rows_changed(RowChange::of_rows(ChangeKind::Insert, [entity])).await;
    // The assigned id is the truth when we minted one (the DB has no
    // auto-increment to report for an app-assigned key).
    Ok(assigned.map_or(outcome.last_insert_id, |i| i as i64))
}

/// Insert `entity`, or on a conflict with `conflict_columns` update
/// `update_columns` to the inserted values (`INSERT … ON CONFLICT … DO UPDATE`
/// / MySQL `ON DUPLICATE KEY UPDATE`, rendered per dialect by sea-query). An
/// empty `update_columns` makes it insert-or-ignore (a no-op self-update,
/// portable across dialects). Returns rows affected.
///
/// Every updated column is overwritten with the value being inserted. For a
/// column that must **accumulate** instead — a counter, where an overwrite
/// silently discards whatever concurrent callers already added — use
/// [`upsert_with`] with an [`Upsert`](crate::Upsert) plan.
pub async fn upsert<E, X>(
    exec: &X,
    entity: &E,
    conflict_columns: &[&str],
    update_columns: &[&str],
) -> Result<u64>
where
    E: Entity,
    X: Executor,
{
    let (route, sql, params) = {
        let pairs = entity.insert_values();
        let route = route_from_pairs::<E>(&pairs);
        let mut stmt = Query::insert();
        stmt.into_table(col(E::table()));
        stmt.columns(pairs.iter().map(|(c, _)| col(c)));
        stmt.values_panic(pairs.into_iter().map(|(_, v)| SimpleExpr::from(Expr::val(v))));

        let mut on_conflict = OnConflict::columns(conflict_columns.iter().map(|c| col(c)));
        if !update_columns.is_empty() {
            on_conflict.update_columns(update_columns.iter().map(|c| col(c)));
        } else if let Some(c) = conflict_columns.first() {
            // Insert-or-ignore. MySQL has no portable `DO NOTHING` — sea-query
            // renders `do_nothing()` as invalid `IGNORE` syntax there — so emit a
            // no-op self-update on a conflict column instead. `col = col` is valid on
            // every dialect and leaves the existing row untouched.
            on_conflict.value(col(c), Expr::col(col(c)));
        } else {
            on_conflict.do_nothing();
        }
        stmt.on_conflict(on_conflict);

        let (sql, params) = exec.dialect().build_query(&stmt);
        (route, sql, into_vec(params))
    };

    let affected = exec.execute_routed(route, &sql, params).await?.rows_affected;
    exec.rows_changed(RowChange::of_rows(ChangeKind::Upsert, [entity])).await;
    Ok(affected)
}

/// Insert `entity`, resolving a collision with an [`Upsert`](crate::Upsert) plan.
///
/// The general form of [`upsert`], and the one that can express an
/// **accumulating counter**: `Upsert::on(…).increment(["n"])` renders
/// `n = n + <incoming>` rather than `n = <incoming>`, so two callers racing on
/// the same key add up instead of one overwriting the other. Read-then-write
/// cannot do that — it loses increments silently, reporting a total that is
/// merely too low. See the [`upsert`](crate::upsert) module for the argument in
/// full and for why the conflict columns are mandatory.
///
/// Returns rows affected.
///
/// ```ignore
/// use rainier_orm::{repo, Upsert};
///
/// repo::upsert_with(&db, &tally, &Upsert::on(["a", "b"]).increment(["n"])).await?;
/// ```
///
/// # Errors
///
/// If the plan cannot be rendered — see [`Upsert::to_on_conflict`](crate::Upsert::to_on_conflict). The check
/// happens before anything is sent, so a rejected plan leaves the table
/// untouched.
pub fn upsert_with<'a, E, X>(
    exec: &'a X,
    entity: &E,
    plan: &crate::Upsert,
) -> impl Future<Output = Result<u64>> + 'a
where
    E: Entity,
    X: Executor,
{
    // Rendered outside the `async move` block, so nothing `sea_query` holds is
    // captured by the returned future. An `async fn` would capture `plan` and
    // `entity` whether or not the body still needed them — see the module docs
    // and `tests/send_futures.rs`.
    let rendered = {
        let pairs = entity.insert_values();
        let route = route_from_pairs::<E>(&pairs);
        let columns: Vec<&str> = pairs.iter().map(|(c, _)| *c).collect();

        plan.to_on_conflict(exec.dialect(), E::table(), &columns).map(|on_conflict| {
            let mut stmt = Query::insert();
            stmt.into_table(col(E::table()));
            stmt.columns(pairs.iter().map(|(c, _)| col(c)));
            stmt.values_panic(pairs.iter().map(|(_, v)| SimpleExpr::from(Expr::val(v.clone()))));
            stmt.on_conflict(on_conflict);

            let (sql, params) = exec.dialect().build_query(&stmt);
            (route, sql, into_vec(params))
        })
    };

    let change = RowChange::of_rows(ChangeKind::Upsert, [entity]);

    async move {
        let (route, sql, params) = rendered?;
        let affected = exec.execute_routed(route, &sql, params).await?.rows_affected;
        exec.rows_changed(change).await;
        Ok(affected)
    }
}

/// How many bound values one batched statement may carry. Under every
/// dialect's cap (SQLite 32,766, MySQL and Postgres 65,535), with room.
const MAX_BOUND_VALUES: usize = 30_000;

/// [`upsert_with`] for many rows: `INSERT … VALUES (…), (…), … ON CONFLICT`,
/// one statement per chunk instead of one per row.
///
/// For folding a batch of counters into a table — the round trip is paid once
/// per few thousand rows rather than once per row. Rows are chunked so no
/// statement exceeds a dialect's placeholder cap; each chunk is atomic on its
/// own, the batch as a whole is not.
///
/// **Give each conflict key once per call.** MySQL and SQLite apply two rows
/// with the same key one after the other; Postgres refuses the statement
/// ("cannot affect row a second time"). Aggregate first — for an
/// `increment`, sum them.
///
/// Returns rows affected, as the database counts them (MySQL counts an
/// update as two). No rows is no statement and `0`.
///
/// # Errors
///
/// If the plan cannot be rendered — see
/// [`Upsert::to_on_conflict`](crate::Upsert::to_on_conflict) — or the rows
/// route to different shards.
pub async fn upsert_many_with<E, X>(exec: &X, rows: &[E], plan: &crate::Upsert) -> Result<u64>
where
    E: Entity,
    X: Executor,
{
    let Some(first) = rows.first() else { return Ok(0) };
    let columns = first.insert_values().len().max(1);
    let per_statement = (MAX_BOUND_VALUES / columns).max(1);

    let mut affected = 0;
    for chunk in rows.chunks(per_statement) {
        // Rendered before the await, as in `upsert_with`.
        let (route, sql, params) = render_upsert_many(exec.dialect(), chunk, plan)?;
        affected += exec.execute_routed(route, &sql, params).await?.rows_affected;
        exec.rows_changed(RowChange::of_rows(ChangeKind::Upsert, chunk)).await;
    }
    Ok(affected)
}

/// [`insert`] for many rows: `INSERT … VALUES (…), (…), …`, one statement per
/// chunk instead of one per row.
///
/// For an append — a snapshot, a batch of events — where a statement per row
/// is a round trip per row. Each row renders as [`insert`] renders it, so an
/// auto-increment key is left to the database and a shard key is not minted:
/// a row that needs one still goes through [`insert`]. Rows are chunked so no
/// statement exceeds a dialect's placeholder cap; each chunk is atomic on its
/// own, the batch as a whole is not.
///
/// Returns rows affected. No rows is no statement and `0`.
///
/// # Errors
///
/// If the rows route to different shards, which no one statement can reach.
pub async fn insert_many<E, X>(exec: &X, rows: &[E]) -> Result<u64>
where
    E: Entity,
    X: Executor,
{
    let Some(first) = rows.first() else { return Ok(0) };
    let columns = first.insert_values().len().max(1);
    let per_statement = (MAX_BOUND_VALUES / columns).max(1);

    let mut affected = 0;
    for chunk in rows.chunks(per_statement) {
        // Rendered before the await, as in `upsert_many_with`.
        let (route, sql, params) = render_insert_many(exec.dialect(), chunk)?;
        affected += exec.execute_routed(route, &sql, params).await?.rows_affected;
        exec.rows_changed(RowChange::of_rows(ChangeKind::Insert, chunk)).await;
    }
    Ok(affected)
}

fn render_insert_many<E: Entity>(
    dialect: crate::Dialect,
    rows: &[E],
) -> Result<(ShardRoute, String, Vec<sea_query::Value>)> {
    let first = rows.first().expect("render_insert_many is given rows");
    let pairs = first.insert_values();
    let route = route_from_pairs::<E>(&pairs);

    let mut stmt = Query::insert();
    stmt.into_table(col(E::table()));
    stmt.columns(pairs.iter().map(|(c, _)| col(c)));
    for row in rows {
        let pairs = row.insert_values();
        if route_from_pairs::<E>(&pairs) != route {
            return Err(crate::Error::msg(format!(
                "insert_many into `{}` spans shards; one statement reaches one",
                E::table()
            )));
        }
        stmt.values_panic(pairs.into_iter().map(|(_, v)| SimpleExpr::from(Expr::val(v))));
    }

    let (sql, params) = dialect.build_query(&stmt);
    Ok((route, sql, into_vec(params)))
}

fn render_upsert_many<E: Entity>(
    dialect: crate::Dialect,
    rows: &[E],
    plan: &crate::Upsert,
) -> Result<(ShardRoute, String, Vec<sea_query::Value>)> {
    let first = rows.first().expect("render_upsert_many is given rows");
    let pairs = first.insert_values();
    let route = route_from_pairs::<E>(&pairs);
    let columns: Vec<&str> = pairs.iter().map(|(c, _)| *c).collect();
    let on_conflict = plan.to_on_conflict(dialect, E::table(), &columns)?;

    let mut stmt = Query::insert();
    stmt.into_table(col(E::table()));
    stmt.columns(columns.iter().map(|c| col(c)));
    for row in rows {
        let pairs = row.insert_values();
        if route_from_pairs::<E>(&pairs) != route {
            return Err(crate::Error::msg(format!(
                "upsert_many_with into `{}` spans shards; one statement reaches one",
                E::table()
            )));
        }
        stmt.values_panic(pairs.into_iter().map(|(_, v)| SimpleExpr::from(Expr::val(v))));
    }
    stmt.on_conflict(on_conflict);

    let (sql, params) = dialect.build_query(&stmt);
    Ok((route, sql, into_vec(params)))
}

/// Find the row whose primary key equals `pk`, decoded into `E`. `None` if no
/// row matches.
///
/// Bounded on [`SingleKey`] because one value cannot identify a row in a table
/// keyed on two columns — see [`find_by_keys`] for those.
pub async fn find_by_pk<E, X, V>(exec: &X, pk: V) -> Result<Option<E>>
where
    E: Entity + SingleKey,
    X: Executor,
    V: Into<Value>,
{
    let (route, sql, params) = {
        let pk_val: Value = pk.into();
        let route = route_for::<E>(E::primary_key(), &pk_val);
        let mut stmt = Query::select();
        stmt.from(col(E::table()))
            .columns(E::columns().iter().map(|c| col(c.name)))
            .and_where(Expr::col(col(E::primary_key())).eq(pk_val))
            .limit(1);
        scope_select::<E>(&mut stmt, TrashScope::Active);

        let (sql, params) = exec.dialect().build_query(&stmt);
        (route, sql, into_vec(params))
    };

    let rows = exec.fetch_all_routed(route, &sql, params).await?;
    match rows.first() {
        Some(row) => Ok(Some(E::from_row(row.as_ref())?)),
        None => Ok(None),
    }
}

/// Find the row whose primary key equals `keys`, decoded into `E`. `None` if no
/// row matches.
///
/// The composite counterpart of [`find_by_pk`]: `keys` are positional against
/// [`Entity::primary_key_columns`], and all of them are required. Supplying the
/// wrong number is an error rather than a narrower or wider query — a short list
/// would silently return whichever row of the bucket came first.
///
/// ```ignore
/// let membership: Option<Membership> =
///     repo::find_by_keys(&db, vec![team_id.into(), user_id.into()]).await?;
/// ```
pub async fn find_by_keys<E, X>(exec: &X, keys: Vec<Value>) -> Result<Option<E>>
where
    E: Entity,
    X: Executor,
{
    let (route, sql, params) = {
        let route = key_route::<E>(&keys);
        let condition = key_condition::<E>(&keys)?;
        let mut stmt = Query::select();
        stmt.from(col(E::table()))
            .columns(E::columns().iter().map(|c| col(c.name)))
            .cond_where(condition)
            .limit(1);
        scope_select::<E>(&mut stmt, TrashScope::Active);

        let (sql, params) = exec.dialect().build_query(&stmt);
        (route, sql, into_vec(params))
    };

    let rows = exec.fetch_all_routed(route, &sql, params).await?;
    match rows.first() {
        Some(row) => Ok(Some(E::from_row(row.as_ref())?)),
        None => Ok(None),
    }
}

/// Fetch every row of `E` where `column` equals `value`. This is how you
/// traverse a relationship — e.g. a user's posts is
/// `find_by::<Post, _, _>(db, "author_id", user_id)`. There is no generated
/// navigation method; traversal is an explicit query against the flat FK
/// column, because the related rows may live in a different backend entirely
/// (a cross-backend JOIN is impossible) and even within one database this
/// crate doesn't replace the query planner.
pub async fn find_by<E, X, V>(exec: &X, column: &str, value: V) -> Result<Vec<E>>
where
    E: Entity,
    X: Executor,
    V: Into<Value>,
{
    let (route, sql, params) = {
        let val: Value = value.into();
        let route = route_for::<E>(column, &val);
        let mut stmt = Query::select();
        stmt.from(col(E::table()))
            .columns(E::columns().iter().map(|c| col(c.name)))
            .and_where(Expr::col(col(column)).eq(val));
        scope_select::<E>(&mut stmt, TrashScope::Active);

        let (sql, params) = exec.dialect().build_query(&stmt);
        (route, sql, into_vec(params))
    };

    let rows = exec.fetch_all_routed(route, &sql, params).await?;
    rows.iter().map(|r| E::from_row(r.as_ref())).collect()
}

/// Like [`find_by`] but for a column you expect to be unique — returns the
/// first match, or `None`.
pub async fn find_one_by<E, X, V>(exec: &X, column: &str, value: V) -> Result<Option<E>>
where
    E: Entity,
    X: Executor,
    V: Into<Value>,
{
    let (route, sql, params) = {
        let val: Value = value.into();
        let route = route_for::<E>(column, &val);
        let mut stmt = Query::select();
        stmt.from(col(E::table()))
            .columns(E::columns().iter().map(|c| col(c.name)))
            .and_where(Expr::col(col(column)).eq(val))
            .limit(1);
        scope_select::<E>(&mut stmt, TrashScope::Active);

        let (sql, params) = exec.dialect().build_query(&stmt);
        (route, sql, into_vec(params))
    };

    let rows = exec.fetch_all_routed(route, &sql, params).await?;
    match rows.first() {
        Some(row) => Ok(Some(E::from_row(row.as_ref())?)),
        None => Ok(None),
    }
}

/// Fetch every row of `E`'s table. Convenient for small tables; prefer
/// [`cursor`] for large ones. Routes `Global`: on a sharded entity this hits
/// only the global/directory database, so use it for global tables — a
/// cross-shard scan is an explicit fan-out, not a single `all`.
pub async fn all<E, X>(exec: &X) -> Result<Vec<E>>
where
    E: Entity,
    X: Executor,
{
    let (sql, params) = {
        let mut stmt = Query::select();
        stmt.from(col(E::table())).columns(E::columns().iter().map(|c| col(c.name)));
        scope_select::<E>(&mut stmt, TrashScope::Active);

        let (sql, params) = exec.dialect().build_query(&stmt);
        (sql, into_vec(params))
    };

    let rows = exec.fetch_all_routed(ShardRoute::Global, &sql, params).await?;
    rows.iter().map(|r| E::from_row(r.as_ref())).collect()
}

/// Update every non-primary-key column of `entity`, matched by its primary
/// key. Returns the number of rows affected (0 or 1 for a unique key).
///
/// Takes the whole entity, so the key is read off the row itself and every part
/// of a composite one reaches the `WHERE` — no bound is needed and none of the
/// caller's arithmetic can go wrong. Matching on only part of a key here would
/// be the worst bug in this module: the statement would still succeed while
/// overwriting every sibling row that shares the first column.
pub async fn update<E, X>(exec: &X, entity: &E) -> Result<u64>
where
    E: Entity,
    X: Executor,
{
    let (route, sql, params) = {
        let route = key_route::<E>(&entity.pk_values());
        let mut stmt = Query::update();
        stmt.table(col(E::table()));
        for (c, v) in entity.update_values() {
            stmt.value(col(c), v);
        }
        stmt.cond_where(row_key_condition(entity));

        let (sql, params) = exec.dialect().build_query(&stmt);
        (route, sql, into_vec(params))
    };

    let outcome = exec.execute_routed(route, &sql, params).await?;
    exec.rows_changed(RowChange::of_rows(ChangeKind::Update, [entity])).await;
    Ok(outcome.rows_affected)
}

/// Delete the row whose primary key equals `pk`. Returns rows affected.
///
/// Bounded on [`SingleKey`]; see [`delete_by_keys`] for a composite key.
pub async fn delete_by_pk<E, X, V>(exec: &X, pk: V) -> Result<u64>
where
    E: Entity + SingleKey,
    X: Executor,
    V: Into<Value>,
{
    let pk_val: Value = pk.into();
    let change = RowChange::of_keys::<E>(ChangeKind::Delete, Some(std::slice::from_ref(&pk_val)));
    let (route, sql, params) = {
        let route = route_for::<E>(E::primary_key(), &pk_val);
        let mut stmt = Query::delete();
        stmt.from_table(col(E::table())).and_where(Expr::col(col(E::primary_key())).eq(pk_val));

        let (sql, params) = exec.dialect().build_query(&stmt);
        (route, sql, into_vec(params))
    };

    let outcome = exec.execute_routed(route, &sql, params).await?;
    exec.rows_changed(change).await;
    Ok(outcome.rows_affected)
}

/// Delete the row whose primary key equals `keys`. Returns rows affected.
///
/// The composite counterpart of [`delete_by_pk`]. `keys` are positional against
/// [`Entity::primary_key_columns`] and all are required — a short list errors
/// rather than deleting the whole bucket that shares the columns it did supply.
pub async fn delete_by_keys<E, X>(exec: &X, keys: Vec<Value>) -> Result<u64>
where
    E: Entity,
    X: Executor,
{
    let change = RowChange::of_keys::<E>(ChangeKind::Delete, Some(&keys));
    let (route, sql, params) = {
        let route = key_route::<E>(&keys);
        let condition = key_condition::<E>(&keys)?;
        let mut stmt = Query::delete();
        stmt.from_table(col(E::table())).cond_where(condition);

        let (sql, params) = exec.dialect().build_query(&stmt);
        (route, sql, into_vec(params))
    };

    let outcome = exec.execute_routed(route, &sql, params).await?;
    exec.rows_changed(change).await;
    Ok(outcome.rows_affected)
}

/// Open a [`Cursor`] over `E`'s whole table, walking it in primary-key order
/// in pages of `page_size`.
///
/// Bounded on [`SingleKey`]: the keyset is one `Value`, and `WHERE key > ?` over
/// the first column of a composite key is not a keyset at all — it would skip
/// every remaining row sharing the page boundary's first column. A composite
/// walk needs lexicographic tuple comparison, which is a different query than
/// this one builds.
pub fn cursor<E, X>(exec: &X, page_size: u64) -> Cursor<'_, E, X>
where
    E: Entity + SingleKey,
    X: Executor,
{
    Cursor::new(exec, page_size)
}

/// A forward-only keyset cursor for streaming large tables.
///
/// Rather than `OFFSET` (which the database must scan past, getting slower
/// deeper in) or loading the whole table, the cursor remembers the last
/// primary key it saw and asks for `WHERE pk > ? ORDER BY pk LIMIT page_size`.
/// Every page is an index seek, so cost stays flat however deep you walk —
/// and only one page is in memory at a time. This is the only iteration
/// strategy that is also correct on D1-over-HTTP, which cannot hold a
/// streaming server-side cursor.
///
/// ```ignore
/// let mut cur = repo::cursor::<User, _>(&exec, 500);
/// while let Some(page) = cur.next_page().await? {
///     for user in page { /* ... */ }
/// }
/// ```
pub struct Cursor<'a, E, X> {
    exec: &'a X,
    page_size: u64,
    after: Option<Value>,
    done: bool,
    trash: TrashScope,
    _entity: core::marker::PhantomData<E>,
}

impl<'a, E, X> Cursor<'a, E, X>
where
    E: Entity + SingleKey,
    X: Executor,
{
    fn new(exec: &'a X, page_size: u64) -> Self {
        Self {
            exec,
            page_size: Ord::max(page_size, 1),
            after: None,
            done: false,
            trash: TrashScope::Active,
            _entity: core::marker::PhantomData,
        }
    }

    /// Resume from a known primary key — the next page starts strictly after
    /// `pk`. Lets a walk be checkpointed and continued across requests (e.g.
    /// one D1 HTTP call per invocation).
    #[must_use]
    pub fn after(mut self, pk: impl Into<Value>) -> Self {
        self.after = Some(pk.into());
        self
    }

    /// Walk tombstoned rows as well as live ones.
    ///
    /// See [`crate::trash`]; bounded on [`SoftDeletes`] so it cannot be written
    /// against a table with no tombstone column.
    #[must_use]
    pub fn with_trashed(mut self) -> Self
    where
        E: SoftDeletes,
    {
        self.trash = TrashScope::WithTrashed;
        self
    }

    /// Walk **only** tombstoned rows — what a purge job wants.
    ///
    /// Worth having on the cursor specifically, rather than leaving purges to
    /// [`query`]: purging is the one soft-delete chore whose input is unbounded,
    /// so it is the one that has to be paged, and a cursor that could not be
    /// pointed at the tombstones would push every purge back to raw SQL.
    #[must_use]
    pub fn only_trashed(mut self) -> Self
    where
        E: SoftDeletes,
    {
        self.trash = TrashScope::OnlyTrashed;
        self
    }

    /// Fetch the next page. Returns `None` once the table is exhausted. A
    /// final short page (fewer than `page_size` rows) marks the end, so the
    /// following call returns `None` without a wasted round-trip.
    pub async fn next_page(&mut self) -> Result<Option<Vec<E>>> {
        if self.done {
            return Ok(None);
        }

        let pk = E::primary_key();
        let (route, sql, params) = {
            let mut stmt = Query::select();
            stmt.from(col(E::table()))
                .columns(E::columns().iter().map(|c| col(c.name)))
                .order_by(col(pk), Order::Asc)
                .limit(self.page_size);
            if let Some(after) = &self.after {
                stmt.and_where(Expr::col(col(pk)).gt(after.clone()));
            }
            scope_select::<E>(&mut stmt, self.trash);

            // Route by the keyset position when it's a shard-encoded pk (walks one
            // shard); otherwise `Global` (a single/global table).
            let route = match &self.after {
                Some(after) => route_for::<E>(pk, after),
                None => ShardRoute::Global,
            };
            let (sql, params) = self.exec.dialect().build_query(&stmt);
            (route, sql, into_vec(params))
        };

        let rows = self.exec.fetch_all_routed(route, &sql, params).await?;
        if rows.is_empty() {
            self.done = true;
            return Ok(None);
        }

        let page: Vec<E> = rows.iter().map(|r| E::from_row(r.as_ref())).collect::<Result<_>>()?;

        // Advance the keyset to the last row's primary key for the next page.
        if let Some(last) = rows.last() {
            self.after = Some(pk_from_row::<E>(last.as_ref())?);
        }
        if (rows.len() as u64) < self.page_size {
            self.done = true;
        }
        Ok(Some(page))
    }

    /// The primary key the next page will start strictly after, if a page has
    /// been read. Persist this to resume the walk later via [`after`].
    ///
    /// [`after`]: Cursor::after
    #[must_use]
    pub fn checkpoint(&self) -> Option<&Value> {
        self.after.as_ref()
    }
}

/// Read just the primary-key column out of a row, by its declared
/// [`ColumnType`](crate::ColumnType), to advance the keyset. `SingleKey` because
/// a keyset position is one value; see [`cursor`].
fn pk_from_row<E: Entity + SingleKey>(row: &dyn crate::Row) -> Result<Value> {
    use crate::ColumnType;
    let pk = E::primary_key();
    let spec = E::columns()
        .iter()
        .find(|c| c.name == pk)
        .ok_or_else(|| crate::Error::msg("primary key column not in metadata"))?;
    let null = || crate::Error::msg(format!("primary key `{pk}` was NULL"));
    Ok(match spec.ty {
        ColumnType::Bool => row.get_bool(pk)?.ok_or_else(null)?.into(),
        ColumnType::Int => row.get_i32(pk)?.ok_or_else(null)?.into(),
        ColumnType::BigInt => row.get_i64(pk)?.ok_or_else(null)?.into(),
        ColumnType::Uint => row.get_u32(pk)?.ok_or_else(null)?.into(),
        ColumnType::BigUint => row.get_u64(pk)?.ok_or_else(null)?.into(),
        ColumnType::Double => row.get_f64(pk)?.ok_or_else(null)?.into(),
        ColumnType::Text => row.get_string(pk)?.ok_or_else(null)?.into(),
        ColumnType::Binary => row.get_bytes(pk)?.ok_or_else(null)?.into(),
        ColumnType::Timestamp => row.get_datetime(pk)?.ok_or_else(null)?.into(),
        ColumnType::Date => row.get_naive_date(pk)?.ok_or_else(null)?.into(),
    })
}

/// `sea_query::Values` (newtype over `Vec<Value>`) → the `Vec<Value>` the
/// executor binds.
fn into_vec(values: sea_query::Values) -> Vec<Value> {
    values.0
}
