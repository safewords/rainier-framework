# Installation

## Requirements

- **Rust 1.100** or later. The workspace declares `rust-version = "1.100"`,
  and CI still checks that floor. The rest of CI builds with Rust 1.101.0.
  Install 1.100 or later with [rustup](https://rustup.rs) if you do not have
  it. The third-party crates the drivers pull in all ask for less (the
  highest is the AWS SDKs, at 1.94).

- A C compiler, CMake and pkg-config. The sample project enables
  `sea-orm-executor`, which compiles bundled SQLite and `aws-lc-sys`.

- A database, or nothing at all — SQLite in memory is the default and needs no
  setup

- Git, to clone the sample project

## Start from the sample project

Do not start from an empty crate. [rainier-sample-project] is a complete,
working application with the layout the rest of these pages assume, and it is
what the framework is designed around.

In a terminal:

```sh
git clone https://github.com/safewords/rainier-sample-project.git my-app
cd my-app
cp .env.example .env

cargo run -- app:seed      # a demo user and a few posts
cargo run -- serve         # http://127.0.0.1:8000
```

That works on a fresh clone once Rust and a C toolchain are installed, because
it runs against SQLite in memory. `.env` is the file of per-machine settings the
application reads at boot; `.env.example` lists every one with a comment, and
[Configuration](configuration.md#env) covers how it is read. Point
`DATABASE_URL` in it at a file, MySQL or Postgres when you want the data to
survive — nothing else in the app changes.

Then rename it, in `Cargo.toml` at the project root:

```toml
# Cargo.toml
[package]
name = "my-app"
```

and the library and binary targets further down the same file:

```toml
[lib]
name = "my_app"
path = "src/lib.rs"

[[bin]]
name = "my-app"
path = "src/main.rs"
```

## Adding Rainier to an existing crate

In the crate's `Cargo.toml`:

```toml
[dependencies]
rainier-framework = { git = "https://github.com/safewords/rainier-framework.git", features = [
    "sea-orm-executor",
] }

# The ORM lives in the same repository — it is a workspace member, not a
# separate crate to version against.
rainier-orm = { git = "https://github.com/safewords/rainier-framework.git" }

# Both are also published on crates.io, and the release works in place of
# the git lines — the form most other pages show:
#   rainier-framework = { version = "2", features = ["sea-orm-executor"] }
#   rainier-orm = "2"

async-trait = "0.1"
chrono = { version = "0.4", features = ["clock", "serde"] }
serde = { version = "1", features = ["derive"] }
serde_json = "1"
tokio = { version = "1", features = ["rt-multi-thread", "macros", "signal"] }
tracing = "0.1"
```

Then the smallest application, as `src/main.rs`. `Rainier::new(".")` takes the
project root — where `.env`, `resources/` and `storage/` are looked for — and
`run_from_env` reads the command line, so `cargo run -- serve` starts the HTTP
server and `cargo run -- list` shows every other command:

```rust
use rainier_framework::prelude::*;

async fn index() -> &'static str {
    "Hello from Rainier"
}

#[tokio::main]
async fn main() -> Result<()> {
    let app = Rainier::new(".")
        .with_routes(|router| {
            router.get("/", index).name("home");
        })
        .boot()
        .await?;

    rainier_framework::console("rainier").run_from_env(&app).await;
    Ok(())
}
```

## The two rules that bite everyone once

Both of these produce confusing errors, and both have a one-line fix.

### 1. Depend on `rainier-orm` directly

`#[derive(Entity)]` expands to `::rainier_orm::…` — an **absolute path**. The
framework re-exporting Rainier ORM is not enough to satisfy it.

```
error[E0433]: failed to resolve: use of undeclared crate or module `rainier-orm`
```

Add it to `[dependencies]` in `Cargo.toml` as shown above. Both must resolve to the **same
version**, which is why the sample project pins both to git and why the
lockfile records both.

### 2. Do not call `bind_executor!` for an executor you did not write

```rust
// Wrong, in an application:
rainier_framework::bind_executor!(rainier_drivers::sql::SeaOrmExecutor);
```

```
error[E0117]: only traits defined in the current crate can be implemented
              for types defined outside of the crate
```

The orphan rule. `Connection` belongs to `rainier-database` and `SeaOrmExecutor`
to Rainier ORM, so that impl is out of an application's reach. Rainier ships it
behind the `sea-orm-executor` feature:

```toml
# Cargo.toml, [dependencies]
rainier-framework = { git = "…", features = ["sea-orm-executor"] }
```

`bind_executor!` is for executors **you** wrote. See
[Database](database.md#registering-a-backend).

## Features

| Feature | Gives you |
|---|---|
| `sea-orm-executor` | the native MySQL / Postgres / SQLite driver |
| `d1-http` | Cloudflare D1 over HTTP |
| `libsql-http` | libSQL / Turso over HTTP |

Pick one, in the `features` list of the `rainier-framework` dependency. All
are off by default, which is what keeps the crates usable from a
wasm target — an application targeting a Worker drops `sea-orm-executor` and
adds `d1-http`, and nothing else changes.

## Verify it works

From the project root:

```sh
cargo run -- list          # the command list
cargo run -- route:list    # the route table
cargo test
```

`route:list` printing your routes means the router compiled, the container
built every middleware that asked it for a service, and the kernel is bound. If
that works, the application is wired.

## Editor setup

`rust-analyzer` will want to build everything once — the first check is slow
and every one after it is not.

The framework's own workspace is clippy-clean, and the same check on your
application keeps it that way:

```sh
cargo clippy --all-targets
```

## Next

- [Directory Structure](directory-structure.md) — where everything goes
- [The Request Lifecycle](lifecycle.md) — how a request becomes a response
- [Routing](routing.md) — the first thing you will write

[rainier-sample-project]: https://github.com/safewords/rainier-sample-project
