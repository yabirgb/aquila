# Aquila

Aquila is a Rust first Ethereum client library for Python 3.11+.
It provides PyO3 bindings around Alloy primitives so heavy ABI and RPC logic runs in Rust while keeping a Python API familiar to web3.py users.

## What the project includes

1. A native extension module implemented in Rust under `src/`
2. A thin Python package under `aquila/` that re-exports native classes and functions
3. Example scripts under `examples/` for contract calls and web3.py performance comparison
4. CI and smoke tests for build and runtime validation

## Python dependency installation

The package is built from source with `maturin` via `pip` or `uv`.

Install for local development:

```bash
uv venv --python 3.11 .venv
uv pip install -e .
```

Install with `pip` instead of `uv`:

```bash
python3.11 -m venv .venv
source .venv/bin/activate
pip install -e .
```

## Quick usage

Run the Aquila example:

```bash
source .venv/bin/activate
python examples/call_contract.py --dry-run
python examples/call_contract.py --rpc-url https://eth.llamarpc.com
python examples/call_contract.py --rpc-url https://eth.llamarpc.com --batch
```

Optional environment variables:

1. `AQUILA_RPC_URL`
2. `AQUILA_TOKEN_ADDRESS`
3. `AQUILA_WALLET_ADDRESS`
4. `AQUILA_TIMEOUT`

Run the web3.py comparison script:

```bash
uv run examples/call_contract_web3.py --dry-run
uv run examples/call_contract_web3.py --rpc-url https://eth.llamarpc.com
```

## Testing

Rust and Python checks used in CI:

```bash
cargo check --tests
pytest -q
```
