from __future__ import annotations

import argparse
import os
from decimal import Decimal
from time import perf_counter
from typing import Final

from eth_typing import ABI

from aquila import AquilaWeb3, to_checksum_address


DEFAULT_RPC_URL = "https://1rpc.io/eth"
DEFAULT_TOKEN_ADDRESS = "0xA0b86991c6218b36c1d19d4a2e9eb0ce3606eb48"  # USDC
DEFAULT_WALLET_ADDRESS = "0xd8dA6BF26964aF9D7eEd9e03E53415D37aA96045"  # vitalik.eth

ERC20_ABI: Final[ABI] = [
    {
        "type": "function",
        "name": "balanceOf",
        "stateMutability": "view",
        "inputs": [{"name": "owner", "type": "address"}],
        "outputs": [{"name": "", "type": "uint256"}],
    },
    {
        "type": "function",
        "name": "decimals",
        "stateMutability": "view",
        "inputs": [],
        "outputs": [{"name": "", "type": "uint8"}],
    },
    {
        "type": "function",
        "name": "symbol",
        "stateMutability": "view",
        "inputs": [],
        "outputs": [{"name": "", "type": "string"}],
    },
]


def parse_args() -> argparse.Namespace:
    parser = argparse.ArgumentParser(description="Call an ERC-20 contract using Aquila")
    parser.add_argument("--rpc-url", default=os.getenv("AQUILA_RPC_URL", DEFAULT_RPC_URL))
    parser.add_argument(
        "--token-address",
        default=os.getenv("AQUILA_TOKEN_ADDRESS", DEFAULT_TOKEN_ADDRESS),
    )
    parser.add_argument(
        "--wallet-address",
        default=os.getenv("AQUILA_WALLET_ADDRESS", DEFAULT_WALLET_ADDRESS),
    )
    parser.add_argument(
        "--timeout",
        type=float,
        default=float(os.getenv("AQUILA_TIMEOUT", "15")),
        help="HTTP timeout in seconds",
    )
    parser.add_argument(
        "--dry-run",
        action="store_true",
        help="Only encode call data, do not execute RPC call",
    )
    parser.add_argument(
        "--batch",
        action="store_true",
        help="Use a single JSON-RPC batch request for reads",
    )
    return parser.parse_args()


def format_token_amount(raw_amount: int, decimals: int) -> str:
    scale = Decimal(10) ** decimals
    return str((Decimal(raw_amount) / scale).normalize())


def main() -> None:
    args = parse_args()
    total_start = perf_counter()
    w3 = AquilaWeb3(AquilaWeb3.HTTPProvider(args.rpc_url, {"timeout": args.timeout}))
    token_address = to_checksum_address(args.token_address)
    wallet_address = to_checksum_address(args.wallet_address)

    contract = w3.eth.contract(token_address, ERC20_ABI)

    if args.dry_run:
        encode_start = perf_counter()
        call_data = contract.encode_abi("balanceOf", [wallet_address])
        encode_ms = (perf_counter() - encode_start) * 1000
        print("Dry run mode")
        print(f"RPC URL: {args.rpc_url}")
        print(f"Contract: {token_address}")
        print(f"Wallet: {wallet_address}")
        print(f"Encoded balanceOf call: {call_data}")
        print(f"encode_abi time: {encode_ms:.3f} ms")
        print(f"total script time: {(perf_counter() - total_start) * 1000:.3f} ms")
        return

    if args.batch:
        symbol_data = contract.encode_abi("symbol")
        decimals_data = contract.encode_abi("decimals")
        balance_data = contract.encode_abi("balanceOf", [wallet_address])

        batch_start = perf_counter()
        batch_results = w3.manager.provider.make_batch_request(
            [
                ("eth_blockNumber", []),
                ("eth_call", [{"to": token_address, "data": symbol_data}, "latest"]),
                ("eth_call", [{"to": token_address, "data": decimals_data}, "latest"]),
                ("eth_call", [{"to": token_address, "data": balance_data}, "latest"]),
            ]
        )
        batch_ms = (perf_counter() - batch_start) * 1000

        block_number = int(str(batch_results[0]), 16)
        symbol_output = bytes.fromhex(str(batch_results[1])[2:])
        decimals_output = bytes.fromhex(str(batch_results[2])[2:])
        balance_output = bytes.fromhex(str(batch_results[3])[2:])

        symbol = str(w3.codec.decode(["string"], symbol_output)[0])
        decimals = int(w3.codec.decode(["uint8"], decimals_output)[0])
        raw_balance = int(w3.codec.decode(["uint256"], balance_output)[0])
        connected_ms = 0.0
        block_ms = 0.0
        symbol_ms = 0.0
        decimals_ms = 0.0
        balance_ms = 0.0
    else:
        connected_start = perf_counter()
        is_connected = w3.is_connected()
        connected_ms = (perf_counter() - connected_start) * 1000
        if not is_connected:
            # Surface a native Aquila exception with transport/RPC details.
            _ = w3.net.version

        block_start = perf_counter()
        block_number = int(w3.eth.block_number)
        block_ms = (perf_counter() - block_start) * 1000

        symbol_start = perf_counter()
        symbol = str(contract.functions.symbol().call())
        symbol_ms = (perf_counter() - symbol_start) * 1000

        decimals_start = perf_counter()
        decimals = int(contract.functions.decimals().call())
        decimals_ms = (perf_counter() - decimals_start) * 1000

        balance_start = perf_counter()
        raw_balance = int(contract.functions.balanceOf(wallet_address).call())
        balance_ms = (perf_counter() - balance_start) * 1000

    total_ms = (perf_counter() - total_start) * 1000

    print(f"Connected. Current block: {block_number}")
    print(f"Token: {symbol} ({token_address})")
    print(f"Wallet: {wallet_address}")
    print(f"Raw balance: {raw_balance}")
    print(f"Human balance: {format_token_amount(raw_balance, decimals)} {symbol}")
    print("Timing (Aquila)")
    if args.batch:
        print(f"batch_reads: {batch_ms:.3f} ms")
    else:
        print(f"is_connected: {connected_ms:.3f} ms")
        print(f"eth.block_number: {block_ms:.3f} ms")
        print(f"symbol(): {symbol_ms:.3f} ms")
        print(f"decimals(): {decimals_ms:.3f} ms")
        print(f"balanceOf(): {balance_ms:.3f} ms")
    print(f"total: {total_ms:.3f} ms")


if __name__ == "__main__":
    main()
