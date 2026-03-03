from __future__ import annotations

from typing import Final

from aquila import AquilaCodec, AquilaWeb3, to_checksum_address

USDC_ADDRESS: Final[str] = "0xA0b86991c6218b36c1d19d4a2e9eb0ce3606eb48"
VITALIK: Final[str] = "0xd8dA6BF26964aF9D7eEd9e03E53415D37aA96045"

ERC20_ABI: Final[list[dict[str, object]]] = [
    {
        "type": "function",
        "name": "balanceOf",
        "stateMutability": "view",
        "inputs": [{"name": "owner", "type": "address"}],
        "outputs": [{"name": "", "type": "uint256"}],
    }
]


def test_to_checksum_address() -> None:
    assert to_checksum_address(USDC_ADDRESS) == "0xA0b86991c6218b36c1d19D4a2e9Eb0cE3606eB48"


def test_codec_roundtrip() -> None:
    codec = AquilaCodec()
    encoded = codec.encode(["uint256", "address"], [123456789, VITALIK])
    decoded = codec.decode(["uint256", "address"], encoded)

    assert int(decoded[0]) == 123456789
    assert str(decoded[1]) == to_checksum_address(VITALIK)


def test_contract_encode_abi_without_network_call() -> None:
    w3 = AquilaWeb3(AquilaWeb3.HTTPProvider("http://localhost:8545"))
    contract = w3.eth.contract(USDC_ADDRESS, ERC20_ABI)

    call_data = contract.encode_abi("balanceOf", [VITALIK])

    assert call_data.startswith("0x70a08231")
    assert len(call_data) == 2 + 8 + 64


def test_keccak_matches_known_value() -> None:
    digest = AquilaWeb3.keccak(b"hello")
    assert digest.to_0x_hex() == "0x1c8aff950685c2ed4bc3174f3472287b56d9517b9c948127319a09a7a36deac8"
