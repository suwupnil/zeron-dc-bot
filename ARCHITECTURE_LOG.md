# Architecture Log — `zeron-dc-bot` v2

## Phase 1A: Dependency & Foundation Decisions

### `tokio-util` Feature Flag Adjustment
- **Change:** Specified `tokio-util = "0.7"` without `features = ["sync"]` in `Cargo.toml` (adjusted from `PLAN.md` §0.2).
- **Reason:** `tokio-util` `0.7.x` does not define a `sync` Cargo feature (`cargo check` fails with `package zeron-dc-bot depends on tokio-util with feature sync but tokio-util does not have that feature`). The `tokio_util::sync` module (including `CancellationToken`) is unconditionally compiled in `tokio-util 0.7` without needing any feature flag.
