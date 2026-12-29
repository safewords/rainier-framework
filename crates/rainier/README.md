# Rainier

A batteries-included MVC framework for Rust.

```toml
[dependencies]
rainier = { version = "2", features = ["sea-orm-executor"] }
```

```rust
use rainier::prelude::*;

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

    rainier::console("rainier").run_from_env(&app).await;
    Ok(())
}
```

This crate is [`rainier-framework`](https://crates.io/crates/rainier-framework)
re-exported — the same public API under a shorter name, versioned together.
It forwards a subset of the framework's features (`sea-orm-executor`, `redis`,
`lookout`, the add-ins, and a few others). Features such as `kafka`, `mcp`,
`longmire`, `jwt` and the mail transports are declared on `rainier-framework`.
Depend on whichever crate exposes the features you need.

**[Documentation](https://github.com/safewords/rainier-framework/tree/main/docs)**
· [Coming from another MVC framework](https://github.com/safewords/rainier-framework/blob/main/docs/README.md)
· [Starter app](https://github.com/safewords/rainier-sample-project)

## Licence

MIT OR Apache-2.0.
