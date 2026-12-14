//! Composite index names: generated, explicit, and the 64-character cap.
//!
//! MariaDB caps identifiers at 64 characters. The generated
//! `{uq|idx}_{table}_{columns}` name overruns that as soon as the table and
//! its columns are long enough, and the failure lands at run time — a
//! migration that fails in production, after the table exists. An explicit
//! name (`#[orm(unique = "name = col, col")]`) is the escape, and the cap is
//! checked at compile time so the next over-long name fails the build instead.

use rainier_orm::Entity;

/// The shape that broke the workspaces service: six columns whose generated
/// unique name is 73 characters, named explicitly to fit.
#[derive(Entity, Clone, Debug)]
#[orm(table = "overwrites")]
#[orm(
    unique = "uq_overwrites_target = workspace_id, app, target_kind, target_id, subject_kind, subject"
)]
struct Overwrite {
    #[orm(pk, auto_increment)]
    id: u64,
    workspace_id: u64,
    app: String,
    target_kind: String,
    target_id: String,
    subject_kind: String,
    subject: String,
}

/// A short declaration keeps the generated name.
#[derive(Entity, Clone, Debug)]
#[orm(table = "posts")]
#[orm(unique = "author_id, slug")]
struct Post {
    #[orm(pk, auto_increment)]
    id: u64,
    author_id: u64,
    slug: String,
}

#[test]
fn an_explicit_name_is_used_verbatim() {
    let ix = &Overwrite::indexes()[0];
    assert_eq!(ix.name, "uq_overwrites_target");
    assert!(ix.unique);
    assert_eq!(
        ix.columns,
        ["workspace_id", "app", "target_kind", "target_id", "subject_kind", "subject"]
    );
}

#[test]
fn a_bare_column_list_keeps_the_generated_name() {
    let ix = &Post::indexes()[0];
    assert_eq!(ix.name, "uq_posts_author_id_slug");
    assert!(ix.unique);
}

#[test]
fn the_generated_name_of_the_six_column_shape_would_have_overrun() {
    // The guard this file exists for: the generated name is over the cap, so
    // the explicit name above is not a preference but a requirement.
    let generated = "uq_overwrites_workspace_id_app_target_kind_target_id_subject_kind_subject";
    assert!(generated.len() > 64, "{generated} is {} chars", generated.len());
}
