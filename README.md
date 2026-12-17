# GoDark Rust SDK Examples

> **Latest Releases (`v0.2.0-devnet` & `v0.2.0-testnet` — 2026-12-15):** `main` tracks upcoming `0.3.0` staging. To integrate against live GoDark environments today, clone `-b v0.2.0-devnet` (DevNet) or `-b v0.2.0-testnet` (TestNet), or download the pre-packaged `.zip` bundles from [**GitHub Releases**](https://github.com/gq-godark/gdx-rust-sdk-examples/releases). See [`CHANGELOG.md`](./CHANGELOG.md) for release notes and DevNet reset policy.

Official GoDark Rust SDK (`godark`) and runnable dark-pool trading examples. The full crate source and pre-generated protobuf bindings are bundled under `./sdk/` (`sdk/src/generated/`) — no `protoc` or private Cargo registry is required. Either download the self-contained [`godark-rust-sdk-v0.2.0-testnet.zip`](https://github.com/gq-godark/gdx-rust-sdk-examples/releases/tag/v0.2.0-testnet) release bundle or clone `-b v0.2.0-testnet` and build with `cargo build --release --examples` directly.

- **Requirements:** Rust 1.79+ via `rustup` (Linux, macOS, Windows)

## Onboarding (TestNet)

1. Open the GoDark TestNet app: `https://app.godark-dex.com`
2. Sign up, fund your wallet via Circle's faucet at `https://faucet.circle.com` (select **Solana Devnet** for USDC, plus Solana Devnet SOL for network fees), and deposit USDC into your **Trading Balance** (collateral vault).
3. Go to **Settings → API Key Management → Create API Key** and save:
   - **API Key ID** (`gdk_...`)
   - **Ed25519 Private Key** (`PKCS#8 PEM`, displayed once)
4. Copy `.env.example` to `.env` and set `GODARK_API_KEY_ID` and `GODARK_PRIVATE_KEY_PATH` (or single-line `GODARK_PRIVATE_KEY`). `GODARK_EDGE_URL`, `GODARK_REST_URL`, and `GDX_HPKE_STATIC_PUBLIC_KEY` are already pre-configured for TestNet on `v0.2.0-testnet` (for DevNet `https://app.devnet.godark-dex.com`, clone `-b v0.2.0-devnet` instead).

## Install, build, and run

> **Pre-packaged Release `.zip` option:** Prefer a standalone archive without `git`? Download [`godark-rust-sdk-v0.2.0-testnet.zip`](https://github.com/gq-godark/gdx-rust-sdk-examples/releases/tag/v0.2.0-testnet), run `unzip godark-rust-sdk-v0.2.0-testnet.zip && cd godark-rust-sdk-v0.2.0-testnet`, copy `.env.example` to `.env`, and run `cargo build --release --examples`.

*(Tip: Save your Ed25519 PKCS#8 PEM key to a file and set `GODARK_PRIVATE_KEY_PATH`. If you inline PEM text in `GODARK_PRIVATE_KEY` inside `.env`, wrap it in single quotes `GODARK_PRIVATE_KEY='...'` so `dotenvy` does not expand `$` sequences.)*

### 1. One-time OS and toolchain setup

- **Linux (Ubuntu / Debian):**
  ```bash
  sudo apt-get update && sudo apt-get install -y git curl ca-certificates build-essential pkg-config libssl-dev
  curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --default-toolchain stable
  source "$HOME/.cargo/env"
  rustc --version && cargo --version
  ```
- **macOS:** Uses built-in macOS `Security.framework` (no OpenSSL package required):
  ```bash
  xcode-select --install
  curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --default-toolchain stable
  source "$HOME/.cargo/env"
  rustc --version && cargo --version
  ```
- **Windows (PowerShell):** Uses built-in Windows `SChannel` (no OpenSSL or `protoc` required):
  ```powershell
  winget install --id Git.Git -e
  winget install --id Microsoft.VisualStudio.2022.BuildTools -e --override "--wait --passive --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended"
  winget install --id Rustlang.Rustup -e
  # Open a new PowerShell window, then verify:
  rustc --version; cargo --version
  ```

### 2. Clone, configure `.env`, build examples, and run

**Linux and macOS:**

```bash
git clone -b v0.2.0-testnet https://github.com/gq-godark/gdx-rust-sdk-examples.git
cd gdx-rust-sdk-examples
cp .env.example .env
# Save your Ed25519 private key to ./godark-key.pem (chmod 600 godark-key.pem), then set in .env:
#   GODARK_API_KEY_ID=gdk_...
#   GODARK_PRIVATE_KEY_PATH=./godark-key.pem

# Resolve crates.io dependencies and compile ./sdk + all four example binaries:
cargo build --release --examples

# Run examples (or invoke ./target/release/examples/<name> directly):
cargo run --release --example quickstart
cargo run --release --example full_trader_example
cargo run --release --example rest_client_example
```

**Windows (PowerShell):**

```powershell
git clone -b v0.2.0-testnet https://github.com/gq-godark/gdx-rust-sdk-examples.git
cd gdx-rust-sdk-examples
Copy-Item .env.example .env
# Save your Ed25519 private key to .\godark-key.pem, then set in .env:
#   GODARK_API_KEY_ID=gdk_...
#   GODARK_PRIVATE_KEY_PATH=./godark-key.pem

cargo build --release --examples

cargo run --release --example quickstart
cargo run --release --example full_trader_example
cargo run --release --example rest_client_example
```

## Examples

| Example | Source | Purpose |
| --- | --- | --- |
| `quickstart` | `examples/quickstart.rs` | Ed25519-signed WebSocket login → `subscribe(["orders"])` → post-only `LIMIT` sell priced off the live mark → cancel |
| `full_trader_example` | `examples/full_trader_example.rs` | Tokio receivers, post-only place / modify / cancel, mass quote / batch cancel |
| `rest_client_example` | `examples/rest_client_example.rs` | Ed25519-signed REST, encrypted account / position / open-order snapshots, public market reads |
| `full_trader_rest` | `examples/full_trader_rest.rs` | One-shot HPKE REST snapshots and post-only place / modify / cancel |

## Bulk / Mass Quoting & Batch Orders

Both `GodarkClient` and `GodarkRestClient` natively support market-maker bulk operations (demonstrated in `full_trader_example` and `full_trader_rest`):

- **Mass Quote (`mass_quote`):** Submit **1–20** two-sided `LIMIT` (`GTC` / `GTD`) legs on one symbol in a single encrypted batch; pass `cancel_order_id: Some(prev_id)` per leg on refresh ticks for atomic cancel-replace.
- **Batch Modify (`batch_modify`):** Post-only bulk amend of **1–20** resting orders (quantity-only decreases preserve FIFO queue priority).
- **Batch Cancel (`batch_cancel`) & Cancel All (`cancel_all_orders`):** Cancel **1–20** resting order IDs in one batch, or pull all resting orders for a symbol / account over WebSocket.

All prices and sizes on the trading API are **decimal strings** (`"0.001"`, `"67500.5"`). In the bundled examples, `GODARK_ACCOUNT` is resolved automatically via WebSocket login if omitted in `.env`. See [`SDK_REFERENCE.md`](./SDK_REFERENCE.md) for the full client reference.
